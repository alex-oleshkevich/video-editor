use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

use crate::operation::{Operation, OperationError};
use crate::project::{MessageId, Project, Video, VideoId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Author {
    Person,
    /// The agent, while it answers this message of the person.
    Agent(MessageId),
}

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub operation: Operation,
    pub author: Author,
    pub at: SystemTime,
    before: Video,
    after: Video,
}

impl HistoryEntry {
    /// The project with the video as this step left it.
    pub fn project_in(&self, project: &Project) -> Project {
        let mut project = project.clone();
        put(&mut project, &self.after);
        project
    }

    /// The first frame where this step can be seen.
    pub fn first_changed_frame(&self) -> i64 {
        self.after.first_change_since(&self.before)
    }

    fn add(&mut self, operation: Operation) {
        if let Operation::Batch { operations } = &mut self.operation {
            operations.push(operation);
        } else {
            let first = self.operation.clone();
            self.operation = Operation::Batch {
                operations: vec![first, operation],
            };
        }
    }
}

#[derive(Default)]
struct History {
    entries: Vec<HistoryEntry>,
    /// Entries before this index are applied, the rest can be redone.
    applied: usize,
    /// The last `apply` made a step, so a drag that started with it can replace that step.
    has_open_step: bool,
}

/// The project, and an undo history for each of its videos. New files and new videos belong to
/// the whole project, so no undo takes them away. The project is shared, so a render thread can
/// keep the version it started with.
pub struct Editor {
    project: Arc<Project>,
    histories: HashMap<VideoId, History>,
}

impl Editor {
    pub fn new(project: Project) -> Self {
        Self {
            project: Arc::new(project),
            histories: HashMap::new(),
        }
    }

    pub fn project(&self) -> &Arc<Project> {
        &self.project
    }

    pub fn entries(&self, video_id: VideoId) -> &[HistoryEntry] {
        self.histories
            .get(&video_id)
            .map_or(&[], |history| &history.entries)
    }

    pub fn applied(&self, video_id: VideoId) -> usize {
        self.histories
            .get(&video_id)
            .map_or(0, |history| history.applied)
    }

    pub fn can_undo(&self, video_id: VideoId) -> bool {
        self.applied(video_id) > 0
    }

    pub fn can_redo(&self, video_id: VideoId) -> bool {
        self.applied(video_id) < self.entries(video_id).len()
    }

    pub fn last_step_is_agents(&self, video_id: VideoId) -> bool {
        let last = self.applied(video_id).checked_sub(1);
        let entry = last.and_then(|index| self.entries(video_id).get(index));
        entry.is_some_and(|entry| entry.author != Author::Person)
    }

    pub fn apply(&mut self, operation: Operation) -> Result<(), OperationError> {
        self.apply_as(Author::Person, operation)
    }

    /// Everything the agent does for one message is one step, unless the person edits in between.
    /// A locked track refuses the edit, whoever makes it.
    pub fn apply_as(&mut self, author: Author, operation: Operation) -> Result<(), OperationError> {
        let video_id = operation.video_id()?;
        let video = video_id.and_then(|video_id| self.project.video(video_id));
        let locked = video.and_then(|video| operation.locked_track(video));
        let mut project = Project::clone(&self.project);
        let result = match locked {
            Some((kind, index)) => Err(OperationError::LockedTrack(kind, index)),
            None => operation.apply(&mut project),
        };
        if let Err(error) = result {
            // A drag whose first step is refused must not replace the step before it.
            let history = operation
                .video_id()?
                .and_then(|video_id| self.histories.get_mut(&video_id));
            if let Some(history) = history {
                history.has_open_step = false;
            }
            return Err(error);
        }

        if let Some(video_id) = operation.video_id()? {
            let before = found(&self.project, video_id)?;
            let after = found(&project, video_id)?;
            let history = self.histories.entry(video_id).or_default();
            let is_changed = before != after;
            history.has_open_step = is_changed && author == Author::Person;

            if is_changed {
                history.entries.truncate(history.applied);
                let last = history.entries.last_mut();
                if let Some(entry) =
                    last.filter(|entry| author != Author::Person && entry.author == author)
                {
                    entry.add(operation);
                    entry.at = SystemTime::now();
                    entry.after = after.clone();
                    self.project = Arc::new(project);
                    return Ok(());
                }

                history.entries.push(HistoryEntry {
                    operation,
                    author,
                    at: SystemTime::now(),
                    before: before.clone(),
                    after: after.clone(),
                });
                history.applied += 1;
            }
        }
        self.project = Arc::new(project);

        Ok(())
    }

    /// One drag is one step in the history: each move replaces the step of the move before it.
    /// `false` when the move repeats the one before it, so nothing changed.
    pub fn replace_last(&mut self, operation: Operation) -> Result<bool, OperationError> {
        let open_step = operation
            .video_id()?
            .and_then(|video_id| self.histories.get_mut(&video_id))
            .filter(|history| history.has_open_step)
            .and_then(|history| history.entries.get_mut(history.applied - 1));
        let Some(entry) = open_step else {
            return self.apply(operation).map(|()| true);
        };
        if entry.operation == operation {
            return Ok(false);
        }

        // Written out so that the changed video is cloned once, from how it was before the drag.
        let videos = self.project.videos.iter().map(|video| {
            let is_changed = video.video_id == entry.before.video_id;
            if is_changed { &entry.before } else { video }.clone()
        });
        let mut project = Project {
            schema_version: self.project.schema_version,
            project_id: self.project.project_id,
            name: self.project.name.clone(),
            media: self.project.media.clone(),
            videos: videos.collect(),
        };
        operation.apply(&mut project)?;

        entry.after = found(&project, entry.before.video_id)?.clone();
        entry.operation = operation;
        entry.at = SystemTime::now();
        self.project = Arc::new(project);

        Ok(true)
    }

    pub fn cancel_open_step(&mut self, video_id: VideoId) {
        let is_open = self
            .histories
            .get(&video_id)
            .is_some_and(|history| history.has_open_step);
        if is_open {
            self.undo(video_id);
            if let Some(history) = self.histories.get_mut(&video_id) {
                history.entries.truncate(history.applied);
            }
        }
    }

    pub fn undo(&mut self, video_id: VideoId) {
        self.go_to(video_id, self.applied(video_id).saturating_sub(1));
    }

    pub fn redo(&mut self, video_id: VideoId) {
        self.go_to(video_id, self.applied(video_id) + 1);
    }

    pub fn go_to(&mut self, video_id: VideoId, applied: usize) {
        let Some(history) = self.histories.get_mut(&video_id) else {
            return;
        };
        history.applied = applied.min(history.entries.len());
        history.has_open_step = false;

        let video = match history.entries.get(history.applied) {
            Some(next) => Some(&next.before),
            None => history.entries.last().map(|last| &last.after),
        };
        if let Some(video) = video {
            put(Arc::make_mut(&mut self.project), video);
        }
    }
}

fn found(project: &Project, video_id: VideoId) -> Result<&Video, OperationError> {
    project
        .video(video_id)
        .ok_or(OperationError::NotFound("video"))
}

fn put(project: &mut Project, video: &Video) {
    let place = project
        .videos
        .iter_mut()
        .find(|place| place.video_id == video.video_id);
    if let Some(place) = place {
        *place = video.clone();
    }
}
