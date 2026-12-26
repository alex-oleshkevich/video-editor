use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthStatusUpdateNotification, CancelNotification, ContentBlock, EnvVariable, ErrorCode,
    ImageContent, InitializeRequest, McpServer, McpServerStdio, NewSessionRequest,
    PermissionOptionKind, PromptRequest, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionId, SessionNotification,
    SessionUpdate, StopReason, TextContent,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent as AcpRole, Client, Error};
use anyhow::Result;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc as commands, oneshot};

use crate::models::micro_from_text;
use crate::tools::{
    ADDRESS_VARIABLE, SERVER_NAME, TOKEN_VARIABLE, TOOLS_ARGUMENT, ToolServer, base64,
};
use crate::{AgentCommand, AgentEvent, AgentFailure, Message, PermissionRequest, TurnEnd};

enum Command {
    Prompt(Message),
    Cancel,
}

/// A running agent. Dropping it ends the process.
pub struct Agent {
    commands: commands::UnboundedSender<Command>,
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
    ) -> Result<(Self, Receiver<AgentEvent>)> {
        let (events, received) = mpsc::channel();
        let (commands, queue) = commands::unbounded_channel();
        let (stop, stopped) = oneshot::channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;

        let thread = thread::Builder::new()
            .name("agent".to_owned())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        result = session(command, folder, tools_program, queue, events.clone()) => {
                            if let Err(error) = result {
                                let failure = failure(&error);
                                // The error text can hold the output of the agent: never log it.
                                tracing::warn!(?failure, "the agent stopped");
                                let _ = events.send(AgentEvent::Stopped(failure));
                            }
                        }
                        _ = stopped => {}
                    }
                });
                // A blocking task may still wait for a reply of the app.
                runtime.shutdown_background();
            })?;

        let agent = Self {
            commands,
            stop: Some(stop),
            thread: Some(thread),
        };
        Ok((agent, received))
    }

    pub fn send(&self, message: Message) {
        let _ = self.commands.send(Command::Prompt(message));
    }

    pub fn cancel(&self) {
        let _ = self.commands.send(Command::Cancel);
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
                "settings": { "disableAllHooks": true, "autoMemoryEnabled": false },
            }
        }
    });

    meta.as_object().cloned().unwrap_or_default()
}

/// Returns only with an error: when the process ends or cannot start.
async fn session(
    command: AgentCommand,
    folder: PathBuf,
    tools_program: PathBuf,
    mut queue: commands::UnboundedReceiver<Command>,
    events: Sender<AgentEvent>,
) -> Result<(), Error> {
    let server = ToolServer::start(events.clone())
        .await
        .map_err(|error| Error::internal_error().data(error.to_string()))?;
    let tools = McpServerStdio::new(SERVER_NAME, tools_program)
        .args(vec![TOOLS_ARGUMENT.to_owned()])
        .env(vec![
            EnvVariable::new(ADDRESS_VARIABLE, server.address),
            EnvVariable::new(TOKEN_VARIABLE, server.token),
        ]);
    let process = AcpAgent::new(AcpAgentConfig::new(command.program).args(command.arguments));

    let updates = events.clone();
    let accounts = events.clone();
    let permissions = events.clone();
    Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _connection| {
                forward(notification.update, &updates);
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
                // Waiting here would hold back every other message of the agent.
                connection.spawn(async move { responder.respond(ask(request, events).await) })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_close(async |_connection| Err(Error::internal_error()))
        .connect_with(process, async |connection: ConnectionTo<AcpRole>| {
            let initialized = connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            let takes_images = initialized.agent_capabilities.prompt_capabilities.image;

            let request = NewSessionRequest::new(folder)
                .mcp_servers(vec![McpServer::Stdio(tools)])
                .meta(claude_options());
            let session_id = connection
                .send_request(request)
                .block_task()
                .await?
                .session_id;

            let mut waiting = VecDeque::new();
            loop {
                let message = match waiting.pop_front() {
                    Some(message) => message,
                    None => match queue.recv().await {
                        Some(Command::Prompt(message)) => message,
                        Some(Command::Cancel) => continue,
                        None => std::future::pending().await,
                    },
                };

                let prompt = prompt(session_id.clone(), message, takes_images);
                let turn = connection.send_request(prompt).block_task();
                tokio::pin!(turn);
                let response = loop {
                    tokio::select! {
                        response = &mut turn => break response,
                        Some(command) = queue.recv() => match command {
                            Command::Prompt(message) => waiting.push_back(message),
                            Command::Cancel => {
                                waiting.clear();
                                let cancel = CancelNotification::new(session_id.clone());
                                connection.send_notification(cancel)?;
                            }
                        },
                    }
                };

                let end = match response {
                    Ok(response) => turn_end(response.stop_reason),
                    Err(error) if error.code == ErrorCode::AuthRequired => return Err(error),
                    Err(_) => TurnEnd::Failed,
                };
                let _ = events.send(AgentEvent::TurnEnded(end));
            }
        })
        .await
}

fn has_plan(status: &AuthStatusUpdateNotification) -> bool {
    status
        .accounts
        .iter()
        .filter(|account| account.active == Some(true))
        .filter_map(|account| account.meta.as_ref()?.get("claudeCode")?.get("plan"))
        .any(|plan| !plan.is_null())
}

fn turn_end(reason: StopReason) -> TurnEnd {
    match reason {
        StopReason::EndTurn => TurnEnd::Done,
        StopReason::Cancelled => TurnEnd::Cancelled,
        _ => TurnEnd::Failed,
    }
}

fn prompt(session_id: SessionId, message: Message, takes_images: bool) -> PromptRequest {
    let mut blocks = vec![
        ContentBlock::Text(TextContent::new(message.view)),
        ContentBlock::Text(TextContent::new(message.text)),
    ];
    if let Some(png) = message.frame_png.filter(|_| takes_images) {
        blocks.push(ContentBlock::Image(ImageContent::new(
            base64(&png),
            "image/png",
        )));
    }

    PromptRequest::new(session_id, blocks)
}

fn forward(update: SessionUpdate, events: &Sender<AgentEvent>) {
    let event = match update {
        SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
            ContentBlock::Text(content) => AgentEvent::Text(content.text),
            _ => return,
        },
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

async fn ask(
    request: RequestPermissionRequest,
    events: Sender<AgentEvent>,
) -> RequestPermissionResponse {
    let (reply, answer) = mpsc::channel();
    let title = request.tool_call.fields.title.unwrap_or_default();
    let _ = events.send(AgentEvent::Permission(PermissionRequest { title, reply }));
    let is_allowed = tokio::task::spawn_blocking(move || answer.recv().unwrap_or(false))
        .await
        .unwrap_or(false);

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
