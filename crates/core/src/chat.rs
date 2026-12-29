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
const KEY_PREFIX: &str = "sk-";
const MIN_KEY_CHARS: usize = 20;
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
    let mut kept: Vec<ChatMessage> = messages[older..].iter().map(without_secrets).collect();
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

/// A project folder may be shared: keys and the paths of this computer stay out of it.
fn without_secrets(message: &ChatMessage) -> ChatMessage {
    let mut message = message.clone();
    message.question = hidden(&message.question);
    message.reply = hidden(&message.reply);
    if let Some(plan) = &mut message.plan {
        for step in &mut plan.steps {
            *step = hidden(step);
        }
    }

    message
}

fn hidden(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|piece| {
            let word = piece.trim_end().trim_matches(AROUND_A_WORD);
            let is_key = word.find(KEY_PREFIX).is_some_and(|at| {
                let rest = &word[at + KEY_PREFIX.len()..];
                rest.chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                    .count()
                    >= MIN_KEY_CHARS
            });
            if is_key {
                return piece.replacen(word, "[key]", 1);
            }
            let path = Path::new(word.strip_prefix("file://").unwrap_or(word));
            match path.file_name() {
                Some(name) if path.is_absolute() && path.components().count() > 2 => {
                    piece.replacen(word, &name.to_string_lossy(), 1)
                }
                _ => piece.to_owned(),
            }
        })
        .collect()
}
