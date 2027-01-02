use std::collections::VecDeque;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthStatusUpdateNotification, AuthenticateRequest, CancelNotification, ContentBlock,
    EnvVariable, ErrorCode, ImageContent, InitializeRequest, McpServer, McpServerStdio,
    NewSessionRequest, PermissionOptionKind, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOption, SessionConfigSelectOptions, SessionConfigValueId, SessionId,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest,
    StopReason, TextContent,
};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent as AcpRole, Client, DynConnectTo, Error,
};
use anyhow::Result;
use editor_core::ChatMessage;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::Child;
use tokio::sync::{Notify, mpsc as commands, oneshot, watch};
use ulid::Ulid;

use crate::earlier::earlier_chat_text;
use crate::login_path::login_path;
use crate::models::micro_from_text;
use crate::permission::{Announced, Naming};
use crate::sign_in::{process_lines, spawn};
use crate::tools::{
    ADDRESS_VARIABLE, CREATION_TIMEOUT, OpenTools, SERVER_NAME, TOKEN_VARIABLE, TOOLS_ARGUMENT,
    ToolServer, Waiting, base64,
};
use crate::{
    AgentCommand, AgentEvent, AgentFailure, AgentModel, Halt, Message, PermissionRequest,
    Shortfall, TurnEnd,
};

pub(crate) const SAVED_SIGN_IN: &str = "cached_token";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(60);
// Long enough for a first start that downloads the adapter of the agent.
const START_TIMEOUT: Duration = Duration::from_secs(120);
const START_SLOW: &str = "the agent did not answer at its start";
// A model may think for minutes without an update.
const QUIET_TIMEOUT: Duration = Duration::from_secs(600);
const WENT_QUIET: &str = "the agent went quiet";
const MAX_MODELS: usize = 100;
const MAX_MODEL_TEXT: usize = 100;
// The modes in which Claude Code and Gemini CLI ("default"), Goose ("approve") and Muse ask.
const ASKING_MODES: [&str; 3] = ["default", "approve", "promptUnmatched"];
// "empty" leaves no tool of Muse's own, and only a trusted folder starts the editor's tools.
const MUSE_ARGUMENTS: [&str; 4] = ["acp", "--trust-workspace", "--preset", "empty"];
// Codex's other modes let it write, or have a second model answer in the person's place.
const CODEX_ASKING_MODE: &str = "read-only";
/// The parent of Muse's private chat folders.
pub const MUSE_FOLDER: &str = "muse-agent";

enum Command {
    Prompt(Message),
    Cancel,
    Model(Option<String>),
}

/// A running agent. Dropping it ends the process.
pub struct Agent {
    commands: commands::UnboundedSender<Command>,
    project: Arc<Mutex<Option<PathBuf>>>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Agent {
    /// `folder` is where the session works; it holds nothing of the person. `tools_program` is
    /// this app: the agent starts it with `TOOLS_ARGUMENT` and it calls `run_tools_bridge`.
    pub fn start(
        command: AgentCommand,
        folder: PathBuf,
        tools_program: PathBuf,
        earlier_chat: &[ChatMessage],
    ) -> Result<(Self, Receiver<AgentEvent>)> {
        let (events, received) = mpsc::channel();
        let (commands, queue) = commands::unbounded_channel();
        let (stop, stopped) = oneshot::channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;

        let project = Arc::default();
        let session_project = Arc::clone(&project);
        let earlier = earlier_chat_text(earlier_chat);

        let thread = thread::Builder::new()
            .name("agent".to_owned())
            .spawn(move || {
                let is_muse = matches!(command, AgentCommand::Muse { .. });
                let folder = if is_muse {
                    let mut directory = std::fs::DirBuilder::new();
                    #[cfg(unix)]
                    directory.mode(0o700);
                    let private = folder.join(Ulid::generate().to_string());
                    if std::fs::create_dir_all(&folder).and_then(|()| directory.create(&private)).is_err() {
                        let _ = events.send(AgentEvent::Stopped(AgentFailure::Crashed));
                        return;
                    }
                    private
                } else {
                    folder
                };
                runtime.block_on(async {
                    let mut working = (folder, None);
                    tokio::select! {
                        result = session(command, &mut working, tools_program, earlier, session_project, queue, events.clone()) => {
                            if let Err(error) = result {
                                let failure = failure(&error);
                                // The error text can hold the output of the agent: never log it.
                                tracing::warn!(?failure, "the agent stopped");
                                let _ = events.send(AgentEvent::Stopped(failure));
                            }
                        }
                        _ = stopped => {}
                    }
                    if let Some(mut child) = working.1 {
                        #[cfg(unix)]
                        if let Some(group) = child.id() {
                            let _ = tokio::process::Command::new("kill")
                                .args(["-KILL", "--", &format!("-{group}")])
                                .stderr(Stdio::null())
                                .status()
                                .await;
                        }
                        let _ = child.kill().await;
                    }
                    if is_muse {
                        let _ = tokio::fs::remove_dir_all(working.0).await;
                    }
                });
                // A blocking task may still wait for a reply of the app.
                runtime.shutdown_background();
            })?;

        let agent = Self {
            commands,
            project,
            stop: Some(stop),
            thread: Some(thread),
        };
        Ok((agent, received))
    }

    pub fn send(&self, message: Message) {
        let _ = self.commands.send(Command::Prompt(message));
    }

    /// The folder of the open project: a question about a file says where it is from here.
    pub fn work_on(&self, project_folder: PathBuf) {
        let mut project = self.project.lock().unwrap_or_else(PoisonError::into_inner);
        *project = Some(project_folder);
    }

    pub fn cancel(&self) {
        let _ = self.commands.send(Command::Cancel);
    }

    /// For the messages sent after this; None is the model the agent starts with.
    pub fn choose_model(&self, model_id: Option<String>) {
        let _ = self.commands.send(Command::Model(model_id));
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn failure(error: &Error) -> AgentFailure {
    if error.data.as_ref().and_then(Value::as_str) == Some(CODEX_CONFIG_FAILURE) {
        return AgentFailure::UnsafeConfiguration;
    }
    if error.data.as_ref().and_then(Value::as_str) == Some(CODEX_CONFIG_SLOW) {
        return AgentFailure::SlowConfiguration;
    }
    if error.data.as_ref().and_then(Value::as_str) == Some(NOT_ASKING_FAILURE) {
        return AgentFailure::NotAsking;
    }
    if error.data.as_ref().and_then(Value::as_str) == Some(START_SLOW) {
        return AgentFailure::SlowStart;
    }
    if error.data.as_ref().and_then(Value::as_str) == Some(WENT_QUIET) {
        return AgentFailure::Quiet;
    }
    if error.code == ErrorCode::AuthRequired {
        return AgentFailure::SignInNeeded;
    }

    // The library keeps only the text of the spawn error: these are "not found" of the system.
    let data = error
        .data
        .as_ref()
        .map(Value::to_string)
        .unwrap_or_default();
    if data.contains("os error 2)") || data.contains("program not found") {
        AgentFailure::ProgramNotFound
    } else {
        AgentFailure::Crashed
    }
}

// Claude Code's own tools, the person's settings, hooks, CLAUDE.md and MCP servers stay out.
fn claude_options() -> Map<String, Value> {
    let meta = json!({
        "claudeCode": {
            "options": {
                "tools": [],
                "allowedTools": [format!("mcp__{SERVER_NAME}")],
                "settingSources": [],
                "strictMcpConfig": true,
                "allowDangerouslySkipPermissions": false,
                "settings": { "disableAllHooks": true, "autoMemoryEnabled": false },
            }
        }
    });

    meta.as_object().cloned().unwrap_or_default()
}

const CODEX_CONFIG_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CODEX_CONFIG_BYTES: u64 = 1024 * 1024;
const CODEX_CONFIG_FAILURE: &str = "cannot check Codex configuration";
const CODEX_CONFIG_SLOW: &str = "the check of Codex configuration took too long";
const NOT_ASKING_FAILURE: &str = "the agent is not in its asking mode";

#[derive(Deserialize)]
struct CodexServer {
    name: String,
}

pub(crate) async fn launch(program: String) -> AcpAgentConfig {
    // The first look asks a shell, and a stopped agent must not wait for it.
    let path = tokio::task::spawn_blocking(login_path).await.ok().flatten();
    let launch = AcpAgentConfig::new(program);
    match path {
        Some(path) => launch.env("PATH", path),
        None => launch,
    }
}

async fn program_config(command: AgentCommand, folder: &Path) -> Result<AcpAgentConfig, Error> {
    let program = match command {
        AgentCommand::Codex { program } => program,
        AgentCommand::Muse { program } => {
            return Ok(launch(program)
                .await
                .args(MUSE_ARGUMENTS)
                .env("MUSE_EXPERIMENTAL_ACP", "on")
                // Else a second model answers what Muse asks, in the person's place.
                .env("MUSE_DISABLE_APPROVAL_JUDGE", "1"));
        }
        AgentCommand::ClaudeCode { program, arguments }
        | AgentCommand::Outside {
            program, arguments, ..
        } => {
            return Ok(launch(program).await.args(arguments));
        }
    };

    let failed = || Error::internal_error().data(CODEX_CONFIG_FAILURE);
    let launch = launch(program).await.env("INITIAL_AGENT_MODE", "read-only");
    let launch_folder = std::env::current_dir().map_err(|_| failed())?;
    let mut servers = Map::new();
    let session_folder = (folder != launch_folder).then_some(folder);
    for folder in std::iter::once(launch_folder.as_path()).chain(session_folder) {
        let mut inventory = tokio::process::Command::new(launch.command());
        inventory
            .args([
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
            ])
            .current_dir(folder)
            .envs(launch.environment())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        let mut child = inventory.spawn().map_err(|_| failed())?;
        let stdout = child.stdout.take().ok_or_else(failed)?;
        let configured = tokio::time::timeout(CODEX_CONFIG_TIMEOUT, async {
            let mut output = Vec::new();
            stdout
                .take(MAX_CODEX_CONFIG_BYTES + 1)
                .read_to_end(&mut output)
                .await
                .map_err(|_| failed())?;
            if output.len() as u64 > MAX_CODEX_CONFIG_BYTES
                || !child.wait().await.map_err(|_| failed())?.success()
            {
                return Err(failed());
            }
            serde_json::from_slice::<Vec<CodexServer>>(&output).map_err(|_| failed())
        })
        .await
        .map_err(|_| Error::internal_error().data(CODEX_CONFIG_SLOW))??;
        servers.extend(
            configured
                .into_iter()
                .map(|server| (server.name, json!({ "enabled": false }))),
        );
    }
    if servers.contains_key(SERVER_NAME) {
        return Err(failed());
    }
    servers.insert(
        SERVER_NAME.into(),
        json!({
            "default_tools_approval_mode": "approve",
            "tool_timeout_sec": CREATION_TIMEOUT.as_secs() + CODEX_CONFIG_TIMEOUT.as_secs(),
        }),
    );
    let config = json!({
        "agents": { "enabled": false },
        "approval_policy": "on-request",
        "web_search": "disabled",
        "hooks": {},
        "mcp_servers": servers,
        "features": {
            "apps": false, "browser_use": false, "code_mode": false, "code_mode_only": false,
            "computer_use": false, "hooks": false, "host_skills_read": false,
            "image_generation": false, "in_app_browser": false,
            "memories": false, "multi_agent": false, "multi_agent_v2": false, "plugin_hooks": false,
            "plugins": false, "remote_plugin": false, "shell_snapshot": false, "shell_tool": false,
            "skip_host_skill_discovery": true, "unified_exec": false, "view_image": false
        }
    });
    Ok(launch.env("CODEX_CONFIG", config.to_string()))
}

/// Returns only with an error: when the process ends or cannot start.
async fn session(
    command: AgentCommand,
    working: &mut (PathBuf, Option<Child>),
    tools_program: PathBuf,
    mut earlier: Option<String>,
    project: Arc<Mutex<Option<PathBuf>>>,
    mut queue: commands::UnboundedReceiver<Command>,
    events: Sender<AgentEvent>,
) -> Result<(), Error> {
    let is_claude_code = matches!(command, AgentCommand::ClaudeCode { .. });
    let is_codex = matches!(command, AgentCommand::Codex { .. });
    let started_as = match &command {
        AgentCommand::Outside { naming, .. } => *naming,
        _ => None,
    };
    let folder = working.0.clone();
    let process = if matches!(command, AgentCommand::Muse { .. }) {
        let launch = program_config(command, &folder).await?;
        let child = working
            .1
            .insert(spawn(&launch, &folder).map_err(Error::into_internal_error)?);
        let input = child.stdin.take().ok_or_else(Error::internal_error)?;
        let output = child.stdout.take().ok_or_else(Error::internal_error)?;
        DynConnectTo::new(process_lines(input, output))
    } else {
        tokio::fs::create_dir_all(&folder)
            .await
            .map_err(Error::into_internal_error)?;
        DynConnectTo::new(AcpAgent::new(program_config(command, &folder).await?))
    };
    let server = ToolServer::start(events.clone())
        .await
        .map_err(|error| Error::internal_error().data(error.to_string()))?;
    let tools = McpServerStdio::new(SERVER_NAME, tools_program)
        .args(vec![TOOLS_ARGUMENT.to_owned()])
        .env(vec![
            EnvVariable::new(ADDRESS_VARIABLE, server.address),
            EnvVariable::new(TOKEN_VARIABLE, server.token),
        ]);

    let updates = events.clone();
    let has_words = Arc::new(AtomicBool::new(false));
    let heard_words = Arc::clone(&has_words);
    let heard = server.waits.clone();
    let asked_waits = server.waits.clone();
    let accounts = events.clone();
    let permissions = events.clone();
    let announced = Arc::new(Mutex::new(Announced::default()));
    let asked = Arc::clone(&announced);
    let session_folder = folder.clone();
    let naming = Arc::new(OnceLock::<Naming>::new());
    let asked_naming = Arc::clone(&naming);
    // The mode the agent must stay in, once it is in one.
    let held = Arc::new(OnceLock::<String>::new());
    let held_by_agent = Arc::clone(&held);
    let left = Arc::new(Notify::new());
    let leaving = Arc::clone(&left);
    Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _connection| {
                heard.send_modify(|_| {});
                let mut announced = announced.lock().unwrap_or_else(PoisonError::into_inner);
                announced.remember(&notification.update);
                if held_by_agent
                    .get()
                    .is_some_and(|held| is_another_mode(&notification.update, held))
                {
                    leaving.notify_one();
                }
                forward(notification.update, &updates, &heard_words);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            async move |status: AuthStatusUpdateNotification, _connection| {
                if has_plan(&status) {
                    let _ = accounts.send(AgentEvent::OnSubscription);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, connection| {
                let events = permissions.clone();
                let describe = asked
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .describe(
                        &request.tool_call,
                        &session_folder,
                        asked_naming.get().copied(),
                    );
                let project = project
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                let describe = match describe {
                    Ok(describe) => describe,
                    Err(refused) => {
                        let _ = events.send(AgentEvent::Refused(refused));
                        return responder.respond(choose(request, false));
                    }
                };
                let (reply, answer) = mpsc::channel();
                let waiting = Waiting::new(&asked_waits);
                // Waiting here would hold back every other message of the agent.
                connection.spawn(async move {
                    let _waiting = waiting;
                    let answered = tokio::task::spawn_blocking(move || {
                        let question = describe(project.as_deref(), reply);
                        let _ = events.send(AgentEvent::Permission(question));
                        answer.recv().unwrap_or(false)
                    });
                    let is_allowed = answered.await.unwrap_or(false);
                    responder.respond(choose(request, is_allowed))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_close(async |_connection| Err(Error::internal_error()))
        .connect_with(process, async |connection: ConnectionTo<AcpRole>| {
            let initialize = InitializeRequest::new(ProtocolVersion::V1);
            let initialized = in_time(connection.send_request(initialize).block_task()).await?;
            let takes_images = initialized.agent_capabilities.prompt_capabilities.image;
            let known = initialized
                .agent_info
                .and_then(|info| Naming::of(&info.name))
                // The name the process gives itself counts only with what the app started.
                .filter(|said| Some(*said) == started_as);
            if let Some(known) = known {
                let _ = naming.set(known);
            }

            // Grok opens no session before this call, even for a signed in person.
            let mut methods = initialized.auth_methods.iter();
            if methods.any(|method| method.id().0.as_ref() == SAVED_SIGN_IN) {
                let request = AuthenticateRequest::new(SAVED_SIGN_IN);
                let reply = connection.send_request(request).block_task();
                tokio::time::timeout(SIGN_IN_TIMEOUT, reply)
                    .await
                    .map_err(|_| Error::auth_required())??;
            }

            let request = NewSessionRequest::new(folder)
                .mcp_servers(vec![McpServer::Stdio(tools)])
                .meta(claude_options());
            let session = in_time(connection.send_request(request).block_task()).await?;
            let session_id = session.session_id;
            // An agent can start in a mode of the person's settings that answers for them: Claude
            // Code and Goose start in "auto" by default. No prompt is sent before it asks.
            let mode_setting = session.config_options.as_deref().and_then(mode_setting);
            let asks = if is_codex {
                // Codex says which mode it took: the one set at its start may be forbidden.
                let current = session
                    .modes
                    .as_ref()
                    .map(|modes| modes.current_mode_id.0.as_ref());
                let chosen = mode_setting
                    .as_ref()
                    .map(|setting| setting.current.as_str());
                let mut reported = current.into_iter().chain(chosen).peekable();
                if reported.peek().is_none() || reported.any(|mode| mode != CODEX_ASKING_MODE) {
                    return Err(Error::internal_error().data(NOT_ASKING_FAILURE));
                }
                let _ = held.set(CODEX_ASKING_MODE.to_owned());
                true
            } else if let Some(mode) = session
                .modes
                .iter()
                .flat_map(|modes| &modes.available_modes)
                .find(|mode| ASKING_MODES.contains(&mode.id.0.as_ref()))
                .map(|mode| mode.id.clone())
                .or_else(|| is_claude_code.then(|| ASKING_MODES[0].into()))
            {
                let ask = SetSessionModeRequest::new(session_id.clone(), mode.clone());
                in_time(connection.send_request(ask).block_task()).await?;
                let _ = held.set(mode.0.to_string());
                true
            } else if let Some((config_id, value)) = mode_setting.and_then(ModeSetting::asking) {
                let ask = SetSessionConfigOptionRequest::new(
                    session_id.clone(),
                    config_id,
                    SessionConfigValueId::new(value.clone()),
                );
                let reply = in_time(connection.send_request(ask).block_task()).await?;
                if has_another_mode(&reply.config_options, &value) {
                    return Err(Error::internal_error().data(NOT_ASKING_FAILURE));
                }
                let _ = held.set(value);
                true
            } else {
                false
            };
            let mut models = session.config_options.as_deref().and_then(model_setting);
            if session.config_options.is_some() {
                let offered = models.as_ref().map(|setting| setting.offered.clone());
                let _ = events.send(AgentEvent::Models(offered.unwrap_or_default()));
            }
            let mut chosen_model = None;
            // Whether the person let an agent that never asks have their messages.
            let mut is_allowed_unasked = asks;

            let mut waiting = VecDeque::new();
            loop {
                let message = match waiting.pop_front() {
                    Some(message) => message,
                    None => tokio::select! {
                        command = queue.recv() => match command {
                            Some(Command::Prompt(message)) => message,
                            Some(Command::Model(model_id)) => {
                                chosen_model = model_id;
                                continue;
                            }
                            Some(Command::Cancel) => continue,
                            None => std::future::pending().await,
                        },
                        () = left.notified() => {
                            return Err(Error::internal_error().data(NOT_ASKING_FAILURE));
                        }
                    },
                };

                if !is_allowed_unasked {
                    let (reply, answer) = mpsc::channel();
                    let question = PermissionRequest::not_asking(reply);
                    let _ = events.send(AgentEvent::Permission(question));
                    let answered =
                        tokio::task::spawn_blocking(move || answer.recv().unwrap_or(false));
                    tokio::pin!(answered);
                    is_allowed_unasked = loop {
                        tokio::select! {
                            answered = &mut answered => break answered.unwrap_or(false),
                            Some(command) = queue.recv() => match command {
                                Command::Prompt(message) => waiting.push_back(message),
                                Command::Model(model_id) => chosen_model = model_id,
                                Command::Cancel => break false,
                            },
                        }
                    };
                    if !is_allowed_unasked {
                        waiting.clear();
                        let _ = events.send(AgentEvent::TurnEnded(TurnEnd::Cancelled));
                        continue;
                    }
                }

                if let Some(setting) = &mut models {
                    let wanted = setting.value_of(chosen_model.as_deref());
                    if wanted != setting.current {
                        let request = SetSessionConfigOptionRequest::new(
                            session_id.clone(),
                            setting.config_id.clone(),
                            SessionConfigValueId::new(wanted.clone()),
                        );
                        let reply = connection.send_request(request).block_task();
                        let reply = tokio::time::timeout(START_TIMEOUT, reply)
                            .await
                            .map_err(|_| Error::internal_error().data(WENT_QUIET))?;
                        match reply {
                            Ok(reply) => {
                                let options = &reply.config_options;
                                if held
                                    .get()
                                    .is_some_and(|held| has_another_mode(options, held))
                                {
                                    return Err(Error::internal_error().data(NOT_ASKING_FAILURE));
                                }
                                setting.current = wanted;
                            }
                            Err(_) => tracing::warn!("the agent refused the model"),
                        }
                    }
                }

                has_words.store(false, Ordering::Release);
                let open_tools = OpenTools::new(&server.is_open);
                let prompt = prompt(session_id.clone(), earlier.take(), message, takes_images);
                let turn = connection.send_request(prompt).block_task();
                tokio::pin!(turn);
                let quiet = gone_quiet(server.waits.subscribe());
                tokio::pin!(quiet);
                let response = loop {
                    tokio::select! {
                        response = &mut turn => break response,
                        () = &mut quiet => return Err(Error::internal_error().data(WENT_QUIET)),
                        () = left.notified() => {
                            return Err(Error::internal_error().data(NOT_ASKING_FAILURE));
                        }
                        Some(command) = queue.recv() => match command {
                            Command::Prompt(message) => waiting.push_back(message),
                            Command::Model(model_id) => chosen_model = model_id,
                            Command::Cancel => {
                                waiting.clear();
                                let cancel = CancelNotification::new(session_id.clone());
                                connection.send_notification(cancel)?;
                            }
                        },
                    }
                };

                drop(open_tools);

                let (end, shortfall) = match response {
                    Ok(response) => {
                        turn_end(response.stop_reason, has_words.load(Ordering::Acquire))
                    }
                    Err(error) if error.code == ErrorCode::AuthRequired => return Err(error),
                    Err(error) => {
                        // The message and data of the error are the agent's words: never log them.
                        tracing::warn!(code = ?error.code, "the prompt failed");
                        (TurnEnd::Failed, Some(Shortfall::Failed))
                    }
                };
                if let Some(shortfall) = shortfall {
                    let _ = events.send(AgentEvent::Halted(Halt::Unfinished(shortfall)));
                }
                let _ = events.send(AgentEvent::TurnEnded(end));
            }
        })
        .await
}

struct ModeSetting {
    config_id: SessionConfigId,
    current: String,
    offered: Vec<String>,
}

impl ModeSetting {
    fn asking(self) -> Option<(SessionConfigId, String)> {
        let value = self
            .offered
            .into_iter()
            .find(|value| ASKING_MODES.contains(&value.as_str()))?;

        Some((self.config_id, value))
    }
}

fn mode_setting(options: &[SessionConfigOption]) -> Option<ModeSetting> {
    let (option, current, values) = select_of(options, &SessionConfigOptionCategory::Mode)?;

    Some(ModeSetting {
        config_id: option.id.clone(),
        current,
        offered: values
            .iter()
            .map(|value| value.value.0.to_string())
            .collect(),
    })
}

fn is_another_mode(update: &SessionUpdate, held: &str) -> bool {
    match update {
        SessionUpdate::CurrentModeUpdate(update) => update.current_mode_id.0.as_ref() != held,
        SessionUpdate::ConfigOptionUpdate(update) => has_another_mode(&update.config_options, held),
        _ => false,
    }
}

fn has_another_mode(options: &[SessionConfigOption], held: &str) -> bool {
    mode_setting(options).is_some_and(|setting| setting.current != held)
}

/// The option of one category that is a choice, its value now, and all it offers.
fn select_of<'a>(
    options: &'a [SessionConfigOption],
    category: &SessionConfigOptionCategory,
) -> Option<(
    &'a SessionConfigOption,
    String,
    Vec<&'a SessionConfigSelectOption>,
)> {
    let option = options
        .iter()
        .find(|option| option.category.as_ref() == Some(category))?;
    let SessionConfigKind::Select(select) = &option.kind else {
        return None;
    };
    let values = match &select.options {
        SessionConfigSelectOptions::Ungrouped(values) => values.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => {
            groups.iter().flat_map(|group| &group.options).collect()
        }
        _ => return None,
    };

    Some((option, select.current_value.0.to_string(), values))
}

struct ModelSetting {
    config_id: SessionConfigId,
    initial: String,
    current: String,
    offered: Vec<AgentModel>,
}

impl ModelSetting {
    /// A model the agent no longer offers falls back to the one it starts with.
    fn value_of(&self, chosen: Option<&str>) -> String {
        chosen
            .filter(|&chosen| self.offered.iter().any(|model| model.model_id == chosen))
            .unwrap_or(&self.initial)
            .to_owned()
    }
}

fn model_setting(options: &[SessionConfigOption]) -> Option<ModelSetting> {
    let (option, current, values) = select_of(options, &SessionConfigOptionCategory::Model)?;
    let offered = values
        .into_iter()
        .filter(|value| value.value.0.len() <= MAX_MODEL_TEXT)
        .take(MAX_MODELS)
        .map(|value| AgentModel {
            model_id: value.value.0.to_string(),
            name: value.name.chars().take(MAX_MODEL_TEXT).collect(),
        })
        .collect();

    Some(ModelSetting {
        config_id: option.id.clone(),
        initial: current.clone(),
        current,
        offered,
    })
}

fn has_plan(status: &AuthStatusUpdateNotification) -> bool {
    status
        .accounts
        .iter()
        .filter(|account| account.active == Some(true))
        .filter_map(|account| account.meta.as_ref()?.get("claudeCode")?.get("plan"))
        .any(|plan| !plan.is_null())
}

async fn in_time<T>(reply: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(START_TIMEOUT, reply)
        .await
        .map_err(|_| Error::internal_error().data(START_SLOW))?
}

/// Ends after [`QUIET_TIMEOUT`] with no update and nothing waiting on this side.
async fn gone_quiet(mut activity: watch::Receiver<usize>) {
    loop {
        let waits = *activity.borrow_and_update();
        tokio::select! {
            _ = activity.changed() => {}
            () = tokio::time::sleep(QUIET_TIMEOUT), if waits == 0 => return,
        }
    }
}

fn turn_end(reason: StopReason, has_words: bool) -> (TurnEnd, Option<Shortfall>) {
    let shortfall = match reason {
        StopReason::EndTurn if has_words => return (TurnEnd::Done, None),
        StopReason::Cancelled => return (TurnEnd::Cancelled, None),
        StopReason::EndTurn => Shortfall::Silent,
        StopReason::MaxTokens => Shortfall::CutOff,
        StopReason::Refusal => Shortfall::Refused,
        _ => Shortfall::Failed,
    };

    (TurnEnd::Failed, Some(shortfall))
}

fn prompt(
    session_id: SessionId,
    earlier: Option<String>,
    message: Message,
    takes_images: bool,
) -> PromptRequest {
    let mut blocks: Vec<ContentBlock> = earlier
        .into_iter()
        .chain([message.view, message.text])
        .map(|text| ContentBlock::Text(TextContent::new(text)))
        .collect();
    if let Some(frame) = message.frame.filter(|_| takes_images) {
        blocks.push(ContentBlock::Text(TextContent::new(frame.line)));
        blocks.push(ContentBlock::Image(ImageContent::new(
            base64(&frame.png),
            "image/png",
        )));
    }

    PromptRequest::new(session_id, blocks)
}

fn forward(update: SessionUpdate, events: &Sender<AgentEvent>, has_words: &AtomicBool) {
    let event = match update {
        SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
            ContentBlock::Text(content) => {
                if !content.text.trim().is_empty() {
                    has_words.store(true, Ordering::Release);
                }
                AgentEvent::Text(content.text)
            }
            _ => return,
        },
        SessionUpdate::ToolCall(_) => AgentEvent::ToolStarted,
        SessionUpdate::UsageUpdate(usage) => {
            // The shortest decimal of the number is read exactly and rounded up.
            let micro_dollars = usage
                .cost
                .filter(|cost| cost.currency == "USD")
                .and_then(|cost| micro_from_text(&cost.amount.to_string()));
            match micro_dollars {
                Some(micro_dollars) => AgentEvent::Cost { micro_dollars },
                None => return,
            }
        }
        _ => return,
    };

    let _ = events.send(event);
}

fn choose(request: RequestPermissionRequest, is_allowed: bool) -> RequestPermissionResponse {
    // Once only: an "always" answer would stop the agent from asking the person again.
    let kind = if is_allowed {
        PermissionOptionKind::AllowOnce
    } else {
        PermissionOptionKind::RejectOnce
    };
    let outcome = request
        .options
        .into_iter()
        .find(|option| option.kind == kind)
        .map_or(RequestPermissionOutcome::Cancelled, |option| {
            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option.option_id))
        });

    RequestPermissionResponse::new(outcome)
}
