use std::collections::HashMap;
use std::ffi::OsString;

use editor_agent::{AgentCommand, login_path};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, ElementId, FontWeight, Global, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div, prelude::*, px,
};
use gpui_component::ActiveTheme;
use gpui_component::input::Input;

use super::sign_in::{self, signs_in};
use super::{AgentKind, Settings, SettingsView, page_title};
use crate::language::{Language, tr};
use crate::parts::{field_ring, icon, plain_button, primary_button, switch};
use crate::theme;

pub const KINDS: [AgentKind; 11] = [
    AgentKind::BuiltIn,
    AgentKind::ClaudeCode,
    AgentKind::Codex,
    AgentKind::Gemini,
    AgentKind::OpenCode,
    AgentKind::Goose,
    AgentKind::Cursor,
    AgentKind::Antigravity,
    AgentKind::Grok,
    AgentKind::Muse,
    AgentKind::Other,
];
/// The padding of an agent card.
const INDENT: f32 = 16.0;
const NODE_DOWNLOAD: &str = "https://nodejs.org/en/download";

/// How to get an outside agent and sign in to it, from the documentation of its maker.
pub struct Setup {
    pub program: &'static str,
    windows_extension: &'static str,
    /// What starts its ACP mode, for an agent that starts as any outside one.
    pub arguments: &'static str,
    unix_install: &'static str,
    windows_install: &'static str,
    /// None where the app signs in by itself.
    sign_in: Option<&'static str>,
}

impl Setup {
    /// Windows starts a script only by its full file name.
    pub fn program_file(&self) -> String {
        let extension = if cfg!(windows) {
            self.windows_extension
        } else {
            ""
        };

        format!("{}{extension}", self.program)
    }
}

impl AgentKind {
    pub fn setup(self) -> Option<Setup> {
        let setup =
            |program, windows_extension, arguments, installs: [&'static str; 2], sign_in| {
                Some(Setup {
                    program,
                    windows_extension,
                    arguments,
                    unix_install: installs[0],
                    windows_install: installs[1],
                    sign_in,
                })
            };
        match self {
            Self::BuiltIn | Self::Other => None,
            Self::ClaudeCode => setup(
                "claude",
                ".exe",
                "",
                [
                    "curl -fsSL https://claude.ai/install.sh | bash",
                    "irm https://claude.ai/install.ps1 | iex",
                ],
                None,
            ),
            Self::Codex => setup(
                "codex-acp",
                ".cmd",
                "",
                ["npm install -g @agentclientprotocol/codex-acp"; 2],
                None,
            ),
            Self::Gemini => setup(
                "gemini",
                ".cmd",
                "--acp",
                ["npm install -g @google/gemini-cli"; 2],
                Some("gemini"),
            ),
            Self::OpenCode => setup(
                "opencode",
                ".cmd",
                "acp",
                ["npm install -g @opencode/cli"; 2],
                Some("opencode auth login"),
            ),
            Self::Goose => setup(
                "goose",
                ".exe",
                "acp",
                [
                    "curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash",
                    "Invoke-WebRequest -Uri \"https://raw.githubusercontent.com/aaif-goose/goose/main/download_cli.ps1\" -OutFile \"download_cli.ps1\"; .\\download_cli.ps1",
                ],
                Some("goose configure"),
            ),
            Self::Cursor => setup(
                "cursor-agent",
                ".cmd",
                "acp",
                [
                    "curl https://cursor.com/install -fsS | bash",
                    "irm 'https://cursor.com/install?win32=true' | iex",
                ],
                Some("cursor-agent login"),
            ),
            Self::Antigravity => setup(
                "agy",
                ".exe",
                "acp",
                [
                    "curl -fsSL https://antigravity.google/cli/install.sh | bash",
                    "irm https://antigravity.google/cli/install.ps1 | iex",
                ],
                None,
            ),
            Self::Grok => setup(
                "grok",
                ".exe",
                "agent stdio",
                [
                    "curl -fsSL https://x.ai/cli/install.sh | bash",
                    "irm https://x.ai/cli/install.ps1 | iex",
                ],
                None,
            ),
            Self::Muse => setup(
                "muse",
                ".exe",
                "",
                [
                    "curl -fsSL https://dev.meta.ai/install.sh | bash",
                    "irm https://dev.meta.ai/install.ps1 | iex",
                ],
                None,
            ),
        }
    }
}

/// How the last start of an agent ended, while the app runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LastStart {
    Worked { is_on_subscription: bool },
    SignInNeeded,
    NotFound,
}

#[derive(Default)]
pub struct AgentStarts(pub HashMap<AgentCommand, LastStart>);

impl Global for AgentStarts {}

pub fn last_start(kind: AgentKind, cx: &App) -> Option<LastStart> {
    let agent = &cx.global::<Settings>().agent;
    let command = agent.command_of(kind)?;
    let seen = cx
        .try_global::<AgentStarts>()
        .and_then(|starts| starts.0.get(&command).copied());

    seen.or_else(|| {
        agent
            .signed_out
            .contains(&kind)
            .then_some(LastStart::SignInNeeded)
    })
}

/// Takes what a start said, or None to forget it. That an agent needs a sign in is also kept over
/// a restart: the app does not start an agent just to learn it again.
pub fn record_start(command: &AgentCommand, start: Option<LastStart>, cx: &mut App) {
    let starts = &mut cx.default_global::<AgentStarts>().0;
    match start {
        Some(start) => starts.insert(command.clone(), start),
        None => starts.remove(command),
    };
    // A program that is not there says nothing about the sign in.
    if start == Some(LastStart::NotFound) {
        return;
    }

    let agent = &cx.global::<Settings>().agent;
    // An own command can be rewritten, so what the old one said does not stay with it.
    let kinds: Vec<AgentKind> = KINDS
        .into_iter()
        .filter(|&kind| {
            kind != AgentKind::Other && agent.command_of(kind).as_ref() == Some(command)
        })
        .collect();
    let is_signed_out = start == Some(LastStart::SignInNeeded);
    Settings::change(
        |settings| {
            for kind in kinds {
                if is_signed_out {
                    settings.agent.signed_out.insert(kind);
                } else {
                    settings.agent.signed_out.remove(&kind);
                }
            }
        },
        cx,
    );
}

/// What a look through the PATH found.
pub struct Found {
    agents: Vec<AgentKind>,
    /// Claude Code is here, but not the Node.js its adapter runs on.
    lacks_node: bool,
}

impl Found {
    /// Reads the folders of the PATH: not for the UI thread.
    fn look() -> Self {
        let has_node = find_program("npx");
        let has_claude = find_program("claude");
        let agents = KINDS
            .into_iter()
            .filter(|kind| {
                kind.setup()
                    .is_some_and(|setup| find_program(setup.program))
                    && (*kind != AgentKind::ClaudeCode || has_node)
            })
            .collect();

        Self {
            agents,
            lacks_node: has_claude && !has_node,
        }
    }

    fn remember(&self, cx: &mut App) {
        let agent = &mut cx.global_mut::<Settings>().agent;
        agent.installed = self.default_agent();
        agent.found.clone_from(&self.agents);
    }

    /// For a person who has not picked an agent.
    fn default_agent(&self) -> AgentKind {
        [AgentKind::ClaudeCode, AgentKind::Codex]
            .into_iter()
            .find(|kind| self.agents.contains(kind))
            .unwrap_or(AgentKind::BuiltIn)
    }
}

pub fn find_installed_agent(cx: &mut App) {
    cx.spawn(async move |cx| {
        let found = cx.background_spawn(async { Found::look() }).await;
        cx.update(|cx| found.remember(cx));
    })
    .detach();
}

pub fn look_for_programs(cx: &mut Context<SettingsView>) {
    cx.spawn(async move |view, cx| {
        let found = cx.background_spawn(async { Found::look() }).await;
        let _ = view.update(cx, |view, cx| {
            found.remember(cx);
            for &kind in &found.agents {
                sign_in::check(kind, cx);
            }
            view.found = Some(found);
            cx.notify();
        });
    })
    .detach();
}

/// The choice that leaves the model to the agent.
pub fn own_model_label(kind: AgentKind) -> String {
    // A product's name fits "as in"; a person's own command has no such name.
    match (kind, Language::current()) {
        (AgentKind::Other, _) => tr("The agent's own", "Как у агента").to_owned(),
        (_, Language::English) => format!("As in {}", kind.name()),
        (_, Language::Russian) => format!("Как в {}", kind.name()),
    }
}

fn find_program(program: &str) -> bool {
    let extensions: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    let shell_path = login_path().map(OsString::from);
    let Some(path) = shell_path.or_else(|| std::env::var_os("PATH")) else {
        return false;
    };

    std::env::split_paths(&path).any(|folder| {
        extensions
            .iter()
            .any(|extension| folder.join(format!("{program}{extension}")).is_file())
    })
}

/// A recessed box of one line, for a field or a command.
pub fn inset() -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(8.0))
        .bg(theme::background())
}

pub fn gray_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();

    plain_button(id, label.clone())
        .h(px(28.0))
        .px(px(12.0))
        .justify_center()
        .bg(theme::track())
        .hover(|style| style.opacity(0.85))
        .font_weight(FontWeight::MEDIUM)
        .child(label)
}

/// The part of a card under its row.
fn under_row() -> Div {
    div()
        .ml(px(INDENT))
        .pr(px(12.0))
        .border_t_1()
        .border_color(theme::line())
}

impl SettingsView {
    pub(super) fn agent_page(&self, cx: &mut Context<Self>) -> Div {
        let current = cx.global::<Settings>().agent.kind();
        let is_found = |kind: &AgentKind| {
            self.found
                .as_ref()
                .is_some_and(|found| found.agents.contains(kind))
        };
        // Claude Code and Codex always stand in the list; the others once they are here.
        let is_listed = |kind: &AgentKind| {
            matches!(
                kind,
                AgentKind::BuiltIn | AgentKind::ClaudeCode | AgentKind::Codex | AgentKind::Other
            ) || *kind == current
                || is_found(kind)
        };
        let (listed, missing): (Vec<_>, Vec<_>) = KINDS.into_iter().partition(is_listed);
        let limits = self.limits_note(&listed);
        let rows: Vec<AnyElement> = listed
            .into_iter()
            .map(|kind| self.agent_row(kind, cx))
            .collect();
        let missing = self
            .found
            .is_some()
            .then_some(missing)
            .filter(|missing| !missing.is_empty());
        let can_add = missing.map(|missing| {
            let rows: Vec<AnyElement> = missing
                .into_iter()
                .map(|kind| self.missing_row(kind, cx))
                .collect();

            div()
                .child(
                    page_title(tr("Can be added", "Можно добавить"))
                        .mt(px(22.0))
                        .mb(px(2.0)),
                )
                .child(div().mx(px(-16.0)).children(rows))
        });

        div()
            .child(page_title(tr("Providers", "Провайдеры")).mb(px(6.0)))
            .child(
                div()
                    .mx(px(-16.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .children(rows),
            )
            .children(limits)
            // Creating needs this key whatever agent edits.
            .child(div().mt(px(16.0)).pr(px(12.0)).child(self.key.clone()))
            .children(can_add)
            .child(self.questions_switch(cx))
    }

    fn questions_switch(&self, cx: &mut Context<Self>) -> Div {
        let is_on = !cx.global::<Settings>().skips_questions;
        let label = tr("Ask for permission", "Спрашивать разрешения");

        div()
            .mt(px(32.0))
            // As far right as the rows above, which reach past the page.
            .mr(px(-16.0))
            .pr(px(12.0))
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(12.0))
            .child(label)
            .child(
                switch("asks-permission", label, is_on).on_click(cx.listener(
                    move |_, _, _, cx| {
                        Settings::change(|settings| settings.skips_questions = is_on, cx);
                        cx.notify();
                    },
                )),
            )
    }

    /// Said once for all the listed agents whose tools the editor cannot limit.
    fn limits_note(&self, listed: &[AgentKind]) -> Option<Div> {
        let unlimited: Vec<&str> = listed
            .iter()
            .filter(|kind| {
                matches!(
                    kind,
                    AgentKind::Gemini
                        | AgentKind::OpenCode
                        | AgentKind::Goose
                        | AgentKind::Cursor
                        | AgentKind::Antigravity
                        | AgentKind::Grok
                        | AgentKind::Muse
                )
            })
            .map(|kind| kind.name())
            .collect();
        if unlimited.is_empty() {
            return None;
        }
        let names = unlimited.join(", ");
        let note = match Language::current() {
            Language::English => format!(
                "The editor cannot limit the tools of {names}: such an agent may read files and run commands from its own settings. Use it only if you trust it."
            ),
            Language::Russian => format!(
                "Редактор не может ограничить инструменты агентов {names}: такой агент может читать файлы и запускать команды из своих настроек. Используйте его, только если доверяете ему."
            ),
        };

        Some(
            div()
                .mt(px(8.0))
                .flex()
                .gap(px(8.0))
                .line_height(px(18.0))
                .text_color(theme::muted())
                .child(icon("warning", px(16.0), theme::text()))
                .child(div().flex_1().min_w_0().child(note)),
        )
    }

    fn agent_row(&self, kind: AgentKind, cx: &mut Context<Self>) -> AnyElement {
        let name = kind.provider_name();
        let note = self.note(kind, cx);
        let is_found = self
            .found
            .as_ref()
            .is_some_and(|found| found.agents.contains(&kind));
        let setup = self.setup_of(kind, cx).map(|_| {
            let label = if self.open_setup == Some(kind) {
                tr("Hide", "Свернуть")
            } else if last_start(kind, cx) == Some(LastStart::SignInNeeded) {
                tr("How to sign in", "Как войти")
            } else {
                tr("How to install", "Как установить")
            };

            gray_button(("agent-setup", kind as usize), label)
                .on_click(cx.listener(move |view, _, _, cx| view.toggle_setup(kind, cx)))
                .into_any_element()
        });
        let (note, action, page) = if is_found && signs_in(kind) {
            let shown = self.sign_in_shown(kind, note, cx);
            (shown.note, shown.action, shown.page)
        } else {
            (note.into_any_element(), setup, None)
        };
        let text = div()
            .flex_1()
            .min_w_0()
            .child(div().text_size(px(12.0)).line_height(px(20.0)).child(name))
            .child(
                div()
                    .mt(px(2.0))
                    .line_height(px(18.0))
                    .text_color(theme::muted())
                    .child(note),
            );

        div()
            .child(
                div()
                    .h(px(64.0))
                    .pl(px(INDENT))
                    .pr(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(text)
                    .children(action),
            )
            .children(page.map(|page| div().pl(px(INDENT)).pr(px(12.0)).pb(px(16.0)).child(page)))
            .children(
                self.setup_panel(kind, cx)
                    .map(|panel| div().pl(px(INDENT)).pr(px(12.0)).pb(px(16.0)).child(panel)),
            )
            .children((kind == AgentKind::Other).then(|| self.command_field()))
            .into_any_element()
    }

    fn command_field(&self) -> Div {
        let label = tr("Agent command", "Команда агента");
        let command = Input::new(&self.command)
            .appearance(false)
            .px_0()
            .aria_label(label);

        under_row().py(px(12.0)).flex().child(
            inset()
                .child(command)
                .relative()
                .child(field_ring(&self.command, 8.0)),
        )
    }

    fn missing_row(&self, kind: AgentKind, cx: &mut Context<Self>) -> AnyElement {
        let is_open = self.open_setup == Some(kind);
        let label = if is_open {
            tr("Hide", "Свернуть")
        } else {
            tr("How to install", "Как установить")
        };
        let toggle = gray_button(("agent-setup", kind as usize), label)
            .on_click(cx.listener(move |view, _, _, cx| view.toggle_setup(kind, cx)));

        div()
            .rounded(px(12.0))
            .when(is_open, |card| card.bg(theme::raised()))
            .child(
                div()
                    .h(px(44.0))
                    .pl(px(INDENT))
                    .pr(px(12.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .when(!is_open, |name| name.text_color(theme::muted()))
                            .child(kind.name()),
                    )
                    .child(toggle),
            )
            .children(
                self.setup_panel(kind, cx)
                    .map(|panel| div().pl(px(INDENT)).pr(px(12.0)).pb(px(16.0)).child(panel)),
            )
            .into_any_element()
    }

    fn note(&self, kind: AgentKind, cx: &Context<Self>) -> SharedString {
        if kind == AgentKind::BuiltIn {
            return self.key.read(cx).summary().into();
        }
        let last = last_start(kind, cx);
        if kind != AgentKind::Other {
            let Some(found) = &self.found else {
                return tr("Looking for it…", "Ищу…").into();
            };
            if kind == AgentKind::ClaudeCode && found.lacks_node {
                return tr("Needs Node.js", "Нужен Node.js").into();
            }
            if !found.agents.contains(&kind) {
                return tr("Not found on this computer", "Не найден на этом компьютере").into();
            }
        }

        match last {
            Some(LastStart::Worked {
                is_on_subscription: true,
            }) => tr(
                "Ready, on your subscription",
                "Готов к работе, по вашей подписке",
            ),
            Some(LastStart::Worked { .. }) => tr("Ready to work", "Готов к работе"),
            Some(LastStart::SignInNeeded) => tr("Needs you to sign in", "Нужно войти в аккаунт"),
            Some(LastStart::NotFound) => tr(
                "Did not start: program not found",
                "Не запустился: программа не найдена",
            ),
            None if kind == AgentKind::Other => {
                tr("Any agent with ACP support", "Любой агент с поддержкой ACP")
            }
            None if self.checked == Some(kind) => tr(
                "Found. The next message shows whether it works",
                "Найден. Следующее сообщение покажет, работает ли он",
            ),
            None => tr("Found on this computer", "Найден на этом компьютере"),
        }
        .into()
    }

    /// What the person has to run for this agent, and why. None when there is nothing to do.
    fn setup_of(
        &self,
        kind: AgentKind,
        cx: &Context<Self>,
    ) -> Option<(&'static str, &'static str)> {
        let setup = kind.setup()?;
        let found = self.found.as_ref()?;
        let run_then_check = tr(
            "Run the command in a terminal, then press “Check again”",
            "Выполните команду в терминале, потом нажмите «Проверить»",
        );
        if kind == AgentKind::ClaudeCode && found.lacks_node {
            let note = tr(
                "Get Node.js from this page, then press “Check again”",
                "Установите Node.js с этой страницы, потом нажмите «Проверить»",
            );
            return Some((note, NODE_DOWNLOAD));
        }
        if !found.agents.contains(&kind) {
            let install = if cfg!(windows) {
                setup.windows_install
            } else {
                setup.unix_install
            };
            let note = if self.checked == Some(kind) {
                tr(
                    "Still not found. If you installed it just now, restart the app",
                    "Всё ещё не найден. Если только что установили, перезапустите приложение",
                )
            } else {
                run_then_check
            };
            return Some((note, install));
        }

        let command = setup.sign_in?;

        (last_start(kind, cx) == Some(LastStart::SignInNeeded)).then_some((run_then_check, command))
    }

    fn setup_panel(&self, kind: AgentKind, cx: &mut Context<Self>) -> Option<Div> {
        if self.open_setup != Some(kind) {
            return None;
        }
        let (note, command) = self.setup_of(kind, cx)?;
        let copy_label = if self.is_copied {
            tr("Copied", "Скопировано")
        } else {
            tr("Copy", "Скопировать")
        };
        let copy =
            gray_button("copy-command", copy_label).on_click(cx.listener(move |view, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(command.to_owned()));
                view.is_copied = true;
                cx.notify();
            }));
        let check = primary_button("check-again", tr("Check again", "Проверить"))
            .on_click(cx.listener(move |view, _, _, cx| view.check_again(kind, cx)));
        let code = inset()
            .id("setup-command")
            .overflow_x_scroll()
            .whitespace_nowrap()
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(11.0))
            .child(command);

        Some(
            div()
                .child(
                    div()
                        .mb(px(12.0))
                        .line_height(px(18.0))
                        .text_color(theme::muted())
                        .child(note),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(code)
                        .child(copy)
                        .child(check),
                ),
        )
    }

    fn toggle_setup(&mut self, kind: AgentKind, cx: &mut Context<Self>) {
        self.open_setup = (self.open_setup != Some(kind)).then_some(kind);
        self.is_copied = false;
        cx.notify();
    }

    /// Forgets how the last start ended and looks for the programs once more.
    fn check_again(&mut self, kind: AgentKind, cx: &mut Context<Self>) {
        let command = cx.global::<Settings>().agent.command_of(kind);
        if let Some(command) = command {
            record_start(&command, None, cx);
        }
        self.checked = Some(kind);
        look_for_programs(cx);
        cx.notify();
    }
}
