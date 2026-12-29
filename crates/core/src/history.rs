use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::operation::{Operation, OperationError};
use crate::project::{MessageId, Project, ProjectId, Video, VideoId};
use crate::storage::{folder_inside, validate};

const HISTORY_VERSION: u32 = 1;
const MAX_HISTORY_STEPS: usize = 100;
const MAX_HISTORY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Author {
    Person,
    /// The agent, while it answers this message of the person.
    Agent(MessageId),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub step_id: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    returned_to: Option<u64>,
    pub operation: Operation,
    pub author: Author,
    pub at: SystemTime,
    before: Video,
    after: Video,
}

impl HistoryEntry {
    pub fn is_edit(&self) -> bool {
        self.returned_to.is_none() || !matches!(self.operation, Operation::RestoreVideo { .. })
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
    last_step_id: u64,
    /// Entries before this index are applied, the rest can be redone.
    applied: usize,
    /// The last `apply` made a step, so a drag that started with it can replace that step.
    #[serde(skip)]
    has_open_step: bool,
    #[serde(skip)]
    undone_by: Option<(Author, usize)>,
}

impl History {
    fn push(
        &mut self,
        author: Author,
        operation: Operation,
        before: &Video,
        after: &Video,
        returned_to: Option<u64>,
    ) {
        self.last_step_id += 1;
        self.entries.push(Arc::new(HistoryEntry {
            step_id: self.last_step_id,
            returned_to,
            operation,
            author,
            at: SystemTime::now(),
            before: before.clone(),
            after: after.clone(),
        }));
        if self.entries.len() > MAX_HISTORY_STEPS {
            self.entries.remove(0);
        }
        self.applied = self.entries.len();
        self.undone_by = None;
    }

    fn keep_undone(&mut self, current: &Video, undo_start: usize) {
        let Some(last) = self.entries.last().cloned() else {
            return;
        };
        let step_id = step_before(&self.entries, self.applied);
        let author = self.undone_by.map_or(Author::Person, |(author, _)| author);
        let boundary = self.entries.get(undo_start).cloned();
        let before = if let Some(boundary) = &boundary {
            let start_id = step_before(&self.entries, undo_start);
            self.push_restore(Author::Person, &last.after, &boundary.before, start_id);
            &boundary.before
        } else {
            &last.after
        };
        self.push_restore(author, before, current, step_id);
    }

    fn push_restore(&mut self, author: Author, before: &Video, after: &Video, step_id: u64) {
        let operation = Operation::RestoreVideo {
            video: Box::new(after.clone()),
        };
        self.push(author, operation, before, after, Some(step_id));
    }

    fn has_valid_step_ids(&self) -> bool {
        let mut previous = 0;
        self.entries.iter().all(|entry| {
            let valid = previous < entry.step_id
                && entry.step_id <= self.last_step_id
                && entry
                    .returned_to
                    .is_none_or(|target| target < entry.step_id);
            previous = entry.step_id;
            valid
        })
    }
}

enum EditKind {
    Regular,
    Render,
    Return(u64),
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

/// What the history of a video holds of one reply of the agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplySteps {
    /// The step number just before its first step in effect, or 0 for the start.
    pub before: u64,
    /// Its steps that are in the video, and its steps that were taken back.
    pub applied: usize,
    pub undone: usize,
    /// Steps of others that a return to `before` takes away, or has taken away.
    pub by_person: usize,
    pub by_agent: usize,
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
                            && history.applied <= history.entries.len()
                            && history.has_valid_step_ids();
                        let current = history.entries.get(history.applied).map_or_else(
                            || history.entries.last().map(|entry| &entry.after),
                            |entry| Some(&entry.before),
                        );
                        (is_valid && (history.entries.is_empty() || current == Some(video)))
                            .then_some(history)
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
            if history.last_step_id == 0 {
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

    pub fn video_at_step(&self, video_id: VideoId, step_id: u64) -> Option<&Video> {
        let entries = self.entries(video_id);
        if step_id == 0 {
            return entries
                .first()
                .map(|entry| &entry.before)
                .or_else(|| self.project.video(video_id));
        }
        entries
            .iter()
            .find(|entry| entry.step_id == step_id)
            .map(|entry| &entry.after)
    }

    pub fn is_in_effect(&self, video_id: VideoId, index: usize) -> bool {
        live_steps(self.entries(video_id), self.applied(video_id))
            .map(|(index, _)| index)
            .take_while(|&live_index| live_index >= index)
            .any(|live_index| live_index == index)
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

    /// `None` when no step of the reply is kept.
    pub fn reply_steps(&self, video_id: VideoId, message_id: MessageId) -> Option<ReplySteps> {
        let entries = self.entries(video_id);
        let reply = Author::Agent(message_id);
        let total = entries
            .iter()
            .filter(|entry| entry.author == reply && entry.is_edit())
            .count();
        if total == 0 {
            return None;
        }

        let at = |position| {
            let mut steps = ReplySteps::default();
            let (mut by_person, mut by_agent) = (0, 0);
            for (index, _) in live_steps(entries, position) {
                let entry = &entries[index];
                if !entry.is_edit() {
                    continue;
                }
                match entry.author {
                    author if author == reply => {
                        steps.applied += 1;
                        steps.before = step_before(entries, index);
                        steps.by_person = by_person;
                        steps.by_agent = by_agent;
                    }
                    Author::Person => by_person += 1,
                    Author::Agent(_) => by_agent += 1,
                }
            }
            steps
        };
        let mut steps = at(self.applied(video_id));
        steps.undone = total - steps.applied;
        if steps.applied == 0
            && let Some(previous) = (1..=entries.len())
                .rev()
                .map(at)
                .find(|steps| steps.applied > 0)
        {
            steps.by_person = previous.by_person;
            steps.by_agent = previous.by_agent;
        }
        Some(steps)
    }

    pub fn forgotten_step_is_applied(
        &self,
        video_id: VideoId,
        step_id: Option<u64>,
    ) -> Option<bool> {
        let step_id = step_id?;
        let entries = self.entries(video_id);
        let fell_off = entries.first().is_some_and(|first| step_id < first.step_id);
        Some(
            fell_off
                && !live_steps(entries, self.applied(video_id)).any(|(_, lost_target)| lost_target),
        )
    }

    pub fn apply(&mut self, operation: Operation) -> Result<(), OperationError> {
        self.apply_as(Author::Person, operation)
    }

    pub fn restore_video(&mut self, video: Video) -> Result<(), OperationError> {
        let operation = Operation::RestoreVideo {
            video: Box::new(video),
        };
        self.apply_edit(Author::Person, operation, EditKind::Render)
    }

    /// Everything the agent does for one message is one step, unless the person edits in between.
    /// A locked track refuses the edit, whoever makes it.
    pub fn apply_as(&mut self, author: Author, operation: Operation) -> Result<(), OperationError> {
        self.apply_edit(author, operation, EditKind::Regular)
    }

    fn apply_edit(
        &mut self,
        author: Author,
        operation: Operation,
        kind: EditKind,
    ) -> Result<(), OperationError> {
        let mut project = Project::clone(&self.project);
        let returned_to = match kind {
            EditKind::Return(step_id) => Some(step_id),
            _ => None,
        };
        let result = match (&operation, author, returned_to) {
            (Operation::RestoreVideo { video }, Author::Person, Some(_)) => {
                put(&mut project, video);
                Ok(())
            }
            _ => operation.apply_checked(&mut project),
        };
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
            history.has_open_step = false;

            if is_changed {
                let undone = &history.entries[history.applied..];
                let undo_start = history
                    .undone_by
                    .map_or(history.entries.len(), |(_, start)| start);
                let is_own_draft = history.undone_by == Some((author, history.entries.len()))
                    && history.entries[history.applied..undo_start]
                        .iter()
                        .all(|entry| entry.author == author);
                let keep_undone = !undone.is_empty()
                    && (!matches!(kind, EditKind::Regular)
                        || (author != Author::Person && !is_own_draft));
                history
                    .last_step_id
                    .checked_add(
                        1 + u64::from(keep_undone)
                            + u64::from(keep_undone && undo_start < history.entries.len()),
                    )
                    .ok_or(OperationError::OutOfRange("history step number"))?;
                history.has_open_step = author == Author::Person && returned_to.is_none();
                if keep_undone {
                    history.keep_undone(before, undo_start);
                } else {
                    history.entries.truncate(history.applied);
                    history.undone_by = None;
                }
                let last = history.entries.last_mut();
                if let Some(entry) =
                    last.filter(|entry| author != Author::Person && entry.author == author)
                {
                    let entry = Arc::make_mut(entry);
                    entry.add(operation);
                    entry.at = SystemTime::now();
                    if returned_to.is_some() {
                        entry.returned_to = returned_to;
                    }
                    entry.after = after.clone();
                    self.project = Arc::new(project);
                    return Ok(());
                }

                history.push(author, operation, before, after, returned_to);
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

    pub fn undo_as(&mut self, author: Author, video_id: VideoId) -> Result<(), OperationError> {
        let applied = self.applied(video_id);
        if author == Author::Person {
            self.undo(video_id);
        } else if let Some(index) = applied.checked_sub(1) {
            let history = &self.histories[&video_id];
            let operation = Operation::RestoreVideo {
                video: Box::new(history.entries[index].before.clone()),
            };
            operation.apply_checked(&mut Project::clone(&self.project))?;
            let start = history
                .undone_by
                .filter(|(previous, _)| *previous == author)
                .map_or(applied, |(_, start)| start);
            self.go_to(video_id, index);
            if let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video_id) {
                history.undone_by = Some((author, start));
            }
        }
        Ok(())
    }

    pub fn redo(&mut self, video_id: VideoId) {
        self.go_to(video_id, self.applied(video_id) + 1);
    }

    pub fn return_to(
        &mut self,
        author: Author,
        video_id: VideoId,
        step_id: u64,
    ) -> Result<(), OperationError> {
        let video = self
            .video_at_step(video_id, step_id)
            .ok_or(OperationError::NotFound("history step"))?;
        let operation = Operation::RestoreVideo {
            video: Box::new(video.clone()),
        };
        self.apply_edit(author, operation, EditKind::Return(step_id))
    }

    pub fn go_to(&mut self, video_id: VideoId, applied: usize) {
        let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video_id) else {
            return;
        };
        history.applied = applied.min(history.entries.len());
        history.has_open_step = false;
        history.undone_by = None;

        let video = match history.entries.get(history.applied) {
            Some(next) => Some(&next.before),
            None => history.entries.last().map(|last| &last.after),
        };
        if let Some(video) = video {
            put(Arc::make_mut(&mut self.project), video);
        }
    }
}

fn step_before(entries: &[Arc<HistoryEntry>], position: usize) -> u64 {
    position
        .checked_sub(1)
        .map_or(0, |index| entries[index].step_id)
}

fn live_steps(
    entries: &[Arc<HistoryEntry>],
    mut position: usize,
) -> impl Iterator<Item = (usize, bool)> {
    std::iter::from_fn(move || {
        let index = position.checked_sub(1)?;
        let next = match entries[index].returned_to {
            Some(target) => entries
                .binary_search_by_key(&target, |entry| entry.step_id)
                .ok()
                .map(|index| index + 1),
            None => Some(index),
        };
        position = next.unwrap_or(0);
        Some((index, next.is_none()))
    })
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
