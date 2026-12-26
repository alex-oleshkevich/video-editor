#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Lines, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use editor_agent::{
    Agent, AgentCommand, AgentEvent, AgentFailure, Message, TOOLS_ARGUMENT, ToolAction, ToolReply,
    TurnEnd, run_tools_bridge,
};
use serde_json::{Value, json};

const FAKE_AGENT: &str = "fake-agent";
const EVENT_TIMEOUT: Duration = Duration::from_secs(30);
const TOOL_NAMES: [&str; 45] = [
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
    "delete_sound",
    "add_clip",
    "split_clip",
    "trim_clip",
    "move_clip",
    "delete_clips",
    "set_speed",
    "set_color",
    "match_color",
    "set_effect",
    "set_transition",
    "add_text",
    "set_text",
    "delete_text",
    "set_captions",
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
    "propose_plan",
    "undo",
];

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some(FAKE_AGENT) => fake_agent(arguments.get(1).map(String::as_str)),
        // An error is what a refused bridge ends with.
        Some(TOOLS_ARGUMENT) => drop(run_tools_bridge()),
        _ => {
            a_turn_streams_asks_and_calls_tools_then_cancels_and_crashes();
            a_missing_program_and_a_signed_out_agent_say_why_they_stopped();
            println!("2 session tests passed");
        }
    }
}

fn start(program: PathBuf, arguments: &[&str]) -> (Agent, Receiver<AgentEvent>) {
    let command = AgentCommand {
        program: program.to_string_lossy().into_owned(),
        arguments: arguments.iter().map(|&text| text.to_owned()).collect(),
    };
    let this_program = std::env::current_exe().unwrap();

    Agent::start(command, std::env::temp_dir(), this_program).unwrap()
}

fn message(text: &str) -> Message {
    Message {
        task_id: "request".into(),
        text: text.to_owned(),
        view: "Video: \"Coffee\"".to_owned(),
        frame_png: Some(vec![1, 2, 3, 4]),
    }
}

fn next(events: &Receiver<AgentEvent>) -> AgentEvent {
    events.recv_timeout(EVENT_TIMEOUT).expect("no event")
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
// AND it finds the 20 tools, and only a bridge with the right token gets an answer
// AND get_project reaches the app, 9 frames are refused without reaching it
// AND cancel ends the next turn as cancelled
// AND an exit in the middle of a turn ends with "crashed"
fn a_turn_streams_asks_and_calls_tools_then_cancels_and_crashes() {
    let (agent, events) = start(std::env::current_exe().unwrap(), &[FAKE_AGENT]);

    agent.send(message("cut the pauses"));
    assert_eq!(next_text(&events), "Looking.");

    let AgentEvent::Permission(request) = next(&events) else {
        panic!("expected a permission request");
    };
    assert_eq!(request.title, "Run a command");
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

    let report: Value = serde_json::from_str(&next_text(&events)).unwrap();
    assert_eq!(report["tools"], json!(TOOL_NAMES.as_slice()));
    assert_eq!(report["answer"][0]["text"], "the project");
    assert_eq!(report["answer"][1]["data"], "TWFueSBoYW5kcw==");
    assert_eq!(report["nine_frames_refused"], true);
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
    let stdin: Box<dyn std::io::Read> = Box::new(std::io::stdin());
    let mut input = BufReader::new(stdin).lines();
    let mut output = std::io::stdout();
    let mut client = Value::Null;
    let mut session = Value::Null;

    loop {
        let request = read(&mut input);
        let id = request["id"].clone();
        let params = &request["params"];
        match request["method"].as_str() {
            Some("initialize") => {
                client = params["clientCapabilities"].clone();
                let result = json!({
                    "protocolVersion": 1,
                    "agentCapabilities": { "promptCapabilities": { "image": true } },
                });
                write(&mut output, json!({ "id": id, "result": result }));
            }
            Some("session/new") if mode == Some("signed-out") => {
                let error = json!({ "code": -32000, "message": "Authentication required" });
                write(&mut output, json!({ "id": id, "error": error }));
            }
            Some("session/new") => {
                session = params.clone();
                let result = json!({ "sessionId": "session" });
                write(&mut output, json!({ "id": id, "result": result }));
            }
            Some("session/prompt") => {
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

    // As long as the real token, so that only the comparison can refuse it.
    let mut intruder = bridge(server, Some("0".repeat(52)));
    // It may be gone already, so the write can fail.
    let _ = writeln!(intruder.input, "{}", initialize_message());
    let intruder_answer: Vec<String> = intruder.output.map_while(Result::ok).collect();

    say(&json!({
        "tools": names,
        "answer": answer["content"],
        "nine_frames_refused": refused["isError"],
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
