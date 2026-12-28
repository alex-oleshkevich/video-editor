use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::operation::{Operation, OperationError};
use crate::project::{MessageId, Project, ProjectId, Video, VideoId};
use crate::storage::{folder_inside, validate};

const HISTORY_VERSION: u32 = 1;
const MAX_HISTORY_STEPS: usize = 100;
const MAX_HISTORY_BYTES: u64 = 16 * 1024 * 1024;
const STEP_ID_INTERVAL: Duration = Duration::from_micros(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Author {
    Person,
    /// The agent, while it answers this message of the person.
    Agent(MessageId),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub operation: Operation,
    pub author: Author,
    pub at: SystemTime,
    before: Video,
    after: Video,
}

impl HistoryEntry {
    pub fn step_id(&self) -> String {
        let since_epoch = self.at.duration_since(SystemTime::UNIX_EPOCH);
        since_epoch.unwrap_or_default().as_micros().to_string()
    }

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

#[derive(Clone, Default, Serialize, Deserialize)]
struct History {
    entries: Vec<Arc<HistoryEntry>>,
    /// Entries before this index are applied, the rest can be redone.
    applied: usize,
    /// The last `apply` made a step, so a drag that started with it can replace that step.
    #[serde(skip)]
    has_open_step: bool,
}

impl History {
    fn push(&mut self, author: Author, operation: Operation, before: &Video, after: &Video) {
        let now = SystemTime::now();
        let at = self
            .entries
            .last()
            .and_then(|entry| entry.at.checked_add(STEP_ID_INTERVAL))
            .map_or(now, |next| now.max(next));
        self.entries.push(Arc::new(HistoryEntry {
            operation,
            author,
            at,
            before: before.clone(),
            after: after.clone(),
        }));
        if self.entries.len() > MAX_HISTORY_STEPS {
            self.entries.remove(0);
        }
        self.applied = self.entries.len();
    }

    fn keep_undone(&mut self, current: &Video) {
        if self.applied < self.entries.len()
            && let Some(last) = self.entries.last().cloned()
        {
            self.push_restore(&last.after, current);
        }
    }

    fn push_restore(&mut self, before: &Video, after: &Video) {
        let operation = Operation::RestoreVideo {
            video: Box::new(after.clone()),
        };
        self.push(Author::Person, operation, before, after);
    }
}

#[derive(Serialize, Deserialize)]
struct HistoryFile<T> {
    version: u32,
    project_id: ProjectId,
    history: T,
}

struct HistoryWriter {
    file: File,
    remaining: u64,
}

impl Write for HistoryWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(io::Error::other("history file exceeds its limit"));
        }
        let written = self.file.write(bytes)?;
        self.remaining -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// The project, and an undo history for each of its videos. New files and new videos belong to
/// the whole project, so no undo takes them away. The project is shared, so a render thread can
/// keep the version it started with.
#[derive(Clone)]
pub struct Editor {
    project: Arc<Project>,
    histories: Arc<HashMap<VideoId, History>>,
}

impl Editor {
    pub fn new(project: Project) -> Self {
        Self {
            project: Arc::new(project),
            histories: Arc::default(),
        }
    }

    pub(crate) fn load_history(project: Project, folder: &Path) -> Self {
        let mut editor = Self::new(project);
        let directory = folder.join("history");
        if !fs::symlink_metadata(&directory).is_ok_and(|entry| entry.is_dir()) {
            return editor;
        }
        for video in &editor.project.videos {
            let path = directory.join(format!("{}.json", video.video_id));
            let Some(history) =
                [path.with_extension("pending"), path]
                    .into_iter()
                    .find_map(|file| {
                        let saved = read_history(&file)?;
                        let history = saved.history;
                        let is_valid = saved.version == HISTORY_VERSION
                            && saved.project_id == editor.project.project_id
                            && history.entries.len() <= MAX_HISTORY_STEPS
                            && history.applied <= history.entries.len();
                        let current = history.entries.get(history.applied).map_or_else(
                            || history.entries.last().map(|entry| &entry.after),
                            |entry| Some(&entry.before),
                        );
                        (is_valid && current == Some(video)).then_some(history)
                    })
            else {
                continue;
            };
            let mut candidate = Project::clone(&editor.project);
            let valid = history.entries.iter().all(|entry| {
                [&entry.before, &entry.after].into_iter().all(|snapshot| {
                    if snapshot.video_id != video.video_id {
                        return false;
                    }
                    put(&mut candidate, snapshot);
                    validate(&candidate).is_ok()
                })
            });
            if valid {
                Arc::make_mut(&mut editor.histories).insert(video.video_id, history);
            }
        }
        editor
    }

    pub(crate) fn prepare_history(&self, folder: &Path) -> Vec<(PathBuf, Option<PathBuf>)> {
        let mut prepared = Vec::new();
        if self.histories.is_empty() {
            return prepared;
        }
        let Ok(directory) = folder_inside(folder, "history") else {
            return prepared;
        };
        for (video_id, history) in self.histories.iter() {
            let path = directory.join(format!("{video_id}.json"));
            let saved = HistoryFile {
                version: HISTORY_VERSION,
                project_id: self.project.project_id,
                history,
            };
            let pending = path.with_extension("pending");
            let _ = fs::remove_file(&pending);
            if history.entries.is_empty() {
                prepared.push((path, None));
                continue;
            }
            if let Ok(file) = File::create_new(&pending) {
                let mut writer = io::BufWriter::new(HistoryWriter {
                    file,
                    remaining: MAX_HISTORY_BYTES,
                });
                if serde_json::to_writer(&mut writer, &saved).is_ok()
                    && writer.flush().is_ok()
                    && writer.get_ref().file.sync_all().is_ok()
                {
                    drop(writer);
                    prepared.push((path, Some(pending)));
                } else {
                    drop(writer);
                    let _ = fs::remove_file(&pending);
                }
            }
        }
        #[cfg(unix)]
        let _ = File::open(directory).and_then(|directory| directory.sync_all());
        prepared
    }

    pub fn project(&self) -> &Arc<Project> {
        &self.project
    }

    pub(crate) fn project_mut(&mut self) -> &mut Project {
        Arc::make_mut(&mut self.project)
    }

    pub fn entries(&self, video_id: VideoId) -> &[Arc<HistoryEntry>] {
        self.histories
            .get(&video_id)
            .map_or(&[], |history| &history.entries)
    }

    pub fn applied(&self, video_id: VideoId) -> usize {
        self.histories
            .get(&video_id)
            .map_or(0, |history| history.applied)
    }

    pub fn video_at_step(&self, video_id: VideoId, step_id: &str) -> Option<&Video> {
        let entries = self.entries(video_id);
        if step_id == "start" {
            return entries
                .first()
                .map(|entry| &entry.before)
                .or_else(|| self.project.video(video_id));
        }
        entries
            .iter()
            .find(|entry| entry.step_id() == step_id)
            .map(|entry| &entry.after)
    }

    pub fn is_in_effect(&self, video_id: VideoId, index: usize) -> bool {
        let entries = self.entries(video_id);
        let mut position = self.applied(video_id);
        while position != 0 && position - 1 > index {
            let find_state = |video| {
                entries[..position]
                    .iter()
                    .position(|entry| &entry.before == video)
            };
            position = restored_video(&entries[position - 1].operation)
                .and_then(find_state)
                .unwrap_or(position - 1);
        }
        position.checked_sub(1) == Some(index)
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

    pub fn restore_video(&mut self, video: Video) -> Result<(), OperationError> {
        let video_id = video.video_id;
        let operation = Operation::RestoreVideo {
            video: Box::new(video),
        };
        if self.can_redo(video_id) {
            operation.apply_checked(&mut Project::clone(&self.project))?;
        }
        let mut candidate = self.clone();
        candidate.go_to(video_id, candidate.entries(video_id).len());
        candidate.apply(operation)?;
        *self = candidate;
        Ok(())
    }

    /// Everything the agent does for one message is one step, unless the person edits in between.
    /// A locked track refuses the edit, whoever makes it.
    pub fn apply_as(&mut self, author: Author, operation: Operation) -> Result<(), OperationError> {
        let mut project = Project::clone(&self.project);
        let result = operation.apply_checked(&mut project);
        if let Err(error) = result {
            // A drag whose first step is refused must not replace the step before it.
            let history = operation
                .video_id()?
                .and_then(|video_id| Arc::make_mut(&mut self.histories).get_mut(&video_id));
            if let Some(history) = history {
                history.has_open_step = false;
            }
            return Err(error);
        }

        if let Some(video_id) = operation.video_id()? {
            let before = found(&self.project, video_id)?;
            let after = found(&project, video_id)?;
            let history = Arc::make_mut(&mut self.histories)
                .entry(video_id)
                .or_default();
            let is_changed = before != after;
            history.has_open_step = is_changed && author == Author::Person;

            if is_changed {
                if author != Author::Person
                    && history.entries[history.applied..]
                        .iter()
                        .any(|entry| entry.author != author)
                {
                    history.keep_undone(before);
                } else {
                    history.entries.truncate(history.applied);
                }
                let last = history.entries.last_mut();
                if let Some(entry) =
                    last.filter(|entry| author != Author::Person && entry.author == author)
                {
                    let entry = Arc::make_mut(entry);
                    entry.add(operation);
                    entry.at = entry.at.max(SystemTime::now());
                    entry.after = after.clone();
                    self.project = Arc::new(project);
                    return Ok(());
                }

                history.push(author, operation, before, after);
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
            .and_then(|video_id| Arc::make_mut(&mut self.histories).get_mut(&video_id))
            .filter(|history| history.has_open_step)
            .and_then(|history| history.entries.get_mut(history.applied - 1));
        let Some(entry) = open_step else {
            return self.apply(operation).map(|()| true);
        };
        let entry = Arc::make_mut(entry);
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
        operation.apply_checked(&mut project)?;

        entry.after = found(&project, entry.before.video_id)?.clone();
        entry.operation = operation;
        entry.at = entry.at.max(SystemTime::now());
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
            if let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video_id) {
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

    pub fn return_to(&mut self, video_id: VideoId, index: usize) {
        let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video_id) else {
            return;
        };
        let Some(target) = history.entries.get(index).cloned() else {
            return;
        };
        history.has_open_step = false;
        if let Some(current) = self.project.video(video_id)
            && *current != target.after
        {
            history.keep_undone(current);
            history.push_restore(current, &target.after);
            put(Arc::make_mut(&mut self.project), &target.after);
        }
    }

    pub fn go_to(&mut self, video_id: VideoId, applied: usize) {
        let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video_id) else {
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

fn restored_video(operation: &Operation) -> Option<&Video> {
    match operation {
        Operation::RestoreVideo { video } => Some(video),
        Operation::Batch { operations } => operations.iter().rev().find_map(restored_video),
        _ => None,
    }
}

fn read_history(path: &Path) -> Option<HistoryFile<History>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_HISTORY_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_HISTORY_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_HISTORY_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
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
