use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::ops::Range;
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
// Room in the history file for what stands around the entries.
const HISTORY_WRAPPER_BYTES: u64 = 256;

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

#[derive(Serialize, Deserialize)]
struct HistoryFile<T> {
    version: u32,
    project_id: ProjectId,
    history: T,
}

struct HistoryWriter<W> {
    inner: W,
    remaining: u64,
}

impl<W: Write> Write for HistoryWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(io::Error::other("history file exceeds its limit"));
        }
        let written = self.inner.write(bytes)?;
        self.remaining -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// What the history of a video holds of one reply of the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplySteps {
    /// The position just before its first step.
    pub before: usize,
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
            let steps = fitting_steps(history);
            let left_out_count = history.entries.len() - steps.len();
            if left_out_count > 0 {
                tracing::info!(
                    video_id = %video_id,
                    kept_count = steps.len(),
                    left_out_count,
                    "history steps left out"
                );
            }
            let history = History {
                applied: history.applied - steps.start,
                entries: history.entries[steps].to_vec(),
                has_open_step: false,
            };
            let saved = HistoryFile {
                version: HISTORY_VERSION,
                project_id: self.project.project_id,
                history: &history,
            };
            let pending = path.with_extension("pending");
            let _ = fs::remove_file(&pending);
            if history.entries.is_empty() {
                prepared.push((path, None));
                continue;
            }
            if let Ok(file) = File::create_new(&pending) {
                let mut writer = io::BufWriter::new(HistoryWriter {
                    inner: file,
                    remaining: MAX_HISTORY_BYTES,
                });
                if serde_json::to_writer(&mut writer, &saved).is_ok()
                    && writer.flush().is_ok()
                    && writer.get_ref().inner.sync_all().is_ok()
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

    pub fn set_project_id(&mut self, project_id: ProjectId) {
        self.project_mut().project_id = project_id;
    }

    /// A lone video that carries the project's name takes the new one too.
    pub fn rename_project(&mut self, name: String) {
        let project = Arc::make_mut(&mut self.project);
        let old = std::mem::replace(&mut project.name, name.clone());
        let [video] = project.videos.as_mut_slice() else {
            return;
        };
        if video.name != old {
            return;
        }
        video.name.clone_from(&name);
        // A history that does not match its video is dropped, and undo must not restore the name.
        let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video.video_id) else {
            return;
        };
        for entry in &mut history.entries {
            let entry = Arc::make_mut(entry);
            for snapshot in [&mut entry.before, &mut entry.after] {
                if snapshot.name == old {
                    snapshot.name.clone_from(&name);
                }
            }
        }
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
        let before = entries.iter().position(|entry| entry.author == reply)?;
        let position = self.applied(video_id);
        let (kept, taken_back) = entries.split_at(position.max(before));
        let of_reply = |entries: &[Arc<HistoryEntry>]| {
            entries.iter().filter(|entry| entry.author == reply).count()
        };
        let applied = of_reply(&kept[before..]);
        let end = if applied > 0 { position } else { entries.len() };
        let others = entries[before..end]
            .iter()
            .filter(|entry| entry.author != reply);
        let by_person = others
            .clone()
            .filter(|entry| entry.author == Author::Person)
            .count();

        Some(ReplySteps {
            before,
            applied,
            undone: of_reply(taken_back),
            by_person,
            by_agent: others.count() - by_person,
        })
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

        if let Operation::DeleteVideo { video_id } = &operation
            && let Some(history) = Arc::make_mut(&mut self.histories).get_mut(video_id)
        {
            // Saving an empty history removes its file.
            *history = History::default();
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
                history.entries.truncate(history.applied);
                let last = history.entries.last_mut();
                if let Some(entry) =
                    last.filter(|entry| author != Author::Person && entry.author == author)
                {
                    let entry = Arc::make_mut(entry);
                    entry.add(operation);
                    entry.at = SystemTime::now();
                    entry.after = after.clone();
                    self.project = Arc::new(project);
                    return Ok(());
                }

                history.entries.push(Arc::new(HistoryEntry {
                    operation,
                    author,
                    at: SystemTime::now(),
                    before: before.clone(),
                    after: after.clone(),
                }));
                if history.entries.len() > MAX_HISTORY_STEPS {
                    history.entries.remove(0);
                }
                history.applied = history.entries.len();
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
        // A drag that made a layer goes on changing it, and its step stays the one that adds it.
        let operation = match (&entry.operation, operation) {
            (
                Operation::AddEffectLayer { layer: added, .. },
                Operation::SetEffectLayer { video_id, layer },
            ) if added.effect_id == layer.effect_id => {
                Operation::AddEffectLayer { video_id, layer }
            }
            (_, operation) => operation,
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
        operation.apply_checked(&mut project)?;

        entry.after = found(&project, entry.before.video_id)?.clone();
        entry.operation = operation;
        entry.at = SystemTime::now();
        self.project = Arc::new(project);

        Ok(true)
    }

    /// Makes the newest step a part of the one before it, so that one undo takes back both.
    pub fn join_last_step(&mut self, video_id: VideoId) {
        let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video_id) else {
            return;
        };
        if history.applied < 2 || history.applied < history.entries.len() {
            return;
        }
        let Some(last) = history.entries.pop() else {
            return;
        };
        if let Some(entry) = history.entries.last_mut() {
            let entry = Arc::make_mut(entry);
            entry.add(last.operation.clone());
            entry.after = last.after.clone();
            entry.at = last.at;
        }
        history.applied = history.entries.len();
        history.has_open_step = false;
    }

    pub fn undo(&mut self, video_id: VideoId) {
        self.go_to(video_id, self.applied(video_id).saturating_sub(1));
    }

    pub fn redo(&mut self, video_id: VideoId) {
        self.go_to(video_id, self.applied(video_id) + 1);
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

/// The steps around the current one that fit in the history file. The oldest steps are left out
/// first, then the farthest redo steps.
fn fitting_steps(history: &History) -> Range<usize> {
    let mut left = MAX_HISTORY_BYTES - HISTORY_WRAPPER_BYTES;
    let mut fits = |entry: &Arc<HistoryEntry>| {
        let mut measured = HistoryWriter {
            inner: io::sink(),
            // One byte for the comma between entries.
            remaining: left.saturating_sub(1),
        };
        let is_fitting = serde_json::to_writer(&mut measured, entry).is_ok();
        if is_fitting {
            left = measured.remaining;
        }
        is_fitting
    };

    let (undo, redo) = history.entries.split_at(history.applied);
    let end = history.applied + redo.iter().take_while(|entry| fits(entry)).count();
    let start = history.applied - undo.iter().rev().take_while(|entry| fits(entry)).count();

    start..end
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
