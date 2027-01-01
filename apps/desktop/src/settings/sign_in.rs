use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use editor_agent::{Account, AgentCommand, SignIn, SignInEvent, SignInState};
use gpui::{
    AnyElement, App, BorrowAppContext, ClipboardItem, Context, Div, Global, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window,
    div, px,
};
use gpui_component::ActiveTheme;

use super::agents::{gray_button, inset};
use super::{AgentKind, LastStart, Settings, SettingsView, last_start, record_start};
use crate::assistant::{agent_folder, allow_start, may_start, warn_before_start};
use crate::language::{Language, tr};
use crate::parts::{icon, primary_button, spinner};
use crate::theme;

const POLL_MILLIS: u64 = 100;
const CODE_TEXT: f32 = 16.0;

/// What is known of the sign in to each agent. It names accounts: never saved, never logged.
#[derive(Default)]
struct SignIns {
    rows: BTreeMap<AgentKind, Row>,
    finishing: Vec<SignIn>,
}

impl Global for SignIns {}

#[derive(Default)]
struct Row {
    state: SignInState,
    attempt: Option<Attempt>,
}

enum Attempt {
    /// The app asks who is signed in. `ended` is how the person's last attempt ended: the
    /// question does not hide it.
    Asking {
        run: Run,
        ended: Option<Ended>,
    },
    Running {
        run: Run,
        page: Option<Page>,
    },
    Ended(Ended),
}

#[derive(Clone, Copy)]
enum Ended {
    Cancelled,
    Failed,
}

impl Attempt {
    fn ended(&self) -> Option<Ended> {
        match self {
            Self::Asking { ended, .. } => *ended,
            Self::Running { .. } => None,
            Self::Ended(ended) => Some(*ended),
        }
    }
}

struct Run {
    process: SignIn,
    _watch: Task<()>,
}

struct Page {
    url: String,
    code: Option<String>,
}

/// What the row of an agent shows about its sign in.
pub(super) struct Shown {
    pub note: AnyElement,
    pub action: Option<AnyElement>,
    /// The code and the page, while a sign in waits for them.
    pub page: Option<Div>,
}

type Begin = fn(AgentCommand, PathBuf) -> Result<(SignIn, Receiver<SignInEvent>)>;

/// Draws the settings again when a sign in moves on.
pub(super) fn observe(cx: &mut Context<SettingsView>) -> Subscription {
    cx.observe_global::<SignIns>(|_, cx| cx.notify())
}

/// The agents the app signs in to by itself; the others show a command to run.
pub fn signs_in(kind: AgentKind) -> bool {
    matches!(
        kind,
        AgentKind::ClaudeCode
            | AgentKind::Codex
            | AgentKind::Antigravity
            | AgentKind::Grok
            | AgentKind::Muse
    )
}

/// What is known of the sign in. A start of the agent says more than an earlier question.
pub fn state_of(kind: AgentKind, cx: &App) -> SignInState {
    let asked = cx
        .try_global::<SignIns>()
        .and_then(|sign_ins| sign_ins.rows.get(&kind))
        .map_or_else(SignInState::default, |row| row.state.clone());
    match (last_start(kind, cx), asked) {
        (Some(LastStart::SignInNeeded), _) => SignInState::SignedOut,
        (Some(LastStart::Worked { .. }), SignInState::SignedOut | SignInState::Unknown) => {
            SignInState::SignedIn(Account::default())
        }
        (_, asked) => asked,
    }
}

/// Signs the person in to an agent, from the settings or from the model menu. An agent that was
/// not allowed to start is asked about first.
pub fn start(kind: AgentKind, window: &mut Window, cx: &mut App) {
    let Some(command) = cx.global::<Settings>().agent.command_of(kind) else {
        return;
    };
    if may_start(&command, cx) {
        begin(kind, cx);
        return;
    }

    let allow = move |_: &mut Window, cx: &mut App| {
        allow_start(command.clone(), cx);
        begin(kind, cx);
    };
    warn_before_start(window, cx, allow, |_| {});
}

fn begin(kind: AgentKind, cx: &mut App) {
    if is_running(kind, cx) {
        return;
    }
    let attempt = run(kind, SignIn::start, cx).map_or(Attempt::Ended(Ended::Failed), |run| {
        Attempt::Running { run, page: None }
    });
    replace(kind, Some(attempt), cx);
}

/// Asks an agent who is signed in, if it may be started without a question.
pub(super) fn check(kind: AgentKind, cx: &mut App) {
    // The others say nothing before a sign in.
    let answers = matches!(
        kind,
        AgentKind::ClaudeCode | AgentKind::Codex | AgentKind::Grok
    );
    let command = cx.global::<Settings>().agent.command_of(kind);
    let is_allowed = command.is_some_and(|command| may_start(&command, cx));
    if !answers || !is_allowed || is_running(kind, cx) {
        return;
    }
    let ended = row(kind, cx).attempt.as_ref().and_then(Attempt::ended);
    if let Some(run) = run(kind, SignIn::ask, cx) {
        replace(kind, Some(Attempt::Asking { run, ended }), cx);
    }
}

/// A start of the agent worked, so how an earlier sign in ended says nothing any more.
pub fn forget_ended(command: &AgentCommand, cx: &mut App) {
    if !cx.has_global::<SignIns>() {
        return;
    }
    cx.update_global::<SignIns, _>(|sign_ins, cx| {
        let agent = &cx.global::<Settings>().agent;
        for (kind, row) in &mut sign_ins.rows {
            if agent.command_of(*kind).as_ref() != Some(command) {
                continue;
            }
            match &mut row.attempt {
                Some(Attempt::Ended(_)) => row.attempt = None,
                Some(Attempt::Asking { ended, .. }) => *ended = None,
                _ => {}
            }
        }
    });
}

/// Ends every sign in before the app quits, and waits for it: no process of one stays.
pub fn end_all(cx: &mut App) {
    if cx.has_global::<SignIns>() {
        let mut sign_ins = std::mem::take(cx.global_mut::<SignIns>());
        for row in sign_ins.rows.values_mut() {
            if let Some(Attempt::Asking { run, .. } | Attempt::Running { run, .. }) =
                row.attempt.take()
            {
                sign_ins.finishing.push(run.process);
            }
        }
        for process in &mut sign_ins.finishing {
            process.cancel();
        }
    }
}

fn row(kind: AgentKind, cx: &mut App) -> &mut Row {
    cx.default_global::<SignIns>().rows.entry(kind).or_default()
}

fn is_running(kind: AgentKind, cx: &mut App) -> bool {
    matches!(row(kind, cx).attempt, Some(Attempt::Running { .. }))
}

fn run(kind: AgentKind, begin: Begin, cx: &mut App) -> Option<Run> {
    let command = cx.global::<Settings>().agent.command_of(kind)?;
    let folder = agent_folder(&command)?;
    let (process, events) = begin(command, folder).ok()?;

    Some(Run {
        process,
        _watch: watch(kind, events, cx),
    })
}

/// Signals the old attempt and keeps it until its process exits or the app quits.
fn replace(kind: AgentKind, attempt: Option<Attempt>, cx: &mut App) {
    let old = std::mem::replace(&mut row(kind, cx).attempt, attempt);
    if let Some(Attempt::Asking { run, .. } | Attempt::Running { run, .. }) = old {
        let mut process = run.process;
        process.cancel();
        let finishing = &mut cx.global_mut::<SignIns>().finishing;
        finishing.retain(|process| !process.is_finished());
        finishing.push(process);
    }
}

fn watch(kind: AgentKind, events: Receiver<SignInEvent>, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(POLL_MILLIS))
                .await;
            if !cx.update(|cx| hear(kind, &events, cx)) {
                return;
            }
        }
    })
}

/// Takes what the sign in said. Returns whether there is more to hear.
fn hear(kind: AgentKind, events: &Receiver<SignInEvent>, cx: &mut App) -> bool {
    let event = match events.try_recv() {
        Ok(event) => event,
        Err(TryRecvError::Empty) => return true,
        Err(TryRecvError::Disconnected) => SignInEvent::Failed,
    };
    match event {
        SignInEvent::Page {
            url,
            code,
            is_opened,
        } => {
            if !is_opened {
                open_page(&url);
            }
            if let Some(Attempt::Running { page, .. }) = &mut row(kind, cx).attempt {
                *page = Some(Page { url, code });
            }
            true
        }
        SignInEvent::LoggedIn => {
            learn(kind, SignInState::SignedIn(Account::default()), cx);
            // Nothing is left to cancel: the rest only asks who it is.
            let attempt = &mut row(kind, cx).attempt;
            *attempt = match attempt.take() {
                Some(Attempt::Running { run, .. }) => Some(Attempt::Asking { run, ended: None }),
                other => other,
            };
            true
        }
        SignInEvent::Done(state) => {
            let ended = row(kind, cx).attempt.as_ref().and_then(Attempt::ended);
            // An earlier failure says nothing once the person is signed in.
            let ended = ended.filter(|_| !matches!(state, SignInState::SignedIn(_)));
            learn(kind, state, cx);
            replace(kind, ended.map(Attempt::Ended), cx);
            false
        }
        SignInEvent::Failed => {
            let ended = match &row(kind, cx).attempt {
                Some(Attempt::Running { .. }) => Some(Ended::Failed),
                attempt => attempt.as_ref().and_then(Attempt::ended),
            };
            replace(kind, ended.map(Attempt::Ended), cx);
            false
        }
    }
}

fn learn(kind: AgentKind, state: SignInState, cx: &mut App) {
    // What a start found before is no longer true.
    if let Some(command) = cx.global::<Settings>().agent.command_of(kind) {
        match state {
            SignInState::SignedOut => record_start(&command, Some(LastStart::SignInNeeded), cx),
            SignInState::SignedIn(_) => record_start(&command, None, cx),
            SignInState::Unknown => {}
        }
    }
    row(kind, cx).state = state;
}

/// Opens a page to sign in on. Not through GPUI: on Windows and macOS it logs the whole address
/// it cannot open, and `xdg-open` prints it. This one holds a code.
fn open_page(url: &str) {
    let (program, option) = if cfg!(windows) {
        ("rundll32", Some("url.dll,FileProtocolHandler"))
    } else if cfg!(target_os = "macos") {
        ("open", None)
    } else {
        ("xdg-open", None)
    };
    let mut opener = Command::new(program);
    opener
        .args(option)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // A thread of its own: `xdg-open` can stay as long as the browser it started.
    thread::spawn(move || {
        if !opener.status().is_ok_and(|status| status.success()) {
            tracing::warn!("cannot open the page of a sign in");
        }
    });
}

fn account_note(kind: AgentKind, account: &Account) -> String {
    // Claude Code names the plan alone ("max"); Codex names it in full.
    let plan = account.plan.as_deref().map(|plan| {
        if kind != AgentKind::ClaudeCode {
            return plan.to_owned();
        }
        let mut letters = plan.chars();
        let name: String = letters
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .chain(letters)
            .collect();
        match Language::current() {
            Language::English => format!("{name} subscription"),
            Language::Russian => format!("подписка {name}"),
        }
    });
    let signed_in = tr("Signed in", "Вы вошли");
    let known: Vec<&str> = [account.address.as_deref(), plan.as_deref()]
        .into_iter()
        .flatten()
        .collect();

    if known.is_empty() {
        signed_in.to_owned()
    } else {
        format!("{signed_in}: {}", known.join(", "))
    }
}

fn line(mark: impl IntoElement, text: impl Into<SharedString>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(mark)
        .child(div().min_w_0().truncate().child(text.into()))
        .into_any_element()
}

fn warning(text: &'static str) -> AnyElement {
    line(icon("warning", px(14.0), theme::text()), text)
}

impl SettingsView {
    /// `otherwise` is the note of a found agent while nothing is known of its sign in.
    pub(super) fn sign_in_shown(
        &self,
        kind: AgentKind,
        otherwise: SharedString,
        cx: &mut Context<Self>,
    ) -> Shown {
        let state = state_of(kind, cx);
        let attempt = cx
            .try_global::<SignIns>()
            .and_then(|sign_ins| sign_ins.rows.get(&kind))
            .and_then(|row| row.attempt.as_ref());
        let waiting = |text: &'static str| line(spinner(("signing-in", kind as usize)), text);
        let is_running = matches!(attempt, Some(Attempt::Running { .. }));
        let ended = attempt.and_then(Attempt::ended);
        let page = match attempt {
            Some(Attempt::Running { page, .. }) => page.as_ref(),
            _ => None,
        };

        let note = match (attempt, ended) {
            (Some(Attempt::Running { .. }), _) => waiting(match page {
                Some(Page { code: Some(_), .. }) => tr(
                    "Open the page and enter the code there",
                    "Откройте страницу и введите там код",
                ),
                Some(_) => tr(
                    "Finish signing in on the page",
                    "Завершите вход на странице",
                ),
                None => tr("Waiting for you in the browser", "Жду входа в браузере"),
            }),
            (_, Some(Ended::Cancelled)) => warning(tr("Sign-in cancelled", "Вход отменён")),
            (_, Some(Ended::Failed)) => warning(tr("Could not sign in", "Не удалось войти")),
            (_, None) => match &state {
                SignInState::SignedIn(account) => line(
                    icon("check", px(14.0), theme::text()),
                    account_note(kind, account),
                ),
                SignInState::SignedOut => tr("Not signed in", "Не вошли").into_any_element(),
                SignInState::Unknown if attempt.is_some() => {
                    waiting(tr("Checking the sign-in…", "Проверяю вход…"))
                }
                SignInState::Unknown => otherwise.into_any_element(),
            },
        };
        let page = page.map(|page| self.page_panel(page, cx));

        let is_signed_in =
            matches!(state, SignInState::SignedIn(_)) && !is_running && ended.is_none();
        let action = if is_running {
            let cancel = gray_button(("cancel-sign-in", kind as usize), tr("Cancel", "Отмена"));
            Some(
                cancel
                    .on_click(cx.listener(move |_, _, _, cx| {
                        replace(kind, Some(Attempt::Ended(Ended::Cancelled)), cx);
                    }))
                    .into_any_element(),
            )
        } else {
            (!is_signed_in).then(|| {
                primary_button(("sign-in", kind as usize), tr("Sign in", "Войти"))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.is_copied = false;
                        start(kind, window, cx);
                    }))
                    .into_any_element()
            })
        };

        Shown { note, action, page }
    }

    fn page_panel(&self, page: &Page, cx: &Context<Self>) -> Div {
        let code = page.code.clone().map(|code| {
            let shown = inset()
                .bg(theme::raised())
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(CODE_TEXT))
                .child(SharedString::from(code.clone()));
            let label = if self.is_copied {
                tr("Copied", "Скопировано")
            } else {
                tr("Copy code", "Скопировать код")
            };
            let copy =
                gray_button("copy-code", label).on_click(cx.listener(move |view, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                    view.is_copied = true;
                    cx.notify();
                }));

            [shown.into_any_element(), copy.into_any_element()]
        });
        let url = page.url.clone();
        let open = primary_button("open-page", tr("Open the page", "Открыть страницу"))
            .on_click(cx.listener(move |_, _, _, _| open_page(&url)));

        div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .children(code.into_iter().flatten())
            .child(open)
    }
}
