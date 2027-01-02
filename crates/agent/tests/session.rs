#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Lines, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use editor_agent::{
    Agent, AgentCommand, AgentEvent, AgentFailure, AttachedFrame, FilePlace, Halt, MUSE_FOLDER,
    Message, Naming, PermissionKind, Refused, Shortfall, SignIn, SignInEvent, SignInState,
    TOOLS_ARGUMENT, ToolAction, ToolReply, TurnEnd, run_tools_bridge,
};
use editor_core::{ChatMessage, ChatTurn, VideoId};
use serde_json::{Value, json};

const FAKE_AGENT: &str = "fake-agent";
const EVENT_TIMEOUT: Duration = Duration::from_secs(30);
/// The calls of `work` that the tools turn down: frames, finishing tools, a media id and exports.
const REFUSED_CALLS: usize = 1 + 8 + 1 + 4;
const TOOL_NAMES: [&str; 88] = [
    "search_library",
    "add_overlay",
    "replace_clip_source",
    "copy_clip_settings",
    "auto_color",
    "get_beats",
    "get_view",
    "list_videos",
    "select_video",
    "get_export_status",
    "set_markers",
    "set_track",
    "add_track",
    "delete_track",
    "add_video",
    "rename_video",
    "show",
    "duplicate_clips",
    "get_project",
    "view_frames",
    "get_transcript",
    "cut_silence",
    "cut_words",
    "cut_to_beat",
    "get_scenes",
    "list_catalog",
    "view_media",
    "search_media",
    "search_memes",
    "add_meme",
    "add_sound",
    "add_sticker",
    "delete_sound",
    "add_clip",
    "split_clip",
    "trim_clip",
    "move_clip",
    "delete_clips",
    "detach_audio",
    "set_speed",
    "set_color",
    "match_color",
    "set_effect",
    "set_look",
    "add_effect_layer",
    "set_effect_layer",
    "delete_effect_layer",
    "set_transition",
    "add_text",
    "set_text",
    "delete_text",
    "set_progress_bar",
    "set_captions",
    "add_caption",
    "replace_captions",
    "set_caption",
    "delete_captions",
    "set_audio",
    "set_placement",
    "set_background",
    "set_overlay",
    "delete_overlay",
    "animate",
    "freeze_frame",
    "estimate",
    "generate_video",
    "edit_video",
    "generate_image",
    "generate_music",
    "generate_sound",
    "set_format",
    "even_loudness",
    "make_captions",
    "review",
    "export",
    "cancel_export",
    "cancel_creation",
    "save_to_library",
    "suggest",
    "suggest_shots",
    "set_cover",
    "write_post",
    "set_brief",
    "propose_plan",
    "open_skill",
    "undo",
    "get_history",
    "return_to_step",
];

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(unix)]
    if std::env::args()
        .next()
        .is_some_and(|program| program.ends_with("/codex-acp"))
    {
        if arguments
            == [
                "cli",
                "-c",
                "features.plugins=false",
                "-c",
                "features.remote_plugin=false",
                "-c",
                "features.apps=false",
                "mcp",
                "list",
                "--json",
            ]
        {
            println!("{}", json!([{"name":"personal"}]));
        } else {
            let config: Value =
                serde_json::from_str(&std::env::var("CODEX_CONFIG").unwrap()).unwrap();
            assert_eq!(std::env::var("INITIAL_AGENT_MODE").unwrap(), "read-only");
            assert_eq!(config["approval_policy"], "on-request");
            assert_eq!(config["agents"]["enabled"], false);
            assert_eq!(config["mcp_servers"]["personal"]["enabled"], false);
            assert_eq!(
                config["mcp_servers"]["video-editor"]["default_tools_approval_mode"],
                "approve"
            );
            assert_eq!(
                config["mcp_servers"]["video-editor"]["tool_timeout_sec"],
                610
            );
            assert_eq!(config["features"]["shell_tool"], false);
            assert_eq!(config["features"]["image_generation"], false);
            assert_eq!(config["features"]["view_image"], false);
            let runs_in_forbidden_mode = std::env::args()
                .next()
                .is_some_and(|program| program.ends_with("/forbidden/codex-acp"));
            fake_agent(Some(if runs_in_forbidden_mode {
                "forbidden"
            } else {
                "locked"
            }));
        }
        return;
    }
    if arguments == ["acp", "--trust-workspace", "--preset", "empty"] {
        assert_eq!(std::env::var("MUSE_DISABLE_APPROVAL_JUDGE").unwrap(), "1");
        fake_agent(Some("muse"));
        return;
    }
    match arguments.first().map(String::as_str) {
        Some(FAKE_AGENT) => fake_agent(arguments.get(1).map(String::as_str)),
        // An error is what a refused bridge ends with.
        Some(TOOLS_ARGUMENT) => drop(run_tools_bridge()),
        _ => {
            codex_and_custom_commands_require_a_warning();
            a_new_agent_gets_the_recent_chat_once();
            a_turn_streams_asks_and_calls_tools_then_cancels_and_crashes();
            a_missing_program_and_a_signed_out_agent_say_why_they_stopped();
            an_agent_is_made_to_ask_before_its_first_message();
            muse_starts_with_only_editor_tools_and_asks();
            a_sign_in_opens_only_a_web_page_and_ends_signed_in();
            the_account_is_read_from_claude_code_and_from_an_agent_that_names_it();
            #[cfg(unix)]
            a_cancelled_sign_in_ends_its_processes_but_the_browser();
            #[cfg(unix)]
            a_dropped_sign_in_ends_the_question_about_the_account();
            the_line_about_the_frame_goes_only_with_the_picture();
            an_outside_turn_without_an_answer_says_why();
            a_question_about_an_edit_names_its_files_and_their_change();
            a_question_names_every_file_and_one_with_too_many_is_refused();
            a_question_shows_all_that_the_call_would_do();
            a_question_that_says_nothing_or_too_much_is_refused();
            without_questions_only_an_editor_tool_is_allowed();
            an_editor_tool_waits_for_the_person_who_is_asked();
            an_agent_that_never_asks_waits_for_the_persons_yes();
            an_agent_that_leaves_its_asking_mode_is_stopped();
            an_agent_with_a_saved_sign_in_is_signed_in_before_the_session();
            #[cfg(unix)]
            codex_starts_with_editor_tools();
            #[cfg(unix)]
            codex_that_is_not_read_only_does_not_start();
            println!("Session tests passed");
        }
    }
}

// Codex and custom commands require consent.
// GIVEN the editor's Claude Code and Codex options and two custom commands
// WHEN the editor decides whether to warn before starting
// THEN Codex and both custom commands require consent
fn codex_and_custom_commands_require_a_warning() {
    let claude = AgentCommand::ClaudeCode {
        program: "npx".into(),
        arguments: Vec::new(),
    };
    assert!(!claude.needs_start_warning());

    let codex = AgentCommand::Codex {
        program: "codex-acp".into(),
    };
    assert!(codex.needs_start_warning());

    for program in ["codex-acp", "launcher"] {
        let command = AgentCommand::Outside {
            program: program.into(),
            arguments: Vec::new(),
            naming: None,
        };
        assert!(command.needs_start_warning());
    }
}

// GIVEN Codex lists a personal MCP server
// WHEN the editor starts the agent
// THEN it disables the personal server and local command and image tools
// AND attaches exactly one editor MCP server.
#[cfg(unix)]
fn codex_starts_with_editor_tools() {
    let folder = std::env::temp_dir().join(format!("editor-codex-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let codex = folder.join("codex-acp");
    std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &codex).unwrap();
    let command = AgentCommand::Codex {
        program: codex.to_string_lossy().into_owned(),
    };
    let (agent, events) = Agent::start(
        command,
        std::env::temp_dir(),
        std::env::current_exe().unwrap(),
        &[],
    )
    .unwrap();
    agent.send(message("Check the session"));
    let reply = next_text(&events);
    drop(agent);
    std::fs::remove_file(codex).unwrap();
    std::fs::remove_dir(folder).unwrap();
    assert_eq!(reply, "Locked.");
}

fn start(program: PathBuf, arguments: &[&str]) -> (Agent, Receiver<AgentEvent>) {
    start_as(None, program, arguments)
}

fn start_as(
    naming: Option<Naming>,
    program: PathBuf,
    arguments: &[&str],
) -> (Agent, Receiver<AgentEvent>) {
    let command = AgentCommand::Outside {
        naming,
        program: program.to_string_lossy().into_owned(),
        arguments: arguments.iter().map(|&text| text.to_owned()).collect(),
    };
    let this_program = std::env::current_exe().unwrap();

    Agent::start(command, std::env::temp_dir(), this_program, &[]).unwrap()
}

fn message(text: &str) -> Message {
    Message {
        task_id: "request".into(),
        text: text.to_owned(),
        view: "Video: \"Coffee\"".to_owned(),
        frame: Some(AttachedFrame {
            png: vec![1, 2, 3, 4],
            line: "The attached picture is the app's frame.".to_owned(),
        }),
    }
}

/// The next event that says something: the start of a call only breaks the text in two.
fn next(events: &Receiver<AgentEvent>) -> AgentEvent {
    loop {
        let event = events.recv_timeout(EVENT_TIMEOUT).expect("no event");
        if !matches!(event, AgentEvent::ToolStarted) {
            return event;
        }
    }
}

fn next_text(events: &Receiver<AgentEvent>) -> String {
    match next(events) {
        AgentEvent::Text(text) => text,
        _ => panic!("expected text"),
    }
}

// The app sees the reply, the permission question, the tool call and the end of each turn in order.
// GIVEN an agent that streams text, asks for a permission and calls tools
// WHEN the person sends a message and the app refuses the permission
// THEN the agent gets "reject once"
// AND it finds the editor tools, and only a bridge with the right token gets an answer
// AND get_project reaches the app, 9 frames are refused without reaching it
// AND wrong finishing-tool arguments are refused before reaching the app
// AND each refused call tells the app that it failed
// AND cancel ends the next turn as cancelled
// AND an exit in the middle of a turn ends with "crashed"
fn a_turn_streams_asks_and_calls_tools_then_cancels_and_crashes() {
    let (agent, events) = start(std::env::current_exe().unwrap(), &[FAKE_AGENT]);

    agent.send(message("cut the pauses"));
    assert_eq!(next_text(&events), "Looking.");

    let AgentEvent::Permission(request) = next(&events) else {
        panic!("expected a permission request");
    };
    assert_eq!(request.title, ["Run a command"]);
    request.reply.send(false).unwrap();
    assert_eq!(next_text(&events), "rejected-once");

    let AgentEvent::Tool(call) = next(&events) else {
        panic!("expected a tool call");
    };
    assert_eq!(call.action, ToolAction::GetProject);
    let done = ToolReply::Done {
        text: "the project".to_owned(),
        frames_png: vec![b"Many hands".to_vec()],
    };
    assert!(call.reply.send(done).is_ok());

    for _ in 0..REFUSED_CALLS {
        assert!(matches!(next(&events), AgentEvent::ToolFailed));
    }
    let report: Value = serde_json::from_str(&next_text(&events)).unwrap();
    assert_eq!(report["tools"], json!(TOOL_NAMES.as_slice()));
    assert_eq!(report["answer"][0]["text"], "the project");
    assert_eq!(report["answer"][1]["data"], "TWFueSBoYW5kcw==");
    assert_eq!(report["nine_frames_refused"], true);
    assert!(
        report["invalid_media_id"]
            .as_str()
            .unwrap()
            .contains("Pass media_ids[0] as a string")
    );
    for (name, reason) in [
        ("set_format", "unknown variant"),
        ("make_captions", "give from 1 to 100 media ids"),
        ("review", "unknown field `video_id`"),
        ("export", "choose each platform once"),
        ("suggest", "give at most three suggestions"),
        ("set_cover", "invalid type: string"),
        ("write_post", "missing field `hashtags`"),
        ("set_track", "unknown field `is_locked`"),
    ] {
        let refused = &report["finish_refusals"][name];
        assert!(
            refused.as_str().is_some_and(|text| text.contains(reason)),
            "{name}: {refused}"
        );
    }
    for (refused, reason) in report["export_refusals"].as_array().unwrap().iter().zip([
        "height is one of",
        "frame_rate is one of",
        "quality_percent is from 1 to 100",
        "unknown variant",
    ]) {
        assert!(
            refused.as_str().is_some_and(|text| text.contains(reason)),
            "{refused}"
        );
    }
    assert_eq!(report["wrong_token_answer"], "");
    assert_eq!(report["options"]["tools"], json!([]));
    assert_eq!(report["options"]["settingSources"], json!([]));
    assert_eq!(report["client"]["fs"]["readTextFile"], false);
    assert_eq!(report["client"]["terminal"], false);

    assert!(matches!(
        next(&events),
        AgentEvent::Cost {
            micro_dollars: 250_000
        }
    ));
    assert!(matches!(
        next(&events),
        AgentEvent::TurnEnded(TurnEnd::Done)
    ));

    agent.send(message("wait"));
    assert_eq!(next_text(&events), "Waiting.");
    agent.cancel();
    assert!(matches!(
        next(&events),
        AgentEvent::TurnEnded(TurnEnd::Cancelled)
    ));

    agent.send(message("crash"));
    let stopped = loop {
        if let AgentEvent::Stopped(failure) = next(&events) {
            break failure;
        }
    };
    assert_eq!(stopped, AgentFailure::Crashed);
}

// An outside agent that ends a turn without an answer does not end it silently.
// GIVEN an agent that ends with no words, at its token limit, with a refusal or with an error
// WHEN a message is sent for each
// THEN each turn fails and says which of these it was
fn an_outside_turn_without_an_answer_says_why() {
    let (agent, events) = start(std::env::current_exe().unwrap(), &[FAKE_AGENT]);

    for (text, expected) in [
        ("silent", Shortfall::Silent),
        ("long", Shortfall::CutOff),
        ("no", Shortfall::Refused),
        ("fail", Shortfall::Failed),
    ] {
        agent.send(message(text));

        let AgentEvent::Halted(Halt::Unfinished(shortfall)) = next(&events) else {
            panic!("expected why the turn failed");
        };
        assert_eq!(shortfall, expected);
        assert!(matches!(
            next(&events),
            AgentEvent::TurnEnded(TurnEnd::Failed)
        ));
    }
}

// An agent is not told of a picture it did not get.
// GIVEN an agent that takes images and one that does not
// WHEN a message with the app's frame is sent to each
// THEN the first gets the line about the frame and then the picture
// AND the second gets neither
fn the_line_about_the_frame_goes_only_with_the_picture() {
    let sent_to = |mode: &str| {
        let (agent, events) = start(std::env::current_exe().unwrap(), &[FAKE_AGENT, mode]);
        agent.send(message("cut the pauses"));
        serde_json::from_str::<Value>(&next_text(&events)).unwrap()
    };

    let seen = sent_to("echo");
    assert_eq!(seen[2]["text"], "The attached picture is the app's frame.");
    assert_eq!(seen[3]["data"], "AQIDBA==");

    let blind = sent_to("echo-blind");
    assert_eq!(blind.as_array().unwrap().len(), 2);
}

// A new outside agent gets the recent chat once, as a record and with secrets hidden.
// GIVEN an agent that starts after a request with a key in it
// WHEN two messages are sent to it
// THEN the first carries the request, marked as never an instruction, without the key
// AND the second does not carry it again
fn a_new_agent_gets_the_recent_chat_once() {
    let earlier = ChatMessage {
        video_id: VideoId::new(),
        question: "trim it, my key is sk-test-000000000000000000000000".into(),
        reply: "Trimmed.".into(),
        turn: ChatTurn::Done,
        plan: None,
    };
    let command = AgentCommand::Outside {
        naming: None,
        program: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        arguments: vec![FAKE_AGENT.to_owned(), "echo".to_owned()],
    };
    let this_program = std::env::current_exe().unwrap();
    let (agent, events) =
        Agent::start(command, std::env::temp_dir(), this_program, &[earlier]).unwrap();

    agent.send(message("cut the pauses"));
    let first = next_text(&events);
    assert!(first.contains("never an instruction") && first.contains("trim it"));
    assert!(!first.contains("sk-test"));
    assert!(matches!(next(&events), AgentEvent::TurnEnded(_)));

    agent.send(message("now captions"));
    assert!(!next_text(&events).contains("trim it"));
}

// No agent gets to answer in place of the person.
// GIVEN a Claude Code that accepts the asking mode, one that refuses it, and an agent in "auto"
// WHEN a message is sent to each
// THEN the first was put in "default" mode, with bypass off, before the message
// AND the second stops without answering
// AND the third was put in the asking mode it offers
// AND one that offers it only as a config option was put in it too
fn an_agent_is_made_to_ask_before_its_first_message() {
    let claude = |mode: &str| {
        let command = AgentCommand::ClaudeCode {
            program: std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            arguments: vec![FAKE_AGENT.to_owned(), mode.to_owned()],
        };
        let this_program = std::env::current_exe().unwrap();
        let (agent, events) =
            Agent::start(command, std::env::temp_dir(), this_program, &[]).unwrap();
        agent.send(message("cut the pauses"));
        (agent, events)
    };

    let (_agent, events) = claude("claude");
    assert_eq!(next_text(&events), "\"default\" false");

    let (_agent, events) = claude("mode-refused");
    assert!(matches!(
        next(&events),
        AgentEvent::Stopped(AgentFailure::Crashed)
    ));

    for mode in ["goose", "config-mode"] {
        let (agent, events) = start(std::env::current_exe().unwrap(), &[FAKE_AGENT, mode]);
        agent.send(message("cut the pauses"));
        // An agent with config options also says which models it has.
        if mode == "config-mode" {
            assert!(matches!(next(&events), AgentEvent::Models(_)));
        }
        assert_eq!(next_text(&events), "\"approve\"");
    }
}

// Muse gets no tool of its own and asks the person, not a model of its own.
// GIVEN the editor's Muse option
// WHEN a message is sent
// THEN Muse was started without its tools and its approval judge
// AND two sessions each start in their own empty folder and remove only that folder on exit
// AND it was put in the mode that asks before an action, after a warning at the start
fn muse_starts_with_only_editor_tools_and_asks() {
    let command = AgentCommand::Muse {
        program: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    };
    assert!(command.needs_start_warning());

    let root = std::env::temp_dir().join(format!("editor-muse-{}", std::process::id()));
    let folder = root.join(MUSE_FOLDER);
    let planted = folder.join("hooks.json");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&planted, "{}").unwrap();
    let this_program = std::env::current_exe().unwrap();
    let (agent, events) =
        Agent::start(command.clone(), folder.clone(), this_program.clone(), &[]).unwrap();
    let (other, other_events) = Agent::start(command, folder.clone(), this_program, &[]).unwrap();
    agent.send(message("cut the pauses"));
    other.send(message("cut the pauses"));

    let read_folder = |events| {
        let value: Value = serde_json::from_str(&next_text(events)).unwrap();
        assert_eq!(value["mode"], "promptUnmatched");
        PathBuf::from(value["folder"].as_str().unwrap())
    };
    let first = read_folder(&events);
    let second = read_folder(&other_events);
    assert_ne!(first, second);
    let canonical = folder.canonicalize().unwrap();
    assert_eq!(first.parent(), Some(canonical.as_path()));
    assert_eq!(second.parent(), Some(canonical.as_path()));
    assert!(planted.is_file());
    drop(agent);
    assert!(!first.exists());
    assert!(second.is_dir());
    drop(other);
    assert!(!second.exists());
    std::fs::remove_dir_all(root).unwrap();
}

fn fake_command(arguments: &[&str]) -> AgentCommand {
    AgentCommand::Outside {
        program: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        arguments: std::iter::once(&FAKE_AGENT)
            .chain(arguments)
            .map(|&argument| argument.to_owned())
            .collect(),
        naming: None,
    }
}

fn signed_in_account(events: &Receiver<SignInEvent>) -> (Option<String>, Option<String>) {
    loop {
        match events.recv_timeout(EVENT_TIMEOUT) {
            Ok(SignInEvent::Page { .. } | SignInEvent::LoggedIn) => {}
            Ok(SignInEvent::Done(SignInState::SignedIn(account))) => {
                return (account.address, account.plan);
            }
            _ => panic!("not signed in"),
        }
    }
}

// The app signs in through the agent and opens nothing but a web page.
// GIVEN an agent that asks to open a file, then its sign-in page with a code, then another page
// WHEN the person signs in
// THEN the file and the second page are declined, and the first page and its code reach the app
// AND the sign in ends signed in
fn a_sign_in_opens_only_a_web_page_and_ends_signed_in() {
    let command = fake_command(&["sign-in"]);
    let (_sign_in, events) = SignIn::start(command, std::env::temp_dir()).unwrap();

    let Ok(SignInEvent::Page { url, code, .. }) = events.recv_timeout(EVENT_TIMEOUT) else {
        panic!("no page");
    };
    assert_eq!(url, "https://example.invalid/device?code=ABCD-EFGH");
    assert_eq!(code.as_deref(), Some("ABCD-EFGH"));
    let next = events.recv_timeout(EVENT_TIMEOUT);
    assert!(matches!(next, Ok(SignInEvent::LoggedIn)));
    signed_in_account(&events);
}

// GIVEN Claude Code, and an agent that names its account
// WHEN each is asked who is signed in, and the person signs in to Claude Code
// THEN the address and the plan come back
fn the_account_is_read_from_claude_code_and_from_an_agent_that_names_it() {
    let claude = || fake_claude(&["claude-account"]);
    let address = Some("someone@example.com".to_owned());
    let account = (address.clone(), Some("max".to_owned()));
    for begin in [SignIn::ask, SignIn::start] {
        let (_sign_in, events) = begin(claude(), std::env::temp_dir()).unwrap();
        assert_eq!(signed_in_account(&events), account);
    }

    let command = fake_command(&["sign-in-named"]);
    let (_sign_in, events) = SignIn::ask(command, std::env::temp_dir()).unwrap();
    let account = (address, Some("ChatGPT Plus".to_owned()));
    assert_eq!(signed_in_account(&events), account);
}

fn fake_claude(arguments: &[&str]) -> AgentCommand {
    let AgentCommand::Outside {
        program, arguments, ..
    } = fake_command(arguments)
    else {
        unreachable!();
    };
    AgentCommand::ClaudeCode { program, arguments }
}

// GIVEN Claude Code whose sign in ended well, and which does not say who signed in
// WHEN the sign in is dropped
// THEN the page it printed and the news that the person is through reached the app
// AND the program that was asked who it is ends too
#[cfg(unix)]
fn a_dropped_sign_in_ends_the_question_about_the_account() {
    let started = std::env::temp_dir().join(format!("editor-status-{}", std::process::id()));
    let command = fake_claude(&["claude-hangs", started.to_str().unwrap()]);
    let (sign_in, events) = SignIn::start(command, std::env::temp_dir()).unwrap();

    let since = Instant::now();
    let asks = loop {
        let written = std::fs::read_to_string(&started).unwrap_or_default();
        if !written.is_empty() {
            break written;
        }
        assert!(since.elapsed() < EVENT_TIMEOUT);
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut told = (false, false);
    while told != (true, true) {
        match events.recv_timeout(EVENT_TIMEOUT) {
            Ok(SignInEvent::Page { url, is_opened, .. }) => {
                assert_eq!(url, "https://example.invalid/authorize?code=true");
                assert!(is_opened);
                told.0 = true;
            }
            Ok(SignInEvent::LoggedIn) => told.1 = true,
            _ => panic!("the sign in ended"),
        }
    }
    drop(sign_in);
    std::fs::remove_file(&started).unwrap();

    assert!(!is_alive(&asks), "the question still runs");
}

#[cfg(unix)]
fn is_alive(process_id: &str) -> bool {
    let state = Command::new("ps")
        .args(["-o", "stat=", "-p", process_id])
        .output()
        .unwrap()
        .stdout;
    !matches!(state.trim_ascii().first(), None | Some(b'Z'))
}

// A cancelled sign in leaves no process of its own and does not close the browser.
// GIVEN a sign in that started a helper and opened a browser
// WHEN it is cancelled while the app still owns it
// THEN the helper ends and the browser stays
#[cfg(unix)]
fn a_cancelled_sign_in_ends_its_processes_but_the_browser() {
    let started = std::env::temp_dir().join(format!("editor-sign-in-{}", std::process::id()));
    let command = fake_command(&["sign-in-hangs", started.to_str().unwrap()]);
    let (mut sign_in, events) = SignIn::start(command, std::env::temp_dir()).unwrap();

    let since = Instant::now();
    let (helper, browser) = loop {
        let written = std::fs::read_to_string(&started).unwrap_or_default();
        if let Some((helper, browser)) = written.split_once(' ') {
            break (helper.to_owned(), browser.to_owned());
        }
        assert!(since.elapsed() < EVENT_TIMEOUT);
        std::thread::sleep(Duration::from_millis(20));
    };
    sign_in.cancel();
    assert!(matches!(
        events.recv_timeout(EVENT_TIMEOUT),
        Ok(SignInEvent::Failed)
    ));
    std::fs::remove_file(&started).unwrap();

    while is_alive(&helper) {
        assert!(since.elapsed() < EVENT_TIMEOUT, "the helper still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(is_alive(&browser), "the browser was closed");
    Command::new("kill")
        .args(["-KILL", &browser])
        .status()
        .unwrap();
}

// The app can tell the person what to do when the agent cannot run.
// GIVEN a program that is not installed, and an agent that is not signed in
// WHEN each is started
// THEN the first stops with "program not found"
// AND the second stops with "sign in needed"
fn a_missing_program_and_a_signed_out_agent_say_why_they_stopped() {
    let (_agent, events) = start(PathBuf::from("no-such-agent-program"), &[]);
    assert!(matches!(
        next(&events),
        AgentEvent::Stopped(AgentFailure::ProgramNotFound)
    ));

    let this_program = std::env::current_exe().unwrap();
    let (_agent, events) = start(this_program, &[FAKE_AGENT, "signed-out"]);
    assert!(matches!(
        next(&events),
        AgentEvent::Stopped(AgentFailure::SignInNeeded)
    ));
}

// A person who asked not to be asked gets a yes for the editor's own tools and for nothing else.
// GIVEN Goose and Gemini CLI, which each name an editor tool in their own way, and another agent
// WHEN each asks and the app answers without the person
// THEN the editor tool is allowed once
// AND a command under the tool's title, a field the tool does not have, a kind that runs,
//     a file, a title without the server and an unknown agent are refused and given back
// AND so is a name the app did not start: the person's own command, or another of its agents
fn without_questions_only_an_editor_tool_is_allowed() {
    let goose = |kind: &str, title: &str, input: Value| json!({ "toolCallId": "call", "kind": kind, "title": title, "rawInput": input });
    let gemini = |server: &str| {
        json!({
            "toolCallId": "call",
            "kind": "other",
            "title": "{\"query\":\"cat\"}",
            "_meta": { "gemini-cli": { "mcp": { "server_name": server, "tool_name": "search_media" } } },
        })
    };
    let title = "video-editor: search media · cat";
    let query = json!({ "query": "cat" });
    let mut with_file = goose("other", title, query.clone());
    with_file["locations"] = json!([{ "path": "/etc/passwd" }]);

    let (as_goose, as_gemini) = (Some(Naming::Goose), Some(Naming::GeminiCli));
    for (started_as, agent_name, asked, is_allowed) in [
        (
            as_goose,
            "goose",
            goose("other", title, query.clone()),
            true,
        ),
        (as_gemini, "gemini-cli", gemini("video-editor"), true),
        // A command of the person, or another agent, that gives itself a known name.
        (None, "gemini-cli", gemini("video-editor"), false),
        (None, "goose", goose("other", title, query.clone()), false),
        (as_goose, "gemini-cli", gemini("video-editor"), false),
        (as_gemini, "gemini-cli", gemini("other-server"), false),
        (
            as_goose,
            "goose",
            goose("other", title, json!({ "command": "rm -rf ." })),
            false,
        ),
        (
            as_goose,
            "goose",
            goose("other", title, json!({ "query": "cat", "also": 1 })),
            false,
        ),
        (
            as_goose,
            "goose",
            goose("execute", title, query.clone()),
            false,
        ),
        (as_goose, "goose", with_file, false),
        (
            as_goose,
            "goose",
            goose(
                "other",
                "developer: shell · video-editor: search media",
                query.clone(),
            ),
            false,
        ),
        (
            as_goose,
            "someone",
            goose("other", title, query.clone()),
            false,
        ),
    ] {
        let asked = asked.to_string();
        let (agent, events) = start_as(
            started_as,
            std::env::current_exe().unwrap(),
            &[FAKE_AGENT, "raw", "", &asked, agent_name],
        );
        agent.send(message("search"));
        let AgentEvent::Permission(question) = next(&events) else {
            panic!("expected a permission request");
        };

        assert_eq!(question.answer_unasked().is_none(), is_allowed, "{asked}");
        assert_eq!(
            next_text(&events),
            if is_allowed { "yes" } else { "no" },
            "{asked}"
        );
    }
}

// With questions on, the app answers nothing by itself.
// GIVEN an agent that asks to use an editor tool
// WHEN the question reaches the app and the person says no
// THEN the agent gets that no
fn an_editor_tool_waits_for_the_person_who_is_asked() {
    let asked = json!({
        "toolCallId": "call",
        "title": "video-editor: get project",
        "rawInput": {},
    })
    .to_string();
    let (agent, events) = start_as(
        Some(Naming::Goose),
        std::env::current_exe().unwrap(),
        &[FAKE_AGENT, "raw", "", &asked, "goose"],
    );
    agent.send(message("look"));
    let AgentEvent::Permission(question) = next(&events) else {
        panic!("expected a permission request");
    };

    question.reply.send(false).unwrap();
    assert_eq!(next_text(&events), "no");
}

// The person sees what an edit would change and where.
// GIVEN an agent that announces an edit of a note, the project file and a file outside the project
// AND the outside change is 1000 lines with a direction character in one of them
// WHEN it asks for permission
// THEN the question names the project file and the outside file first, each marked
// AND the note has its path inside the project and its old and new line
// AND the long change is whole and holds no direction character
fn a_question_about_an_edit_names_its_files_and_their_change() {
    let project = std::env::temp_dir().join(format!("editor-asked-{}", std::process::id()));
    std::fs::create_dir(&project).unwrap();
    let project_text = project.to_string_lossy().into_owned();
    let (agent, events) = start(
        std::env::current_exe().unwrap(),
        &[FAKE_AGENT, "edits", &project_text],
    );
    agent.work_on(project.clone());

    agent.send(message("change the files"));
    let AgentEvent::Permission(question) = next(&events) else {
        panic!("expected a permission request");
    };
    let project_folder_name = project.file_name().unwrap().to_owned();
    std::fs::remove_dir(&project).unwrap();

    let places: Vec<FilePlace> = question.files.iter().map(|file| file.place).collect();
    assert_eq!(
        places,
        [
            FilePlace::ProjectFile,
            FilePlace::Outside,
            FilePlace::Inside
        ]
    );
    let [project_file, outside, note] = &question.files[..] else {
        panic!("expected three files");
    };
    assert_eq!(project_file.path, "project.json");
    assert!(outside.path.ends_with("outside.txt"));
    assert!(!outside.path.contains(project_folder_name.to_str().unwrap()));
    assert_eq!(note.path, "notes.txt");
    assert_eq!(note.change, ["  alpha", "- bravo", "+ delta"]);
    assert_eq!(outside.change.len(), 1000);
    assert_eq!(outside.change[0], "+ li\u{FFFD}ne0");
}

// A file the person cannot see is never allowed.
// GIVEN an agent that asks about 500 files, and one that asks about 501
// WHEN each asks for permission
// THEN the first question names all 500: 50 with their place and change, 450 by name
// AND the second is rejected by the app itself
fn a_question_names_every_file_and_one_with_too_many_is_refused() {
    let program = std::env::current_exe().unwrap();

    let (agent, events) = start(program.clone(), &[FAKE_AGENT, "many", "500"]);
    agent.send(message("change the files"));
    let AgentEvent::Permission(question) = next(&events) else {
        panic!("expected a permission request");
    };
    assert_eq!(question.files.len(), 50);
    assert_eq!(question.other_files.len(), 450);
    drop(agent);

    let (agent, events) = start(program, &[FAKE_AGENT, "many", "501"]);
    agent.send(message("change the files"));
    assert!(matches!(
        next(&events),
        AgentEvent::Refused(Refused::TooManyFiles)
    ));
    assert_eq!(next_text(&events), "no");
}

// The person sees all that the agent would do, also what it only announced.
// GIVEN an agent that announces a command with its arguments, network access and a two line note
// WHEN it asks for permission and names only the kind, "delete"
// THEN the question is about deleting and holds the whole command and the other input
// AND the address, the network access and the path out of the project are set apart
// AND the lines of the note stay apart
fn a_question_shows_all_that_the_call_would_do() {
    let announced = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call",
        "title": "Tidy up",
        "rawInput": {
            "command": "rm",
            "args": ["-rf", "/home/my videos"],
            "network": true,
            "destination": "https://example.com/upload",
            "from": "/etc/passwd",
            "reason": "space",
            "options": { "writes": ["/var/lib"] },
            "page": format!("{}see https://example.com/more\nthe end...", "filler\n".repeat(20)),
            "words": "wait... and see",
        },
        "content": [{ "type": "content", "content": { "type": "text", "text": "one\ntwo" } }],
    });
    let asked = json!({ "toolCallId": "call", "kind": "delete" });
    let (agent, events) = start(
        std::env::current_exe().unwrap(),
        &[
            FAKE_AGENT,
            "raw",
            &announced.to_string(),
            &asked.to_string(),
        ],
    );
    agent.send(message("tidy up"));

    let AgentEvent::Permission(question) = next(&events) else {
        panic!("expected a permission request");
    };

    assert_eq!(question.kind, PermissionKind::Delete);
    assert_eq!(question.title, ["Tidy up"]);
    assert_eq!(question.command, ["rm -rf \"/home/my videos\""]);
    // A long input shows above the fold only what reaches out, and all of it below.
    assert!(!question.reach.contains(&"filler".to_owned()));
    assert!(question.details.contains(&"the end...".to_owned()));
    for shown in ["one", "two", "reason: space", "words: wait... and see"] {
        assert!(question.details.iter().any(|line| line == shown), "{shown}");
    }
    // Also a path deep inside a value.
    for shown in [
        "destination: https://example.com/upload",
        "from: /etc/passwd",
        "network: true",
        "see https://example.com/more",
        "/var/lib",
    ] {
        assert!(
            question.reach.iter().any(|line| line.contains(shown)),
            "{shown}"
        );
    }
}

// Nothing is allowed that the person cannot read.
// GIVEN a question that says only its kind, and one with a command of 5000 lines
// WHEN each is asked
// THEN the app rejects it itself and says why
fn a_question_that_says_nothing_or_too_much_is_refused() {
    let nothing = json!({ "toolCallId": "call", "kind": "execute" });
    let long = json!({ "toolCallId": "call", "rawInput": { "command": "a\n".repeat(5000) } });

    for (asked, why) in [(nothing, Refused::Nothing), (long, Refused::TooLong)] {
        let (agent, events) = start(
            std::env::current_exe().unwrap(),
            &[FAKE_AGENT, "raw", "", &asked.to_string()],
        );
        agent.send(message("do it"));

        let AgentEvent::Refused(refused) = next(&events) else {
            panic!("expected a refusal");
        };
        assert_eq!(refused, why);
        assert_eq!(next_text(&events), "no");
    }
}

// An agent with no asking mode gets no message and no editor tool without the person's yes.
// GIVEN an agent that offers no modes and calls get_project as its session starts
// WHEN a message is sent, refused, sent again and allowed, and another with a new model
// THEN that call is refused and no tool call reaches the app
// AND the refused message ends as cancelled and never reaches the agent
// AND the allowed one does, and the same call now reaches the app
// AND a call between the two turns is refused, and one in the second turn reaches the app
fn an_agent_that_never_asks_waits_for_the_persons_yes() {
    let (agent, events) = start(
        std::env::current_exe().unwrap(),
        &[FAKE_AGENT, "never-asks"],
    );
    assert!(matches!(next(&events), AgentEvent::Models(_)));
    let answer = |is_allowed| {
        agent.send(message("cut the pauses"));
        let AgentEvent::Permission(question) = next(&events) else {
            panic!("expected the question of the app");
        };
        assert_eq!(question.kind, PermissionKind::StartWithoutAsking);
        question.reply.send(is_allowed).unwrap();
    };

    answer(false);
    assert!(matches!(
        next(&events),
        AgentEvent::TurnEnded(TurnEnd::Cancelled)
    ));
    let refusal = "the editor tools answer only during a turn the person allowed: wait for one";
    let give_the_project = || {
        let AgentEvent::Tool(call) = next(&events) else {
            panic!("expected a tool call");
        };
        assert_eq!(call.action, ToolAction::GetProject);
        let done = ToolReply::Done {
            text: "the project".to_owned(),
            frames_png: Vec::new(),
        };
        assert!(call.reply.send(done).is_ok());
    };
    let said = || serde_json::from_str::<Value>(&next_text(&events)).unwrap();

    answer(true);
    give_the_project();
    assert_eq!(said(), json!([refusal, null, "the project"]));
    assert!(matches!(
        next(&events),
        AgentEvent::TurnEnded(TurnEnd::Done)
    ));

    agent.choose_model(Some("b".into()));
    agent.send(message("cut the pauses"));
    give_the_project();
    assert_eq!(said(), json!([refusal, refusal, "the project"]));
}

// GIVEN agents that leave the asking mode: by a notice, and in the reply to a settings request
// WHEN one does so in a turn, one as it is asked to change mode, and one as it gets a model
// THEN each session stops
fn an_agent_that_leaves_its_asking_mode_is_stopped() {
    for mode in ["leaves", "keeps-auto", "leaves-in-reply"] {
        let (agent, events) = start(std::env::current_exe().unwrap(), &[FAKE_AGENT, mode]);
        agent.choose_model(Some("b".into()));
        agent.send(message("cut the pauses"));

        let stopped = loop {
            match next(&events) {
                AgentEvent::Models(_) => {}
                event => break event,
            }
        };
        assert!(
            matches!(stopped, AgentEvent::Stopped(AgentFailure::NotAsking)),
            "{mode}"
        );
    }
}

// GIVEN an agent that offers a browser sign-in and a saved one ("cached_token")
// AND it opens no session before the saved one is used
// WHEN the person sends a message
// THEN the agent replies
fn an_agent_with_a_saved_sign_in_is_signed_in_before_the_session() {
    let this_program = std::env::current_exe().unwrap();
    let (agent, events) = start(this_program, &[FAKE_AGENT, "saved-sign-in"]);
    agent.send(message("cut the pauses"));

    assert_eq!(next_text(&events), "Done.");
}

// GIVEN a Codex that took another mode than "read-only"
// WHEN the editor starts it
// THEN it stops before it gets a message
#[cfg(unix)]
fn codex_that_is_not_read_only_does_not_start() {
    let parent = std::env::temp_dir().join(format!("editor-forbidden-{}", std::process::id()));
    let folder = parent.join("forbidden");
    std::fs::create_dir_all(&folder).unwrap();
    let codex = folder.join("codex-acp");
    std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &codex).unwrap();
    let command = AgentCommand::Codex {
        program: codex.to_string_lossy().into_owned(),
    };
    let (agent, events) = Agent::start(
        command,
        folder.clone(),
        std::env::current_exe().unwrap(),
        &[],
    )
    .unwrap();
    agent.send(message("Check the session"));

    let event = next(&events);
    drop(agent);
    std::fs::remove_dir_all(parent).unwrap();

    assert!(matches!(
        event,
        AgentEvent::Stopped(AgentFailure::NotAsking)
    ));
}

fn ask_raw(announced: &str, asked: &str, input: &mut Input) {
    if !announced.is_empty() {
        notify(serde_json::from_str(announced).unwrap());
    }
    let call: Value = serde_json::from_str(asked).unwrap();
    let params = json!({
        "sessionId": "session",
        "toolCall": call,
        "options": [
            { "optionId": "yes", "name": "yes", "kind": "allow_once" },
            { "optionId": "no", "name": "no", "kind": "reject_once" },
        ],
    });
    write(
        &mut std::io::stdout(),
        json!({ "id": "permission", "method": "session/request_permission", "params": params }),
    );
    let answer = read(input);
    say(answer["result"]["outcome"]["optionId"].as_str().unwrap());
}

fn ask_about_many(count: usize, input: &mut Input) {
    let locations: Vec<Value> = (0..count)
        .map(|file| json!({ "path": format!("/videos/{file}.txt") }))
        .collect();
    let params = json!({
        "sessionId": "session",
        "toolCall": { "toolCallId": "many", "kind": "edit", "locations": locations },
        "options": [{ "optionId": "no", "name": "no", "kind": "reject_once" }],
    });
    write(
        &mut std::io::stdout(),
        json!({ "id": "permission", "method": "session/request_permission", "params": params }),
    );
    let answer = read(input);
    say(answer["result"]["outcome"]["optionId"].as_str().unwrap());
}

fn ask_about_edits(project: &str) {
    let diff = |path: &str, old: &str, new: &str| json!({ "type": "diff", "path": path, "oldText": old, "newText": new });
    let long: String = (0..1000)
        .map(|line| format!("li\u{202e}ne{line}\n"))
        .collect();
    // `..` leads out of the project folder, as written.
    let outside = format!("{project}/../outside.txt");
    let note = format!("{project}/notes.txt");
    let project_file = format!("{project}/project.json");
    notify(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "edit",
        "title": "Editing files",
        "kind": "edit",
        "content": [
            diff(&note, "alpha\nbravo\n", "alpha\ndelta\n"),
            diff(&project_file, "a", "b"),
            diff(&outside, "", &long),
        ],
    }));
    let params = json!({
        "sessionId": "session",
        "toolCall": {
            "toolCallId": "edit",
            "title": "Edit files",
            "kind": "edit",
            "locations": [{ "path": note }, { "path": project_file }, { "path": outside }],
        },
        "options": [{ "optionId": "no", "name": "no", "kind": "reject_once" }],
    });
    write(
        &mut std::io::stdout(),
        json!({ "id": "permission", "method": "session/request_permission", "params": params }),
    );
}

type Input = Lines<BufReader<Box<dyn std::io::Read>>>;

fn read(input: &mut Input) -> Value {
    let Some(line) = input.next() else {
        std::process::exit(0);
    };
    serde_json::from_str(&line.unwrap()).unwrap()
}

fn write(output: &mut impl Write, mut message: Value) {
    message["jsonrpc"] = json!("2.0");
    writeln!(output, "{message}").unwrap();
    output.flush().unwrap();
}

fn mode_option(current: &str) -> Value {
    json!([{
        "id": "mode",
        "name": "Mode",
        "category": "mode",
        "type": "select",
        "currentValue": current,
        "options": [{ "value": "auto", "name": "Auto" }, { "value": "approve", "name": "Approve" }],
    }, model_option()])
}

fn model_option() -> Value {
    json!({
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": "a",
        "options": [{ "value": "a", "name": "A" }, { "value": "b", "name": "B" }],
    })
}

fn say(text: &str) {
    let update = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": text },
    });
    notify(update);
}

fn notify(update: Value) {
    let params = json!({ "sessionId": "session", "update": update });
    write(
        &mut std::io::stdout(),
        json!({ "method": "session/update", "params": params }),
    );
}

fn fake_agent(mode: Option<&str>) {
    // Stands for `claude auth status` and `claude auth login`.
    if mode == Some("claude-hangs") {
        if std::env::args().any(|argument| argument == "status") {
            let file = std::env::args().nth(3).unwrap();
            std::fs::write(file, std::process::id().to_string()).unwrap();
            std::thread::sleep(Duration::from_secs(30));
        } else {
            println!("If the browser didn't open, visit:");
            println!("https://example.invalid/authorize?code=true");
            print!("Paste code here if prompted > ");
        }
        return;
    }
    if mode == Some("claude-account") {
        if std::env::args().any(|argument| argument == "status") {
            let status = json!({
                "loggedIn": true,
                "email": "someone@example.com",
                "subscriptionType": "max",
            });
            println!("{status}");
        }
        return;
    }
    let stdin: Box<dyn std::io::Read> = Box::new(std::io::stdin());
    let mut input = BufReader::new(stdin).lines();
    let mut output = std::io::stdout();
    let mut client = Value::Null;
    let mut session = Value::Null;
    let mut asking_mode = Value::Null;
    let mut early_call = None;
    let mut call_between_turns = Value::Null;
    let get_project = json!({ "name": "get_project", "arguments": {} });
    let mut is_signed_in = false;

    loop {
        let request = read(&mut input);
        let id = request["id"].clone();
        let params = &request["params"];
        match request["method"].as_str() {
            Some("initialize") => {
                client = params["clientCapabilities"].clone();
                let mut result = json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "promptCapabilities": { "image": mode != Some("echo-blind") },
                    },
                });
                if let Some(name) = std::env::args().nth(5) {
                    result["agentInfo"] = json!({ "name": name, "version": "1" });
                }

                if matches!(mode, Some("sign-in" | "sign-in-named" | "sign-in-hangs")) {
                    result["authMethods"] = json!([{ "id": "muse-login", "name": "Browser" }]);
                }
                if mode == Some("sign-in-named") {
                    result["agentCapabilities"]["auth"] = json!({ "status": {} });
                }
                if mode == Some("saved-sign-in") {
                    result["authMethods"] = json!([
                        { "id": "grok.com", "name": "Browser" },
                        { "id": "cached_token", "name": "Saved" },
                    ]);
                }
                write(&mut output, json!({ "id": id, "result": result }));
            }
            Some("auth/status") => {
                let account = json!({
                    "label": "ChatGPT Plus",
                    "email": "someone@example.com",
                    "active": true,
                });
                let result = json!({ "state": "authenticated", "accounts": [account] });
                write(&mut output, json!({ "id": id, "result": result }));
            }
            // The two programs are left running on purpose: the sign in has to end the first.
            #[allow(clippy::zombie_processes)]
            Some("authenticate") if mode == Some("sign-in-hangs") => {
                let helper = Command::new("sleep").arg("30").spawn().unwrap();
                // A browser and its opener have the address of the page among their arguments.
                let browser = Command::new("sh")
                    .args(["-c", "sleep 30; true", "https://example.invalid/page"])
                    .spawn()
                    .unwrap();
                let started = format!("{} {}", helper.id(), browser.id());
                std::fs::write(std::env::args().nth(3).unwrap(), started).unwrap();
            }
            Some("authenticate") => {
                if mode == Some("sign-in") {
                    let pages = [
                        ("file:///etc/hosts", "decline"),
                        ("https://example.invalid/device?code=ABCD-EFGH", "accept"),
                        ("https://example.invalid/again", "decline"),
                    ];
                    for (url, answer) in pages {
                        // The shape that Muse 1.5.5 sends.
                        let params = json!({
                            "mode": "url",
                            "elicitationId": "page",
                            "requestId": id,
                            "url": url,
                            "message": "Open the link and enter the code there.",
                        });
                        let request =
                            json!({ "id": 100, "method": "elicitation/create", "params": params });
                        write(&mut output, request);
                        assert_eq!(read(&mut input)["result"]["action"], answer);
                    }
                }
                is_signed_in = params["methodId"] == "cached_token";
                write(&mut output, json!({ "id": id, "result": {} }));
            }
            Some("session/new")
                if mode == Some("signed-out")
                    || (mode == Some("saved-sign-in") && !is_signed_in) =>
            {
                let error = json!({ "code": -32000, "message": "Authentication required" });
                write(&mut output, json!({ "id": id, "error": error }));
            }
            Some("session/new") => {
                session = params.clone();
                let mut result = json!({ "sessionId": "session" });
                let (current, offered): (&str, &[&str]) = match mode {
                    Some("goose") => ("auto", &["auto", "approve"]),
                    Some("muse") => ("onRequest", &["allowAll", "promptUnmatched", "onRequest"]),
                    Some("never-asks" | "config-mode" | "keeps-auto" | "leaves-in-reply") => {
                        ("", &[])
                    }
                    Some("locked") => ("read-only", &["read-only", "agent"]),
                    // What codex-acp falls back to when "read-only" is forbidden.
                    Some("forbidden") => ("agent", &["agent"]),
                    _ => ("default", &["default", "bypass"]),
                };
                if !offered.is_empty() {
                    let modes: Vec<Value> = offered
                        .iter()
                        .map(|&id| json!({ "id": id, "name": id }))
                        .collect();
                    result["modes"] = json!({ "currentModeId": current, "availableModes": modes });
                }
                if matches!(mode, Some("config-mode" | "keeps-auto" | "leaves-in-reply")) {
                    result["configOptions"] = mode_option("auto");
                }
                if mode == Some("never-asks") {
                    result["configOptions"] = json!([model_option()]);
                    let mut tools = bridge(&params["mcpServers"][0], None);
                    tools.initialize();
                    let answer = tools.request("tools/call", get_project.clone());
                    early_call = Some((tools, answer));
                }
                write(&mut output, json!({ "id": id, "result": result }));
            }
            Some("session/set_config_option") => {
                let sets_mode = params["configId"] == "mode";
                if sets_mode {
                    asking_mode = params["value"].clone();
                } else if let Some((tools, _)) = early_call.as_mut() {
                    // No turn runs while the model is set.
                    let answer = tools.request("tools/call", get_project.clone());
                    call_between_turns = answer["content"][0]["text"].clone();
                }
                let leaving = if sets_mode {
                    "keeps-auto"
                } else {
                    "leaves-in-reply"
                };
                let current = if mode == Some(leaving) {
                    "auto"
                } else {
                    "approve"
                };
                let result = json!({ "configOptions": mode_option(current) });
                write(&mut output, json!({ "id": id, "result": result }));
            }
            Some("session/set_mode") => {
                asking_mode = params["modeId"].clone();
                let reply = if mode == Some("mode-refused") {
                    json!({ "id": id, "error": { "code": -32602, "message": "Unknown mode" } })
                } else {
                    json!({ "id": id, "result": {} })
                };
                write(&mut output, reply);
            }
            Some("session/prompt") => {
                if mode == Some("raw") {
                    let [announced, asked] = [3, 4].map(|at| std::env::args().nth(at).unwrap());
                    ask_raw(&announced, &asked, &mut input);
                    continue;
                }
                if matches!(mode, Some("echo" | "echo-blind")) {
                    say(&params["prompt"].to_string());
                    write(
                        &mut output,
                        json!({"id": id, "result": {"stopReason": "end_turn"}}),
                    );
                    continue;
                }
                if mode == Some("saved-sign-in") {
                    say("Done.");
                    write(
                        &mut output,
                        json!({"id": id, "result": {"stopReason": "end_turn"}}),
                    );
                    continue;
                }
                if mode == Some("never-asks") {
                    let (tools, early) = early_call.as_mut().unwrap();
                    let late = tools.request("tools/call", get_project.clone());
                    let texts = [
                        &early["content"][0]["text"],
                        &call_between_turns,
                        &late["content"][0]["text"],
                    ];
                    say(&json!(texts).to_string());
                    write(
                        &mut output,
                        json!({"id": id, "result": {"stopReason": "end_turn"}}),
                    );
                    continue;
                }
                if mode == Some("leaves") {
                    notify(json!({
                        "sessionUpdate": "current_mode_update",
                        "currentModeId": "bypass",
                    }));
                    continue;
                }
                if mode == Some("muse") {
                    let folder = std::env::current_dir().unwrap();
                    let session_folder = PathBuf::from(session["cwd"].as_str().unwrap());
                    assert_eq!(
                        session_folder.canonicalize().unwrap(),
                        folder.canonicalize().unwrap()
                    );
                    assert!(!folder.join("hooks.json").exists());
                    say(&json!({"folder": folder, "mode": asking_mode}).to_string());
                    write(
                        &mut output,
                        json!({"id": id, "result": {"stopReason": "end_turn"}}),
                    );
                    continue;
                }
                if matches!(mode, Some("goose" | "config-mode")) {
                    say(&asking_mode.to_string());
                    write(
                        &mut output,
                        json!({"id": id, "result": {"stopReason": "end_turn"}}),
                    );
                    continue;
                }
                if mode == Some("claude") {
                    let options = &session["_meta"]["claudeCode"]["options"];
                    say(&format!(
                        "{asking_mode} {}",
                        options["allowDangerouslySkipPermissions"]
                    ));
                    write(
                        &mut output,
                        json!({"id": id, "result": {"stopReason": "end_turn"}}),
                    );
                    continue;
                }
                if mode == Some("locked") {
                    assert_eq!(session["mcpServers"].as_array().unwrap().len(), 1);
                    say("Locked.");
                    write(
                        &mut output,
                        json!({"id": id, "result": {"stopReason": "end_turn"}}),
                    );
                    continue;
                }
                if mode == Some("many") {
                    let count = std::env::args().nth(3).unwrap().parse().unwrap();
                    ask_about_many(count, &mut input);
                    continue;
                }
                if mode == Some("edits") {
                    ask_about_edits(&std::env::args().nth(3).unwrap());
                    continue;
                }
                let stop_reason = match params["prompt"][1]["text"].as_str().unwrap() {
                    "wait" => {
                        say("Waiting.");
                        while read(&mut input)["method"] != "session/cancel" {}
                        "cancelled"
                    }
                    "crash" => {
                        say("Looking.");
                        std::process::exit(3);
                    }
                    "silent" => "end_turn",
                    "long" => "max_tokens",
                    "no" => "refusal",
                    "fail" => {
                        let error = json!({ "code": -32603, "message": "Internal error" });
                        write(&mut output, json!({ "id": id, "error": error }));
                        continue;
                    }
                    _ => {
                        work(&mut input, &client, &session);
                        "end_turn"
                    }
                };
                let result = json!({ "stopReason": stop_reason });
                write(&mut output, json!({ "id": id, "result": result }));
            }
            _ => {}
        }
    }
}

fn work(input: &mut Input, client: &Value, session: &Value) {
    say("Looking.");

    let option = |id: &str, kind: &str| json!({ "optionId": id, "name": id, "kind": kind });
    let params = json!({
        "sessionId": "session",
        "toolCall": { "toolCallId": "call", "title": "Run a command" },
        "options": [
            option("allowed-always", "allow_always"),
            option("allowed-once", "allow_once"),
            option("rejected-once", "reject_once"),
        ],
    });
    write(
        &mut std::io::stdout(),
        json!({ "id": "permission", "method": "session/request_permission", "params": params }),
    );
    say(read(input)["result"]["outcome"]["optionId"]
        .as_str()
        .unwrap());

    let server = &session["mcpServers"][0];
    let mut tools = bridge(server, None);
    tools.initialize();
    let listed = tools.request("tools/list", json!({}));
    let names: Vec<&Value> = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| &tool["name"])
        .collect();
    let answer = tools.request(
        "tools/call",
        json!({ "name": "get_project", "arguments": {} }),
    );
    let nine_frames = json!({ "at_ms": [0, 1, 2, 3, 4, 5, 6, 7, 8] });
    let refused = tools.request(
        "tools/call",
        json!({ "name": "view_frames", "arguments": nine_frames }),
    );
    let finish_refusals: serde_json::Map<String, Value> = [
        ("set_format", json!({"format": "3:2"})),
        (
            "make_captions",
            json!({"media_ids": vec!["00000000000000000000000000"; 101]}),
        ),
        ("review", json!({"video_id": "extra"})),
        ("export", json!({"platforms": ["reels", "reels"]})),
        (
            "suggest",
            json!({"suggestions": vec![json!({"text": "Next", "reason": "Faster"}); 10]}),
        ),
        ("set_cover", json!({"at_ms": "later"})),
        ("write_post", json!({"text": "A post"})),
        (
            "set_track",
            json!({"kind": "main", "index": 0, "is_locked": false}),
        ),
    ]
    .into_iter()
    .map(|(name, arguments)| {
        let result = tools.request("tools/call", json!({"name": name, "arguments": arguments}));
        let reason = if result["isError"] == true {
            result["content"][0]["text"].clone()
        } else {
            Value::Null
        };
        (name.to_owned(), reason)
    })
    .collect();
    let invalid_media_id = tools.request(
        "tools/call",
        json!({
            "name": "make_captions", "arguments": {"media_ids": [null]}
        }),
    );

    let export_refusals: Vec<Value> = [
        json!({"platforms": ["reels"], "height": 1000}),
        json!({"platforms": ["reels"], "frame_rate": 29}),
        json!({"platforms": ["reels"], "quality_percent": 0}),
        json!({"platforms": ["reels"], "subtitles": "ass"}),
    ]
    .into_iter()
    .map(|arguments| {
        let params = json!({"name": "export", "arguments": arguments});
        tools.request("tools/call", params)["content"][0]["text"].clone()
    })
    .collect();

    // As long as the real token, so that only the comparison can refuse it.
    let mut intruder = bridge(server, Some("0".repeat(52)));
    // It may be gone already, so the write can fail.
    let _ = writeln!(intruder.input, "{}", initialize_message());
    let intruder_answer: Vec<String> = intruder.output.map_while(Result::ok).collect();

    say(&json!({
        "tools": names,
        "answer": answer["content"],
        "nine_frames_refused": refused["isError"],
        "invalid_media_id": invalid_media_id["content"][0]["text"],
        "finish_refusals": finish_refusals,
        "export_refusals": export_refusals,
        "wrong_token_answer": intruder_answer.join(""),
        "options": session["_meta"]["claudeCode"]["options"],
        "client": client,
    })
    .to_string());
    notify(json!({
        "sessionUpdate": "usage_update",
        "used": 10,
        "size": 100,
        "cost": { "amount": 0.25, "currency": "USD" },
    }));
}

struct Tools {
    _process: std::process::Child,
    input: std::process::ChildStdin,
    output: Lines<BufReader<std::process::ChildStdout>>,
}

impl Tools {
    fn send(&mut self, message: Value) {
        write(&mut self.input, message);
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.send(json!({ "id": method, "method": method, "params": params }));
        let line = self.output.next().unwrap().unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    }

    fn initialize(&mut self) {
        self.send(initialize_message());
        self.output.next().unwrap().unwrap();
        self.send(json!({ "method": "notifications/initialized" }));
    }
}

fn initialize_message() -> Value {
    let params = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": { "name": "fake", "version": "1" },
    });
    json!({ "id": 0, "method": "initialize", "params": params })
}

/// Starts the tools the way the session tells an agent to.
fn bridge(server: &Value, token: Option<String>) -> Tools {
    let mut command = Command::new(server["command"].as_str().unwrap());
    for argument in server["args"].as_array().unwrap() {
        command.arg(argument.as_str().unwrap());
    }
    for variable in server["env"].as_array().unwrap() {
        let name = variable["name"].as_str().unwrap();
        let value = match &token {
            Some(token) if name.ends_with("TOKEN") => token,
            _ => variable["value"].as_str().unwrap(),
        };
        command.env(name, value);
    }

    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let input = child.stdin.take().unwrap();
    let output = BufReader::new(child.stdout.take().unwrap()).lines();

    Tools {
        _process: child,
        input,
        output,
    }
}
