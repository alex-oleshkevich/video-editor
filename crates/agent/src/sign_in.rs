use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthState, AuthStatusRequest, AuthStatusResponse, AuthenticateRequest, ClientCapabilities,
    CreateElicitationRequest, CreateElicitationResponse, ElicitationAcceptAction,
    ElicitationAction, ElicitationCapabilities, ElicitationMode, ElicitationUrlCapabilities,
    InitializeRequest,
};
use agent_client_protocol::{AcpAgentConfig, Agent as AcpRole, Client, Error, Lines};
use anyhow::Result;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

use crate::AgentCommand;
use crate::client::{SAVED_SIGN_IN, launch, prepare_folder};

// The ways to sign in that open a browser, as Codex, Antigravity, Grok and Muse name theirs.
const BROWSER_SIGN_INS: [&str; 4] = ["chat-gpt", "oauth-personal", "grok.com", "muse-login"];
// Long enough for a first start that downloads the adapter of the agent.
const STATE_TIMEOUT: Duration = Duration::from_secs(120);
/// How long the person has to finish in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;
const MAX_URL_CHARS: usize = 2000;
const MAX_CODE_CHARS: usize = 32;
const MAX_ACCOUNT_CHARS: usize = 254;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Whether the person is signed in to an agent, as far as the agent says.
#[derive(Clone, Default, PartialEq, Eq)]
pub enum SignInState {
    SignedIn(Account),
    SignedOut,
    #[default]
    Unknown,
}

/// What the agent says about the account. It is personal: never saved, and it has no `Debug`, so
/// that it cannot be logged.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Account {
    pub address: Option<String>,
    pub plan: Option<String>,
}

pub enum SignInEvent {
    /// The page to open, and the code the person types there.
    Page {
        url: String,
        code: Option<String>,
    },
    Done(SignInState),
    Failed,
}

/// A sign in, or a question about it, that runs. Dropping it ends its processes and leaves the
/// browser; it blocks for that.
pub struct SignIn {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl SignIn {
    /// Signs the person in: the agent opens the browser, or gives a page to open.
    pub fn start(command: AgentCommand, folder: PathBuf) -> Result<(Self, Receiver<SignInEvent>)> {
        Self::spawn(command, folder, Task::SignIn)
    }

    /// Asks who is signed in, without signing in.
    pub fn ask(command: AgentCommand, folder: PathBuf) -> Result<(Self, Receiver<SignInEvent>)> {
        Self::spawn(command, folder, |_| Task::State)
    }

    /// Runs on a thread of its own, so that no caller waits for the agent.
    fn spawn(
        command: AgentCommand,
        folder: PathBuf,
        task: fn(Sender<SignInEvent>) -> Task,
    ) -> Result<(Self, Receiver<SignInEvent>)> {
        let (events, received) = mpsc::channel();
        let (stop, stopped) = oneshot::channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let thread = thread::Builder::new()
            .name("sign-in".to_owned())
            .spawn(move || {
                runtime.block_on(async {
                    let ended = run(command, &folder, task(events.clone()), stopped).await;
                    let _ = events.send(ended.map_or(SignInEvent::Failed, SignInEvent::Done));
                });
            })?;

        let sign_in = Self {
            stop: Some(stop),
            thread: Some(thread),
        };
        Ok((sign_in, received))
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum Task {
    State,
    SignIn(Sender<SignInEvent>),
}

/// None when the agent did not get there: it failed, took too long or was stopped.
async fn run(
    command: AgentCommand,
    folder: &Path,
    task: Task,
    stopped: oneshot::Receiver<()>,
) -> Option<SignInState> {
    prepare_folder(&command, folder).await.ok()?;
    let is_claude_code = matches!(command, AgentCommand::ClaudeCode { .. });
    let launch = match command {
        AgentCommand::ClaudeCode { program, arguments } => {
            let what: &[&str] = match task {
                Task::State => &["--cli", "auth", "status"],
                Task::SignIn(_) => &["--cli", "auth", "login", "--claudeai"],
            };
            launch(program)
                .await
                .args(arguments)
                .args(what.iter().copied())
        }
        AgentCommand::Codex { program } => launch(program).await,
        AgentCommand::Muse { program } => launch(program)
            .await
            .arg("acp")
            .env("MUSE_EXPERIMENTAL_ACP", "on"),
        AgentCommand::Outside {
            program, arguments, ..
        } => launch(program).await.args(arguments),
    };
    let mut process = spawn(&launch, folder).ok()?;
    // Gone from the handle once the process is waited for.
    let group = process.id()?;
    let limit = match task {
        Task::State => STATE_TIMEOUT,
        Task::SignIn(_) => SIGN_IN_TIMEOUT,
    };

    let work = async {
        if is_claude_code {
            claude(&mut process, folder, &launch, task).await
        } else {
            over_acp(&mut process, task).await
        }
    };
    let state = tokio::select! {
        state = tokio::time::timeout(limit, work) => state.ok().flatten(),
        _ = stopped => None,
    };

    stop_all_but_the_browser(group).await;
    let _ = process.kill().await;

    state
}

fn spawn(launch: &AcpAgentConfig, folder: &Path) -> std::io::Result<Child> {
    let mut command = Command::new(launch.command());
    command
        .args(launch.arguments())
        .envs(launch.environment())
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // It can hold the address of the account and links that sign in.
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    command.spawn()
}

/// What `claude auth status` prints, of which only this is read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeStatus {
    logged_in: bool,
    email: Option<String>,
    subscription_type: Option<String>,
}

async fn claude(
    process: &mut Child,
    folder: &Path,
    launch: &AcpAgentConfig,
    task: Task,
) -> Option<SignInState> {
    // Kept open: the sign in waits on it, and `wait` would close it.
    let _input = process.stdin.take();
    if matches!(task, Task::State) {
        return claude_answer(process).await;
    }

    // Only drained: a browser that keeps the output open must not hold up the end.
    let mut output = process.stdout.take()?;
    tokio::spawn(async move { tokio::io::copy(&mut output, &mut tokio::io::sink()).await });
    if !process.wait().await.ok()?.success() {
        return None;
    }

    // The same command line, with "status" for what follows "auth".
    let mut arguments = launch.arguments().to_vec();
    arguments.truncate(arguments.len() - 2);
    arguments.push("status".to_owned());
    let status = arguments
        .into_iter()
        .fold(AcpAgentConfig::new(launch.command()), AcpAgentConfig::arg)
        .envs(launch.environment().clone());
    let mut status = spawn(&status, folder).ok()?;

    Some(claude_answer(&mut status).await.unwrap_or_default())
}

/// What `auth status` answers. It exits with an error when nobody is signed in, and still says so.
async fn claude_answer(process: &mut Child) -> Option<SignInState> {
    let mut printed = Vec::new();
    let mut output = process.stdout.take()?.take(MAX_OUTPUT_BYTES);
    output.read_to_end(&mut printed).await.ok()?;

    claude_state(&printed)
}

fn claude_state(printed: &[u8]) -> Option<SignInState> {
    let status: ClaudeStatus = serde_json::from_slice(printed).ok()?;

    Some(if status.logged_in {
        SignInState::SignedIn(Account {
            address: status.email.and_then(shown),
            plan: status.subscription_type.and_then(shown),
        })
    } else {
        SignInState::SignedOut
    })
}

async fn over_acp(process: &mut Child, task: Task) -> Option<SignInState> {
    let input = process.stdin.take()?;
    let output = process.stdout.take()?.take(MAX_OUTPUT_BYTES);
    let outgoing = futures_util::sink::unfold(input, |mut input, line: String| async move {
        input.write_all(line.as_bytes()).await?;
        input.write_all(b"\n").await?;
        input.flush().await?;
        Ok::<_, std::io::Error>(input)
    });
    let incoming =
        futures_util::stream::unfold(BufReader::new(output).lines(), |mut lines| async move {
            lines
                .next_line()
                .await
                .transpose()
                .map(|line| (line, lines))
        });
    let pages = match &task {
        Task::State => None,
        Task::SignIn(events) => Some(events.clone()),
    };

    Client
        .v1()
        .on_receive_request(
            async move |request: CreateElicitationRequest, responder, _connection| {
                let page = page_of(&request);
                let action = match (&pages, page) {
                    (Some(pages), Some(page)) => {
                        let _ = pages.send(page);
                        ElicitationAction::Accept(ElicitationAcceptAction::new())
                    }
                    _ => ElicitationAction::Decline,
                };
                responder.respond(CreateElicitationResponse::new(action))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_close(async |_connection| Err(Error::internal_error()))
        .connect_with(
            Lines::new(outgoing, incoming),
            async |connection: ConnectionTo<AcpRole>| {
                // Without this Muse does not offer a page to sign in on.
                let pages = ElicitationCapabilities::new().url(ElicitationUrlCapabilities::new());
                let initialize = InitializeRequest::new(ProtocolVersion::V1)
                    .client_capabilities(ClientCapabilities::new().elicitation(pages));
                let initialized = connection.send_request(initialize).block_task().await?;
                let names_account = initialized.agent_capabilities.auth.status.is_some();
                let offers = |wanted: &str| {
                    initialized
                        .auth_methods
                        .iter()
                        .any(|method| method.id().0.as_ref() == wanted)
                };

                if let Task::SignIn(_) = task {
                    let method = BROWSER_SIGN_INS
                        .into_iter()
                        .find(|method| offers(method))
                        .ok_or_else(Error::method_not_found)?;
                    let request = AuthenticateRequest::new(method);
                    connection.send_request(request).block_task().await?;
                } else if !names_account {
                    // Grok offers its saved sign in only while it has one.
                    return Ok(if offers(SAVED_SIGN_IN) {
                        SignInState::SignedIn(Account::default())
                    } else if offers("grok.com") {
                        SignInState::SignedOut
                    } else {
                        SignInState::Unknown
                    });
                }

                if !names_account {
                    return Ok(SignInState::SignedIn(Account::default()));
                }
                let request = AuthStatusRequest::new();
                let status = connection.send_request(request).block_task().await?;
                Ok(account_state(status))
            },
        )
        .await
        .ok()
}

fn account_state(status: AuthStatusResponse) -> SignInState {
    match status.state {
        AuthState::Authenticated => {
            let account = status
                .accounts
                .into_iter()
                .find(|account| account.active != Some(false));
            SignInState::SignedIn(account.map_or_else(Account::default, |account| Account {
                address: account.email.and_then(shown),
                plan: shown(account.label),
            }))
        }
        AuthState::Unauthenticated => SignInState::SignedOut,
        _ => SignInState::Unknown,
    }
}

/// A text of an agent that fits one line of the settings.
fn shown(text: String) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_ACCOUNT_CHARS)
        .collect();

    (!text.trim().is_empty()).then_some(text)
}

/// Only a web page over HTTPS is opened: an agent must not make the app open a file or a program.
fn page_of(request: &CreateElicitationRequest) -> Option<SignInEvent> {
    let ElicitationMode::Url(page) = &request.mode else {
        return None;
    };
    let url = &page.url;
    let is_web_page = url.starts_with("https://")
        && url.len() <= MAX_URL_CHARS
        && url.chars().all(|character| character.is_ascii_graphic());

    is_web_page.then(|| SignInEvent::Page {
        url: url.clone(),
        code: code_of(url),
    })
}

fn code_of(url: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    let code = query.split('&').find_map(|pair| {
        pair.strip_prefix("code=")
            .or_else(|| pair.strip_prefix("user_code="))
    })?;
    let is_code = !code.is_empty()
        && code.len() <= MAX_CODE_CHARS
        && code
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-');

    is_code.then(|| code.to_owned())
}

/// The adapters start more programs, which outlive the first one, so the whole group is ended.
/// A browser that was not open yet is in it too: it and what it started have to stay.
#[cfg(unix)]
async fn stop_all_but_the_browser(group: u32) {
    let listed = Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=,ppid=,pgid=,args="])
        .output()
        .await;
    let Ok(listed) = listed else {
        tracing::warn!("cannot list the processes of a sign in");
        return;
    };
    let ended = of_the_sign_in(&String::from_utf8_lossy(&listed.stdout), group);
    if !ended.is_empty() {
        let _ = Command::new("kill")
            .arg("-KILL")
            .args(ended)
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

#[cfg(windows)]
async fn stop_all_but_the_browser(process_id: u32) {
    // Windows starts a browser outside the tree of the program that asked for it.
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &process_id.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// The processes of the group, but those that have the address of a page among their arguments,
/// as a browser and its opener do, and what those started.
#[cfg(unix)]
fn of_the_sign_in(listed: &str, group: u32) -> Vec<String> {
    let mut members = Vec::new();
    for line in listed.lines() {
        let mut fields = line.split_whitespace();
        let (Some(process_id), Some(parent_id), Some(group_id)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if group_id.parse() == Ok(group) {
            let is_browser = fields.any(|argument| argument.contains("://"));
            members.push((process_id, parent_id, is_browser));
        }
    }
    let mut spared: Vec<&str> = members
        .iter()
        .filter(|(_, _, is_browser)| *is_browser)
        .map(|(process_id, _, _)| *process_id)
        .collect();
    let mut at = 0;
    while at < spared.len() {
        let parent = spared[at];
        for (process_id, parent_id, _) in &members {
            if *parent_id == parent && !spared.contains(process_id) {
                spared.push(process_id);
            }
        }
        at += 1;
    }

    members
        .iter()
        .filter(|(process_id, _, _)| !spared.contains(process_id))
        .map(|(process_id, _, _)| (*process_id).to_owned())
        .collect()
}
