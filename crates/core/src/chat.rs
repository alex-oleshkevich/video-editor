use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::project::VideoId;
use crate::storage::folder_inside;

const CHAT_VERSION: u32 = 1;
const CHAT_FOLDER: &str = "chat";
const CHAT_FILE: &str = "chat.json";
const PENDING_FILE: &str = "chat.json.pending";
const MAX_CHAT_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHAT_MESSAGES: usize = 200;
const KEY_PREFIXES: [&str; 5] = ["sk-", "AIza", "ghp_", "github_pat_", "r8_"];
const MIN_KEY_CHARS: usize = 20;
const MIN_UNMARKED_KEY_CHARS: usize = 32;
const HOME_FOLDERS: [&str; 4] = ["/home/", "/Users/", r"\Users\", r"\\Users\\"];
/// What a path or a key may stand between in a sentence.
const AROUND_A_WORD: [char; 13] = [
    '"', '\'', '`', '(', ')', '[', ']', '<', '>', ',', '.', ';', ':',
];

/// One request of the person and what came of it. No tool steps, prices or transcripts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub video_id: VideoId,
    pub question: String,
    pub reply: String,
    pub turn: ChatTurn,
    pub plan: Option<ChatPlan>,
}

impl ChatMessage {
    /// Keys and the paths of this computer stay out of a shared project and of a model.
    pub fn without_secrets(&self) -> Self {
        let mut message = self.clone();
        message.question = hidden(&message.question);
        message.reply = hidden(&message.reply);
        if let Some(plan) = &mut message.plan {
            for step in &mut plan.steps {
                *step = hidden(step);
            }
        }

        message
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatTurn {
    /// Also a turn that was still running when it was saved.
    Stopped,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatPlan {
    pub steps: Vec<String>,
    pub state: ChatPlanState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatPlanState {
    Waiting,
    Agreed,
    Declined,
}

#[derive(Serialize, Deserialize)]
struct ChatFile<T> {
    version: u32,
    messages: T,
}

/// The chat saved with the project; empty when there is none or it cannot be trusted.
pub fn read_chat(project: &Path) -> Vec<ChatMessage> {
    let folder = project.join(CHAT_FOLDER);
    let path = folder.join(CHAT_FILE);
    let is_plain = fs::symlink_metadata(&folder).is_ok_and(|entry| entry.is_dir())
        && fs::symlink_metadata(&path).is_ok_and(|entry| entry.is_file());
    if !is_plain {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    let read = File::open(&path)
        .and_then(|file| file.take(MAX_CHAT_BYTES as u64 + 1).read_to_end(&mut bytes));
    if read.is_err() || bytes.len() > MAX_CHAT_BYTES {
        return Vec::new();
    }
    match serde_json::from_slice::<ChatFile<Vec<ChatMessage>>>(&bytes) {
        Ok(mut chat) if chat.version == CHAT_VERSION => {
            let older = chat.messages.len().saturating_sub(MAX_CHAT_MESSAGES);
            chat.messages.split_off(older)
        }
        _ => Vec::new(),
    }
}

/// Replaces the saved chat with the newest messages that fit its limits.
pub fn write_chat(project: &Path, messages: &[ChatMessage]) -> io::Result<()> {
    let older = messages.len().saturating_sub(MAX_CHAT_MESSAGES);
    let mut kept: Vec<ChatMessage> = messages[older..]
        .iter()
        .map(ChatMessage::without_secrets)
        .collect();
    let json = loop {
        let json = serde_json::to_vec(&ChatFile {
            version: CHAT_VERSION,
            messages: &kept,
        })?;
        if json.len() <= MAX_CHAT_BYTES || kept.is_empty() {
            break json;
        }
        kept.remove(0);
    };

    let folder = folder_inside(project, CHAT_FOLDER)?;
    let pending = folder.join(PENDING_FILE);
    // A foreign project can hold a link under this name: writing through it would change another file.
    let _ = fs::remove_file(&pending);
    let mut file = File::create_new(&pending)?;
    file.write_all(&json)?;
    file.sync_all()?;

    fs::rename(&pending, folder.join(CHAT_FILE))
}

pub(crate) fn hidden(text: &str) -> String {
    without_keys(&without_paths(&without_home(text)))
}

fn without_home(text: &str) -> String {
    let mut text = text.to_owned();
    for folder in HOME_FOLDERS {
        let mut from = 0;
        while let Some(found) = text[from..].find(folder) {
            let at = from + found;
            let start = drive_start(&text[..at]).unwrap_or(at);
            let after = at + folder.len();
            let is_windows = folder.starts_with('\\') || start < at;
            let end = after + home_name(&text[after..], is_windows).len();
            // After a letter or a digit it is a part of a link, not a folder of a computer.
            if end == after || text[..start].ends_with(char::is_alphanumeric) {
                from = after;
            } else {
                text.replace_range(start..end, "~");
                from = start + 1;
            }
        }
    }

    text
}

fn drive_start(before: &str) -> Option<usize> {
    let rest = before
        .strip_suffix(':')?
        .strip_suffix(|c: char| c.is_ascii_alphabetic())?;

    (!rest.ends_with(char::is_alphanumeric)).then_some(rest.len())
}

fn home_name(after: &str, is_windows: bool) -> &str {
    // A Windows user name may hold spaces: only the next separator shows where it ends.
    if is_windows
        && let Some(end) = after.find(['/', '\\'])
        && !after[..end].contains(['\n', '"', '<', '>', ':', '|', '*', '?', ','])
    {
        return &after[..end];
    }
    let end = after
        .find(|c: char| {
            c.is_whitespace() || matches!(c, '/' | '\\') || c != '.' && AROUND_A_WORD.contains(&c)
        })
        .unwrap_or(after.len());

    after[..end].trim_end_matches('.')
}

fn without_paths(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|piece| {
            let word = piece.trim_end().trim_matches(AROUND_A_WORD);
            let path = Path::new(word.strip_prefix("file://").unwrap_or(word));
            let is_local =
                path.starts_with("~") || path.is_absolute() && path.components().count() > 2;
            match path.file_name() {
                Some(name) if is_local => piece.replacen(word, &name.to_string_lossy(), 1),
                _ => piece.to_owned(),
            }
        })
        .collect()
}

fn without_keys(text: &str) -> String {
    let ends_a_key = |c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_');
    text.split_inclusive(ends_a_key)
        .map(|piece| {
            let run = piece.trim_end_matches(ends_a_key);
            if is_key(run) {
                piece.replacen(run, "[key]", 1)
            } else {
                piece.to_owned()
            }
        })
        .collect()
}

fn is_key(run: &str) -> bool {
    let is_marked = KEY_PREFIXES.iter().any(|prefix| {
        run.find(prefix)
            .is_some_and(|at| run.len() - at - prefix.len() >= MIN_KEY_CHARS)
    });

    is_marked
        || run.len() >= MIN_UNMARKED_KEY_CHARS
            && run.contains(|c: char| c.is_ascii_alphabetic())
            && run.contains(|c: char| c.is_ascii_digit())
}
