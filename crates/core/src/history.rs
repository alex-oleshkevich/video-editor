use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::operation::{Operation, OperationError};
use crate::project::{Brief, MessageId, Project, ProjectId, Video, VideoId};
use crate::storage::{folder_inside, validate};

const HISTORY_VERSION: u32 = 1;
const MAX_HISTORY_STEPS: usize = 100;
// Each undo and return adds a step and pushes the oldest one out of the history.
const MAX_REPLY_STEPS: usize = 10;
const MAX_HISTORY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LOADED_STEP_ID: u64 = u64::MAX / 2;
// Room in the history file for what stands around the entries.
const HISTORY_WRAPPER_BYTES: u64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Author {
    Person,
    /// The agent, while it answers this message of the person.
    Agent(MessageId),
}

/// An operation checked against one immutable project snapshot.
pub struct PreparedEdit {
    before: Arc<Project>,
    operation: Operation,
    result: Result<Arc<Project>, OperationError>,
}

impl PreparedEdit {
    pub fn new(before: Arc<Project>, operation: Operation) -> Self {
        let mut after = Project::clone(&before);
        let result = operation
            .apply_checked(&mut after)
            .map(|()| Arc::new(after));
        Self {
            before,
            operation,
            result,
        }
    }

    pub fn result(&self) -> Result<&Arc<Project>, &OperationError> {
        self.result.as_ref()
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brief: Option<BriefChange>,
}

/// The brief of the project around a step that changed it. A step without it leaves the brief
/// alone, because the brief may have changed in the history of another video since.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct BriefChange {
    before: Option<Brief>,
    after: Option<Brief>,
}

impl HistoryEntry {
    pub fn is_edit(&self) -> bool {
        self.author != Author::Person
            || self.returned_to.is_none()
            || !matches!(self.operation, Operation::RestoreVideo { .. })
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

    fn returned_video(&self) -> Option<&Video> {
        let operations = match &self.operation {
            Operation::Batch { operations } => operations.as_slice(),
            operation => std::slice::from_ref(operation),
        };
        operations
            .iter()
            .rev()
            .find_map(|operation| match operation {
                Operation::RestoreVideo { video } => Some(&**video),
                _ => None,
            })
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

    fn add_brief(&mut self, change: Option<BriefChange>) {
        let Some(mut change) = change else {
            return;
        };
        if let Some(first) = self.brief.take() {
            change.before = first.before;
        }
        self.brief = Some(change);
    }
}

/// The brief after `to` steps, from `brief` as it is after `from` steps. One that a step of
/// another video changed since stays.
fn brief_at(
    entries: &[Arc<HistoryEntry>],
    brief: &Option<Brief>,
    from: usize,
    to: usize,
) -> Option<Brief> {
    let mut brief = brief.clone();
    let changes = |range: Range<usize>| {
        let steps = entries[range].iter();
        steps.filter_map(|entry| entry.brief.as_ref())
    };
    if to < from {
        for change in changes(to..from).rev() {
            if brief == change.after {
                brief.clone_from(&change.before);
            }
        }
    } else {
        for change in changes(from..to) {
            if brief == change.before {
                brief.clone_from(&change.after);
            }
        }
    }
    brief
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
    /// Who undid since the last step, and from how many applied steps. The person comes first.
    #[serde(skip)]
    undone_by: Vec<(Author, usize)>,
}

impl History {
    fn push(
        &mut self,
        author: Author,
        operation: Operation,
        before: &Video,
        after: &Video,
        returned_to: Option<u64>,
        brief: Option<BriefChange>,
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
            brief,
        }));
        if self.entries.len() > MAX_HISTORY_STEPS {
            self.entries.remove(0);
        }
        self.applied = self.entries.len();
        self.undone_by.clear();
    }

    fn keep_undone(&mut self, brief: &Option<Brief>) {
        let entries = self.entries.clone();
        let applied = self.applied;
        let mut undos = vec![(Author::Person, entries.len())];
        undos.append(&mut self.undone_by);
        let ends: Vec<usize> = undos[1..]
            .iter()
            .map(|(_, start)| *start)
            .chain([applied])
            .collect();

        for ((author, start), end) in undos.into_iter().zip(ends) {
            if end < start {
                let before = &entries[start - 1].after;
                let after = &entries[end].before;
                let brief_before = brief_at(&entries, brief, applied, start);
                let brief_after = brief_at(&entries, brief, applied, end);
                let brief = (brief_before != brief_after).then_some(BriefChange {
                    before: brief_before,
                    after: brief_after,
                });
                self.push_restore(author, before, after, step_before(&entries, end), brief);
            }
        }
    }

    fn push_restore(
        &mut self,
        author: Author,
        before: &Video,
        after: &Video,
        step_id: u64,
        brief: Option<BriefChange>,
    ) {
        let operation = Operation::RestoreVideo {
            video: Box::new(after.clone()),
        };
        self.push(author, operation, before, after, Some(step_id), brief);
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
    Arrival,
    Render,
    Return(u64),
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplySteps {
    /// The step to return to when undoing the reply, or 0 for the start.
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

/// A drag of several items is a `Batch`, and so are some inserts.
fn is_same_kind(open: &Operation, next: &Operation) -> bool {
    match (open, next) {
        (Operation::Batch { operations: open }, Operation::Batch { operations: next }) => {
            open.len() == next.len()
                && open
                    .iter()
                    .zip(next)
                    .all(|(open, next)| is_same_kind(open, next))
        }
        _ => std::mem::discriminant(open) == std::mem::discriminant(next),
    }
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
                            && history.last_step_id <= MAX_LOADED_STEP_ID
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
                let mut briefs = entry
                    .brief
                    .iter()
                    .flat_map(|change| [&change.before, &change.after]);
                if !briefs.all(|brief| brief.as_ref().is_none_or(Brief::is_valid)) {
                    return false;
                }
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
                last_step_id: history.last_step_id,
                ..History::default()
            };
            let saved = HistoryFile {
                version: HISTORY_VERSION,
                project_id: self.project.project_id,
                history: &history,
            };
            let pending = path.with_extension("pending");
            let _ = fs::remove_file(&pending);
            if history.last_step_id == 0 {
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

    pub fn length_before_reply(&self, video_id: VideoId, message_id: MessageId) -> i64 {
        let entries = self.entries(video_id);
        let Some(first) = entries
            .iter()
            .position(|entry| entry.author == Author::Agent(message_id))
        else {
            return self.project.video(video_id).map_or(0, Video::duration);
        };

        let mut oldest = None;
        for index in live_steps(entries, self.applied(video_id)) {
            if index < first {
                return entries[index].after.duration();
            }
            oldest = Some(&entries[index]);
        }
        // A return can push the step it returned to out of the history.
        oldest
            .filter(|entry| entry.returned_to.is_some())
            .and_then(|entry| entry.returned_video())
            .unwrap_or(&entries[0].before)
            .duration()
    }

    pub fn is_in_effect(&self, video_id: VideoId, index: usize) -> bool {
        live_steps(self.entries(video_id), self.applied(video_id))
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
            let mut boundary = position;
            let (mut by_person, mut by_agent) = (0, 0);
            loop {
                let mut before = boundary;
                let counted = usize::from(boundary == position);
                for index in live_steps(entries, boundary) {
                    let entry = &entries[index];
                    if !entry.is_edit() {
                        continue;
                    }
                    match entry.author {
                        author if author == reply => {
                            steps.applied += counted;
                            before = index;
                            steps.by_person = by_person;
                            steps.by_agent = by_agent;
                        }
                        Author::Person => by_person += counted,
                        Author::Agent(_) => by_agent += counted,
                    }
                }
                if before == boundary {
                    break;
                }
                steps.before = step_before(entries, before);
                boundary = before;
                (by_person, by_agent) = (steps.by_person, steps.by_agent);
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

    pub fn apply(&mut self, operation: Operation) -> Result<(), OperationError> {
        self.apply_as(Author::Person, operation)
    }

    pub fn commit_prepared(&mut self, edit: PreparedEdit) -> Option<Result<(), OperationError>> {
        if !Arc::ptr_eq(&self.project, &edit.before) {
            return None;
        }
        Some(self.record_edit(
            Author::Person,
            edit.operation,
            EditKind::Regular,
            edit.result,
        ))
    }

    pub fn restore_video(&mut self, video: Video) -> Result<(), OperationError> {
        let video_id = video.video_id;
        let operation = Operation::RestoreVideo {
            video: Box::new(video),
        };
        if self.can_redo(video_id)
            && let Some(last) = self.entries(video_id).last()
        {
            let mut latest = Project::clone(&self.project);
            put(&mut latest, &last.after);
            operation.apply_checked(&mut latest)?;
        }
        self.apply_edit(Author::Person, operation, EditKind::Render)
    }

    /// Everything the agent does for one message is one step, unless the person edits in between.
    /// A locked track refuses the edit, whoever makes it.
    pub fn apply_as(&mut self, author: Author, operation: Operation) -> Result<(), OperationError> {
        self.apply_edit(author, operation, EditKind::Regular)
    }

    pub fn apply_arrival(
        &mut self,
        author: Author,
        operation: Operation,
    ) -> Result<(), OperationError> {
        self.apply_edit(author, operation, EditKind::Arrival)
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
        if let Some(step_id) = returned_to
            && let Some(video_id) = operation.video_id()?
        {
            let entries = self.entries(video_id);
            let target = entries.iter().position(|entry| entry.step_id == step_id);
            let target = target.map_or(0, |index| index + 1);
            project.brief = brief_at(entries, &project.brief, self.applied(video_id), target);
        }
        let result = match (&operation, author, returned_to) {
            (Operation::RestoreVideo { video }, Author::Person, Some(_)) => {
                put(&mut project, video);
                Ok(())
            }
            _ => operation.apply_checked(&mut project),
        };
        self.record_edit(author, operation, kind, result.map(|()| Arc::new(project)))
    }

    fn record_edit(
        &mut self,
        author: Author,
        operation: Operation,
        kind: EditKind,
        result: Result<Arc<Project>, OperationError>,
    ) -> Result<(), OperationError> {
        let project = match result {
            Ok(project) => project,
            Err(error) => {
                // A drag whose first step is refused must not replace the step before it.
                let history = operation
                    .video_id()?
                    .and_then(|video_id| Arc::make_mut(&mut self.histories).get_mut(&video_id));
                if let Some(history) = history {
                    history.has_open_step = false;
                }
                return Err(error);
            }
        };
        let returned_to = match kind {
            EditKind::Return(step_id) => Some(step_id),
            _ => None,
        };

        if let Operation::DeleteVideo { video_id } = &operation
            && let Some(history) = Arc::make_mut(&mut self.histories).get_mut(video_id)
        {
            // Saving an empty history removes its file.
            *history = History::default();
        }
        if let Some(video_id) = operation.video_id()? {
            let before = found(&self.project, video_id)?;
            let after = found(&project, video_id)?;
            let brief = (self.project.brief != project.brief).then(|| BriefChange {
                before: self.project.brief.clone(),
                after: project.brief.clone(),
            });
            let history = Arc::make_mut(&mut self.histories)
                .entry(video_id)
                .or_default();
            let is_other_step = author == Author::Person
                && returned_to.is_some_and(|step_id| {
                    step_id != step_before(&history.entries, history.applied)
                });
            history.has_open_step = false;

            if before != after || brief.is_some() || is_other_step {
                let undone = &history.entries[history.applied..];
                let is_own_draft = history.undone_by == [(author, history.entries.len())]
                    && undone.iter().all(|entry| entry.author == author);
                let keeps_undone = match kind {
                    EditKind::Regular => author != Author::Person && !is_own_draft,
                    EditKind::Arrival => author == Author::Person || !is_own_draft,
                    EditKind::Render | EditKind::Return(_) => true,
                };
                let keep_undone = !undone.is_empty() && keeps_undone;
                let is_own = |by: &Author| *by == author;
                let own_steps = history.entries.iter().map(|entry| &entry.author);
                let own_undos = history.undone_by.iter().map(|(by, _)| by);
                // The edit joins the return of its own undo and is a step of its own otherwise.
                let joins = own_undos.clone().next_back().is_some_and(is_own);
                let new_count = own_steps.chain(own_undos).filter(|by| is_own(by)).count()
                    + usize::from(!joins);
                if keep_undone
                    && author != Author::Person
                    && !matches!(kind, EditKind::Arrival)
                    && new_count > MAX_REPLY_STEPS
                {
                    return Err(OperationError::TooManyReturns);
                }
                history
                    .last_step_id
                    .checked_add(2 + history.undone_by.len() as u64)
                    .ok_or(OperationError::OutOfRange("history step number"))?;
                history.has_open_step = author == Author::Person && returned_to.is_none();
                if keep_undone {
                    history.keep_undone(&self.project.brief);
                } else {
                    history.entries.truncate(history.applied);
                    history.undone_by.clear();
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
                    entry.add_brief(brief);
                    self.project = project;
                    return Ok(());
                }

                history.push(author, operation, before, after, returned_to, brief);
            }
        }
        self.project = project;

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
        // A copy can end between two moves, and its step is not the drag's.
        if !is_same_kind(&entry.operation, &operation) {
            return self.apply(operation).map(|()| true);
        }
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
            brief: self.project.brief.clone(),
        };
        operation.apply_checked(&mut project)?;

        entry.after = found(&project, entry.before.video_id)?.clone();
        if let Some(brief) = &mut entry.brief {
            brief.after.clone_from(&project.brief);
        }
        entry.operation = operation;
        entry.at = entry.at.max(SystemTime::now());
        self.project = Arc::new(project);

        Ok(true)
    }

    /// Makes the newest step a part of the one before it, so that one undo takes back both.
    pub fn join_last_step(&mut self, video_id: VideoId) {
        let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video_id) else {
            return;
        };
        if history.applied < 2
            || history.applied < history.entries.len()
            || history
                .entries
                .last()
                .is_some_and(|entry| entry.returned_to.is_some())
        {
            return;
        }
        let Some(last) = history.entries.pop() else {
            return;
        };
        if let Some(entry) = history.entries.last_mut() {
            let entry = Arc::make_mut(entry);
            entry.add(last.operation.clone());
            entry.after = last.after.clone();
            entry.add_brief(last.brief.clone());
            entry.at = last.at;
        }
        history.applied = history.entries.len();
        history.has_open_step = false;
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
            self.move_to(author, video_id, index);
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
        self.move_to(Author::Person, video_id, applied);
    }

    fn move_to(&mut self, author: Author, video_id: VideoId, applied: usize) {
        let Some(history) = Arc::make_mut(&mut self.histories).get_mut(&video_id) else {
            return;
        };
        let applied = applied.min(history.entries.len());
        let last = history.undone_by.last();
        if applied < history.applied && last.map_or(Author::Person, |(last, _)| *last) != author {
            history.undone_by.push((author, history.applied));
        }
        history.undone_by.retain(|(_, start)| *start > applied);
        let brief = brief_at(
            &history.entries,
            &self.project.brief,
            history.applied,
            applied,
        );
        history.applied = applied;
        history.has_open_step = false;

        let video = match history.entries.get(history.applied) {
            Some(next) => Some(&next.before),
            None => history.entries.last().map(|last| &last.after),
        };
        if let Some(video) = video {
            let project = Arc::make_mut(&mut self.project);
            put(project, video);
            project.brief = brief;
        }
    }
}

fn step_before(entries: &[Arc<HistoryEntry>], position: usize) -> u64 {
    position
        .checked_sub(1)
        .map_or(0, |index| entries[index].step_id)
}

fn live_steps(entries: &[Arc<HistoryEntry>], mut position: usize) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let index = position.checked_sub(1)?;
        position = match entries[index].returned_to {
            Some(target) => entries
                .binary_search_by_key(&target, |entry| entry.step_id)
                .map_or(0, |index| index + 1),
            None => index,
        };
        Some(index)
    })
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
