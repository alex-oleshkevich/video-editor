#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use editor_core::{ChatMessage, ChatPlan, ChatPlanState, ChatTurn, VideoId, read_chat, write_chat};

fn temporary_folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("chat-{name}-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn message(question: &str) -> ChatMessage {
    ChatMessage {
        video_id: VideoId::new(),
        question: question.to_owned(),
        reply: "Done".to_owned(),
        turn: ChatTurn::Done,
        plan: Some(ChatPlan {
            steps: vec!["Cut the pauses".to_owned()],
            state: ChatPlanState::Waiting,
        }),
    }
}

// The chat comes back as it was saved, without keys and paths of this computer.
// GIVEN a request that names a key and a file by its full path
// WHEN the chat is written and read again
// THEN the key is hidden, the file keeps only its name and the rest is unchanged
#[cfg(unix)]
#[test]
fn a_saved_chat_comes_back_without_keys_and_paths() {
    let folder = temporary_folder("secrets");
    let said = message("Use sk-or-v1-0123456789abcdef0123 on (/home/anna/Videos/a.mp4), at 9:16");

    write_chat(&folder, std::slice::from_ref(&said)).unwrap();

    let expected = ChatMessage {
        question: "Use [key] on (a.mp4), at 9:16".to_owned(),
        ..said
    };
    assert_eq!(read_chat(&folder), [expected]);
    fs::remove_dir_all(folder).unwrap();
}

// A broken chat file is ignored and replaced by the next save.
// GIVEN a chat file that is not JSON
// WHEN the chat is read
// THEN it is empty
// AND a later save reads back
#[test]
fn a_broken_chat_file_is_ignored() {
    let folder = temporary_folder("broken");
    fs::create_dir(folder.join("chat")).unwrap();
    fs::write(folder.join("chat/chat.json"), b"{\"version\": 1, \"mess").unwrap();

    assert!(read_chat(&folder).is_empty());

    let said = message("Cut the pauses");
    write_chat(&folder, std::slice::from_ref(&said)).unwrap();
    assert_eq!(read_chat(&folder), [said]);
    fs::remove_dir_all(folder).unwrap();
}

// Only the newest messages that fit the limits are kept.
// GIVEN 201 messages, then three messages of one megabyte
// WHEN each list is written and read again
// THEN the first keeps the newest 200
// AND the second keeps only what fits in two megabytes, the newest last
#[test]
fn an_oversized_chat_keeps_the_newest_messages() {
    let folder = temporary_folder("oversized");
    let many: Vec<ChatMessage> = (0..201).map(|at| message(&at.to_string())).collect();

    write_chat(&folder, &many).unwrap();
    assert_eq!(read_chat(&folder), many[1..]);

    let large: Vec<ChatMessage> = ["a", "b", "c"]
        .map(|letter| message(&letter.repeat(1024 * 1024)))
        .into();
    write_chat(&folder, &large).unwrap();
    assert_eq!(read_chat(&folder), large[2..]);
    fs::remove_dir_all(folder).unwrap();
}
