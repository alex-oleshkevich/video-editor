use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;

use agent_client_protocol::v1::schema::{
    ContentBlock, Diff, SessionUpdate, ToolCallContent, ToolCallId, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind,
};
use serde_json::Value;

use crate::tools::{SERVER_NAME, tools};

const MAX_FILES: usize = 50;
/// A question with more files than this is refused: nobody reads so many names.
pub const MAX_REQUEST_FILES: usize = 500;
const MAX_KEPT_CALLS: usize = 32;
// All the text of one question. More is refused: nothing is cut that the person cannot open.
const MAX_REQUEST_LINES: usize = 4000;
const MAX_LINE_CHARS: usize = 300;
const MAX_PATH_CHARS: usize = 1000;
/// Longer text of a card is folded after this many lines.
pub const FOLDED_LINES: usize = 8;
// Input with these in a name, at any depth, says where something goes or what access is asked.
const REACHING_NAMES: [&str; 8] = [
    "network",
    "url",
    "uri",
    "host",
    "domain",
    "permission",
    "filesystem",
    "sandbox",
];
const PROJECT_FILE: &str = "project.json";

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

pub struct PermissionRequest {
    /// A card is answered by this, never by its place in the list.
    pub request_id: u64,
    pub kind: PermissionKind,
    pub title: Vec<String>,
    /// The project file and the files outside the project come first.
    pub files: Vec<PermissionFile>,
    /// The names of the files after those, so no file is allowed unseen.
    pub other_files: Vec<String>,
    /// What leads to the network or out of the project: never folded.
    pub reach: Vec<String>,
    pub command: Vec<String>,
    /// All else the agent sent with the question: its text and the rest of the call's input.
    pub details: Vec<String>,
    pub reply: Sender<bool>,
    /// All about the call proves a tool of the editor itself.
    is_editor_tool: bool,
}

impl PermissionRequest {
    /// The question the app itself asks before it gives a message to an agent that never asks.
    pub(crate) fn not_asking(reply: Sender<bool>) -> Self {
        Self::by_the_app(PermissionKind::StartWithoutAsking, Vec::new(), reply)
    }

    /// The question the app itself asks before it queues an export for an agent. `details` are
    /// read from the project by the app.
    pub fn export(details: Vec<String>, reply: Sender<bool>) -> Self {
        Self::by_the_app(PermissionKind::Export, details, reply)
    }

    fn by_the_app(kind: PermissionKind, details: Vec<String>, reply: Sender<bool>) -> Self {
        Self {
            request_id: NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed),
            kind,
            title: Vec::new(),
            files: Vec::new(),
            other_files: Vec::new(),
            reach: Vec::new(),
            command: Vec::new(),
            details,
            reply,
            is_editor_tool: false,
        }
    }

    /// The answer for a person who asked not to be asked: yes to a tool of the editor and no to
    /// all else. A refused request comes back, to be shown.
    pub fn answer_unasked(self) -> Option<Self> {
        let _ = self.reply.send(self.is_editor_tool);

        (!self.is_editor_tool).then_some(self)
    }
}

/// How an agent names a tool of an MCP server in a question, as its source code writes it. An
/// agent that is not here gets no yes without the person.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Naming {
    GeminiCli,
    Goose,
}

impl Naming {
    /// By the name the agent gives itself when the session starts.
    pub(crate) fn of(agent_name: &str) -> Option<Self> {
        match agent_name {
            "gemini-cli" => Some(Self::GeminiCli),
            "goose" => Some(Self::Goose),
            _ => None,
        }
    }

    // Only what this question says itself: an earlier message cannot vouch for it.
    fn names(self, question: &ToolCallUpdate, tool: &str) -> bool {
        let title = question.fields.title.as_deref();
        let input = question.fields.raw_input.as_ref();
        match self {
            // The agent fills this from the tool it holds; the title is the arguments.
            Self::GeminiCli => question
                .meta
                .as_ref()
                .and_then(|meta| meta.get("gemini-cli")?.get("mcp"))
                .is_some_and(|mcp| mcp["server_name"] == SERVER_NAME && mcp["tool_name"] == tool),
            // The words of the model can only follow the dot, after the name of the tool.
            Self::Goose => {
                let name = format!("{SERVER_NAME}: {}", tool.replace('_', " "));
                let after = title.and_then(|title| title.strip_prefix(&name));
                input.is_some_and(Value::is_object)
                    && after.is_some_and(|after| after.is_empty() || after.starts_with(" · "))
            }
        }
    }
}

fn is_editor_tool(naming: Naming, question: &ToolCallUpdate, call: &Call) -> bool {
    let touches_nothing = matches!(call.kind, None | Some(ToolKind::Other))
        && call.diffs.is_empty()
        && call.locations.is_empty()
        && call.other_content.is_empty();

    touches_nothing
        && tools().iter().any(|tool| {
            let fields = tool
                .input_schema
                .get("properties")
                .and_then(Value::as_object);
            let has_only_its_fields = match &call.input {
                None | Some(Value::Null) => true,
                Some(Value::Object(input)) => input
                    .keys()
                    .all(|name| fields.is_some_and(|fields| fields.contains_key(name))),
                Some(_) => false,
            };

            naming.names(question, &tool.name) && has_only_its_fields
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionKind {
    Edit,
    Delete,
    Move,
    Read,
    Search,
    Run,
    Fetch,
    Other,
    StartWithoutAsking,
    Export,
}

/// Why the app said no to a question of the agent by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    TooManyFiles,
    TooLong,
    /// It said nothing the person could decide on.
    Nothing,
}

pub struct PermissionFile {
    /// Relative to the project folder for a file inside it, else the full path.
    pub path: String,
    pub place: FilePlace,
    /// Lines that start with `-` or `+`; none when the agent sent no change.
    pub change: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FilePlace {
    ProjectFile,
    Outside,
    Inside,
}

/// What the agent said about one call in all its messages: a later one replaces what it names.
#[derive(Clone, Default)]
struct Call {
    title: Option<String>,
    kind: Option<ToolKind>,
    input: Option<Value>,
    diffs: Vec<Diff>,
    other_content: Vec<ToolCallContent>,
    locations: Vec<PathBuf>,
}

impl Call {
    fn update(&mut self, fields: &ToolCallUpdateFields) {
        self.title = fields.title.clone().or(self.title.take());
        self.kind = fields.kind.or(self.kind);
        self.input = fields.raw_input.clone().or(self.input.take());
        if let Some(content) = &fields.content {
            let (diffs, other): (Vec<_>, Vec<_>) = content
                .iter()
                .cloned()
                .partition(|content| matches!(content, ToolCallContent::Diff(_)));
            // A change that was shown once stays until another takes its place.
            if !diffs.is_empty() {
                self.diffs = diffs
                    .into_iter()
                    .filter_map(|content| match content {
                        ToolCallContent::Diff(diff) => Some(diff),
                        _ => None,
                    })
                    .collect();
            }
            if !other.is_empty() {
                self.other_content = other;
            }
        }
        if let Some(locations) = &fields.locations {
            self.locations = locations.iter().map(|at| at.path.clone()).collect();
        }
    }
}

/// An agent announces a call before it asks about it, and the question repeats only what changed.
#[derive(Default)]
pub(crate) struct Announced(VecDeque<(ToolCallId, Call)>);

impl Announced {
    pub(crate) fn remember(&mut self, update: &SessionUpdate) {
        let (call_id, fields) = match update {
            SessionUpdate::ToolCall(call) => {
                let fields = ToolCallUpdateFields::new()
                    .title(call.title.clone())
                    .kind(call.kind)
                    .content(call.content.clone())
                    .locations(call.locations.clone())
                    .raw_input(call.raw_input.clone());
                (&call.tool_call_id, fields)
            }
            SessionUpdate::ToolCallUpdate(update) => (&update.tool_call_id, update.fields.clone()),
            _ => return,
        };
        let at = self.0.iter().position(|(kept, _)| kept == call_id);
        let mut call = at
            .and_then(|at| self.0.remove(at))
            .map(|(_, call)| call)
            .unwrap_or_default();
        call.update(&fields);
        self.0.push_back((call_id.clone(), call));
        if self.0.len() > MAX_KEPT_CALLS {
            self.0.pop_front();
        }
    }

    /// What the question shows, without the answer. `session_folder` is where relative paths of
    /// the agent start. The result reads the file system.
    pub(crate) fn describe(
        &self,
        question: &ToolCallUpdate,
        session_folder: &Path,
        naming: Option<Naming>,
    ) -> Result<impl FnOnce(Option<&Path>, Sender<bool>) -> PermissionRequest + Send + use<>, Refused>
    {
        let announced = self.0.iter().find(|(id, _)| *id == question.tool_call_id);
        let mut call = announced.map_or_else(Call::default, |(_, call)| call.clone());
        call.update(&question.fields);
        let is_named = naming.is_some_and(|naming| is_editor_tool(naming, question, &call));

        let mut paths: Vec<PathBuf> = Vec::new();
        let changed = call.diffs.iter().map(|diff| &diff.path);
        for path in call.locations.iter().chain(changed) {
            let path = session_folder.join(path);
            if !paths.contains(&path) {
                paths.push(path);
            }
            if paths.len() > MAX_REQUEST_FILES {
                return Err(Refused::TooManyFiles);
            }
        }

        let mut shown = Shown::default();
        let title = shown.lines("", call.title.as_deref().unwrap_or_default())?;
        let (command_text, input) = command_and_input(call.input);
        let command = shown.lines("", &command_text)?;
        let mut details = Vec::new();
        for content in &call.other_content {
            let text = match content {
                ToolCallContent::Content(content) => match &content.content {
                    ContentBlock::Text(text) => text.text.clone(),
                    ContentBlock::ResourceLink(link) => link.uri.clone(),
                    _ => "[attachment]".to_owned(),
                },
                ToolCallContent::Terminal(_) => "[terminal]".to_owned(),
                _ => "[attachment]".to_owned(),
            };
            details.extend(shown.lines("", &text)?);
        }
        // An address far down in a long text is shown above the fold too.
        let mut reach: Vec<String> = [&command, &details]
            .into_iter()
            .flat_map(|lines| lines.iter().skip(FOLDED_LINES))
            .filter(|line| line.contains("://"))
            .cloned()
            .collect();
        let mut entries = Vec::new();
        for entry in input {
            entries.push((shown.lines("", &entry.text)?, entry));
        }
        let mut changes = Vec::new();
        for diff in &call.diffs {
            changes.push((session_folder.join(&diff.path), shown.change(diff)?));
        }

        let blank = |lines: &[String]| lines.iter().all(|line| line.trim().is_empty());
        let says_nothing = entries.iter().all(|(lines, ..)| blank(lines));
        if paths.is_empty() && says_nothing && blank(&title) && blank(&command) && blank(&details) {
            return Err(Refused::Nothing);
        }
        let kind = match call.kind {
            Some(ToolKind::Edit) => PermissionKind::Edit,
            Some(ToolKind::Delete) => PermissionKind::Delete,
            Some(ToolKind::Move) => PermissionKind::Move,
            Some(ToolKind::Read) => PermissionKind::Read,
            Some(ToolKind::Search) => PermissionKind::Search,
            Some(ToolKind::Execute) => PermissionKind::Run,
            Some(ToolKind::Fetch) => PermissionKind::Fetch,
            _ => PermissionKind::Other,
        };

        let session_folder = session_folder.to_owned();
        Ok(move |project: Option<&Path>, reply| {
            let real_project = project.map(|folder| resolve(folder).0);
            let leaves_project = |path: &PathBuf| {
                let (real, is_broken_link) = resolve(&session_folder.join(path));
                let (place, _) = place(&real, is_broken_link, real_project.as_deref());
                path.starts_with("~") || place == FilePlace::Outside
            };
            for (lines, entry) in entries {
                let leaving: Vec<&PathBuf> = entry
                    .paths
                    .iter()
                    .filter(|path| leaves_project(path))
                    .collect();
                if !entry.is_network && leaving.is_empty() {
                    details.extend(lines);
                } else if lines.len() <= FOLDED_LINES {
                    reach.extend(lines);
                } else {
                    // A whole file can be one input: what reaches is shown first, all of it below.
                    let reaches = |line: &str| {
                        line.contains("://")
                            || entry.keys.iter().any(|key| line.contains(key))
                            || leaving
                                .iter()
                                .any(|path| line.contains(&*path.to_string_lossy()))
                    };
                    let after_name = lines.iter().skip(1).filter(|line| reaches(line));
                    reach.extend(lines.first().into_iter().chain(after_name).cloned());
                    details.extend(lines);
                }
            }
            let mut files = files(paths, &changes, project);
            let other_files = files.split_off(files.len().min(MAX_FILES));
            let is_editor_tool = is_named && reach.is_empty() && command.is_empty();
            PermissionRequest {
                request_id: NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed),
                kind,
                title,
                files,
                other_files: other_files.into_iter().map(|file| file.path).collect(),
                reach,
                command,
                details,
                reply,
                is_editor_tool,
            }
        })
    }
}

/// One part of the input of a call that is not its command.
struct Entry {
    text: String,
    is_network: bool,
    /// The names inside the value that say where something goes, as the text writes them.
    keys: Vec<String>,
    paths: Vec<PathBuf>,
}

impl Entry {
    fn new(name: &str, value: &Value) -> Self {
        let written = match value {
            Value::String(text) => text.clone(),
            other => format!("{other:#}"),
        };
        let (mut names, mut strings) = (Vec::new(), Vec::new());
        collect(value, &mut names, &mut strings);
        let is_reaching = |name: &str| {
            let name = name.to_lowercase();
            REACHING_NAMES
                .iter()
                .any(|reaching| name.contains(reaching))
        };
        let keys: Vec<String> = names
            .into_iter()
            .filter(|name| is_reaching(name))
            .map(|name| format!("\"{name}\""))
            .collect();
        let is_network = is_reaching(name)
            || !keys.is_empty()
            || strings.iter().any(|text| text.contains("://"));
        let paths = strings
            .into_iter()
            .filter(|text| {
                let path = Path::new(text);
                path.is_absolute()
                    || text.starts_with('~')
                    || path.components().any(|part| part == Component::ParentDir)
            })
            .map(PathBuf::from)
            .collect();
        let text = if name.is_empty() {
            written
        } else {
            format!("{name}: {written}")
        };

        Self {
            text,
            is_network,
            keys,
            paths,
        }
    }
}

/// All the names and all the texts inside a value, however deep.
fn collect<'a>(value: &'a Value, names: &mut Vec<&'a str>, strings: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => strings.push(text),
        Value::Array(values) => {
            for value in values {
                collect(value, names, strings);
            }
        }
        Value::Object(fields) => {
            for (name, value) in fields {
                names.push(name);
                collect(value, names, strings);
            }
        }
        _ => {}
    }
}

/// The command with its arguments, and the rest of the input.
fn command_and_input(input: Option<Value>) -> (String, Vec<Entry>) {
    let mut input = match input {
        Some(Value::Object(input)) => input,
        Some(Value::Null) | None => return (String::new(), Vec::new()),
        Some(other) => return (String::new(), vec![Entry::new("", &other)]),
    };
    let word = |value: &Value| {
        let text = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
        if text.contains(char::is_whitespace) {
            format!("\"{text}\"")
        } else {
            text
        }
    };
    let mut command = match input.remove("command") {
        Some(Value::String(text)) => text,
        Some(Value::Array(parts)) => parts.iter().map(word).collect::<Vec<_>>().join(" "),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    if !command.is_empty() {
        match input.remove("args") {
            Some(Value::Array(arguments)) => {
                for argument in &arguments {
                    command.push(' ');
                    command.push_str(&word(argument));
                }
            }
            Some(other) => {
                input.insert("args".to_owned(), other);
            }
            None => {}
        }
    }
    let rest = input
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(name, value)| Entry::new(name, value))
        .collect();

    (command, rest)
}

/// Text of the agent made safe to show: nothing is dropped, and all of it counts to one limit.
#[derive(Default)]
struct Shown(usize);

impl Shown {
    /// Every kind of line break stays one, and a long line goes on in the next.
    fn lines(&mut self, sign: &str, text: &str) -> Result<Vec<String>, Refused> {
        let mut shown = Vec::new();
        if text.is_empty() {
            return Ok(shown);
        }
        let breaks = [
            '\n', '\r', '\u{0B}', '\u{0C}', '\u{85}', '\u{2028}', '\u{2029}',
        ];
        let text = text.replace("\r\n", "\n");
        for line in text.split(breaks) {
            let characters: Vec<char> = line.chars().collect();
            let parts = characters.chunks(MAX_LINE_CHARS);
            // An empty line is a line too.
            let empty = characters.is_empty().then_some(&[][..]);
            for part in empty.into_iter().chain(parts) {
                self.0 += 1;
                if self.0 > MAX_REQUEST_LINES {
                    return Err(Refused::TooLong);
                }
                let part: String = part.iter().collect();
                shown.push(format!("{sign}{}", plain(&part)));
            }
        }

        Ok(shown)
    }

    fn change(&mut self, diff: &Diff) -> Result<Vec<String>, Refused> {
        let old: Vec<&str> = diff
            .old_text
            .as_deref()
            .unwrap_or_default()
            .lines()
            .collect();
        let new: Vec<&str> = diff.new_text.lines().collect();
        let same = |(old, new): &(&&str, &&str)| old == new;
        let before = old.iter().zip(&new).take_while(same).count();
        let after = old[before..]
            .iter()
            .rev()
            .zip(new[before..].iter().rev())
            .take_while(same)
            .count();
        let (old_end, new_end) = (old.len() - after, new.len() - after);

        let mut change = Vec::new();
        if before == old.len() && before == new.len() {
            return Ok(change);
        }

        // One line of context on each side of what differs.
        let parts = [
            ("  ", &old[before.saturating_sub(1)..before]),
            ("- ", &old[before..old_end]),
            ("+ ", &new[before..new_end]),
            ("  ", &old[old_end..(old_end + 1).min(old.len())]),
        ];
        for (sign, lines) in parts {
            for line in lines {
                let shown = self.lines(sign, line)?;
                // An empty line of a file is still a changed line.
                if shown.is_empty() {
                    change.extend(self.lines(sign, " ")?);
                } else {
                    change.extend(shown);
                }
            }
        }

        Ok(change)
    }
}

fn files(
    paths: Vec<PathBuf>,
    changes: &[(PathBuf, Vec<String>)],
    project: Option<&Path>,
) -> Vec<PermissionFile> {
    let project = project.map(|folder| resolve(folder).0);
    let mut files: Vec<PermissionFile> = paths
        .into_iter()
        .map(|path| {
            let mut change = Vec::new();
            for (_, part) in changes.iter().filter(|(changed, _)| *changed == path) {
                if part.is_empty() {
                    continue;
                }
                if !change.is_empty() {
                    change.push("…".to_owned());
                }
                change.extend(part.iter().cloned());
            }
            let (real, is_broken_link) = resolve(&path);
            let (place, shown) = place(&real, is_broken_link, project.as_deref());

            PermissionFile {
                path: shortened(&plain(&shown)),
                place,
                change,
            }
        })
        .collect();
    // Stable, so the ones to look at twice are never folded away.
    files.sort_by_key(|file| file.place);
    files
}

/// Follows links and `..` as the system would, also for a file that does not exist yet.
fn resolve(path: &Path) -> (PathBuf, bool) {
    let mut real = PathBuf::new();
    let mut is_broken_link = false;
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                real.pop();
            }
            Component::Normal(name) => {
                real.push(name);
                match real.canonicalize() {
                    Ok(found) => real = found,
                    Err(_) => is_broken_link |= real.is_symlink(),
                }
            }
            root => real.push(root),
        }
    }
    (real, is_broken_link)
}

fn place(real: &Path, is_broken_link: bool, project: Option<&Path>) -> (FilePlace, String) {
    let full = real.to_string_lossy();
    let full = full.strip_prefix(r"\\?\").unwrap_or(&full).to_owned();
    // A link to nowhere can lead anywhere once it is written through.
    let inside = project
        .filter(|_| !is_broken_link)
        .and_then(|project| real.strip_prefix(project).ok());

    match inside {
        Some(inside) => {
            // Some file systems take `Project.json` for the same file.
            let is_project_file = inside
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(PROJECT_FILE));
            let place = if is_project_file {
                FilePlace::ProjectFile
            } else {
                FilePlace::Inside
            };
            (place, inside.to_string_lossy().into_owned())
        }
        None => (FilePlace::Outside, full),
    }
}

fn plain(text: &str) -> String {
    text.replace('\t', "    ")
        .chars()
        .map(|character| {
            let is_hidden = character.is_control()
                || matches!(
                    character,
                    '\u{061C}'
                        | '\u{200B}'..='\u{200F}'
                        | '\u{2028}'..='\u{202E}'
                        | '\u{2060}'..='\u{2069}'
                        | '\u{FEFF}'
                );
            if is_hidden { '\u{FFFD}' } else { character }
        })
        .collect()
}

/// Cuts the middle, so both the start of the path and the file name stay.
fn shortened(path: &str) -> String {
    let length = path.chars().count();
    if length <= MAX_PATH_CHARS {
        return path.to_owned();
    }
    let half = MAX_PATH_CHARS / 2;
    let start: String = path.chars().take(half).collect();
    let end: String = path.chars().skip(length - half).collect();
    format!("{start}…{end}")
}
