use std::collections::HashMap;
use std::ffi::OsString;

use editor_agent::{AgentCommand, login_path};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, ElementId, FontWeight, Global, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Sizable, Size};

use super::{AgentKind, Settings, SettingsView, page_title, radio_row};
use crate::language::{Language, tr};
use crate::parts::{field_ring, plain_button, primary_button, switch};
use crate::theme;

const KINDS: [AgentKind; 10] = [
    AgentKind::BuiltIn,
    AgentKind::ClaudeCode,
    AgentKind::Codex,
    AgentKind::Gemini,
    AgentKind::OpenCode,
    AgentKind::Goose,
    AgentKind::Cursor,
    AgentKind::Antigravity,
    AgentKind::Grok,
    AgentKind::Other,
];
/// Where the text of a row starts: past its ring.
const INDENT: f32 = 44.0;
const MODEL_MENU_HEIGHT: f32 = 320.0;
const NODE_DOWNLOAD: &str = "https://nodejs.org/en/download";

/// How to get an outside agent and sign in to it, from the documentation of its maker.
pub struct Setup {
    pub program: &'static str,
    windows_extension: &'static str,
    /// What starts its ACP mode, for an agent that starts as any outside one.
    pub arguments: &'static str,
    unix_install: &'static str,
    windows_install: &'static str,
    sign_in: &'static str,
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
                "claude auth login",
            ),
            Self::Codex => setup(
                "codex-acp",
                ".cmd",
                "",
                ["npm install -g @agentclientprotocol/codex-acp"; 2],
                "npx -y @openai/codex login",
            ),
            Self::Gemini => setup(
                "gemini",
                ".cmd",
                "--acp",
                ["npm install -g @google/gemini-cli"; 2],
                "gemini",
            ),
            Self::OpenCode => setup(
                "opencode",
                ".cmd",
                "acp",
                ["npm install -g @opencode/cli"; 2],
                "opencode auth login",
            ),
            Self::Goose => setup(
                "goose",
                ".exe",
                "acp",
                [
                    "curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash",
                    "Invoke-WebRequest -Uri \"https://raw.githubusercontent.com/aaif-goose/goose/main/download_cli.ps1\" -OutFile \"download_cli.ps1\"; .\\download_cli.ps1",
                ],
                "goose configure",
            ),
            Self::Cursor => setup(
                "cursor-agent",
                ".cmd",
                "acp",
                [
                    "curl https://cursor.com/install -fsS | bash",
                    "irm 'https://cursor.com/install?win32=true' | iex",
                ],
                "cursor-agent login",
            ),
            Self::Antigravity => setup(
                "agy",
                ".exe",
                "acp",
                [
                    "curl -fsSL https://antigravity.google/cli/install.sh | bash",
                    "irm https://antigravity.google/cli/install.ps1 | iex",
                ],
                "agy login",
            ),
            Self::Grok => setup(
                "grok",
                ".exe",
                "agent stdio",
                [
                    "curl -fsSL https://x.ai/cli/install.sh | bash",
                    "irm https://x.ai/cli/install.ps1 | iex",
                ],
                "grok login",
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
        cx.update(|cx| cx.global_mut::<Settings>().agent.installed = found.default_agent());
    })
    .detach();
}

pub fn look_for_programs(cx: &mut Context<SettingsView>) {
    cx.spawn(async move |view, cx| {
        let found = cx.background_spawn(async { Found::look() }).await;
        let _ = view.update(cx, |view, cx| {
            cx.global_mut::<Settings>().agent.installed = found.default_agent();
            view.found = Some(found);
            cx.notify();
        });
    })
    .detach();
}

/// Only for an agent that offered a choice of models over ACP.
pub fn model_picker(kind: AgentKind, size: Size, cx: &App) -> Option<impl IntoElement> {
    let models = cx.global::<Settings>().agent.models.get(&kind)?.clone();
    if models.offered.is_empty() {
        return None;
    }
    // A product's name fits "as in"; a person's own command has no such name.
    let own = match (kind, Language::current()) {
        (AgentKind::Other, _) => tr("The agent's own", "Как у агента").to_owned(),
        (_, Language::English) => format!("As in {}", kind.name()),
        (_, Language::Russian) => format!("Как в {}", kind.name()),
    };
    let chosen = models
        .offered
        .iter()
        .find(|model| Some(&model.model_id) == models.chosen.as_ref());
    let value = chosen.map_or_else(|| own.clone(), |model| model.name.clone());
    let chosen_id = chosen.map(|model| model.model_id.clone());

    Some(
        Button::new("agent-model")
            .ghost()
            .with_size(size)
            .label(value)
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let automatic = (None, own.clone());
                let offered = models
                    .offered
                    .iter()
                    .map(|model| (Some(model.model_id.clone()), model.name.clone()));
                let menu = menu.scrollable(true).max_h(px(MODEL_MENU_HEIGHT));

                std::iter::once(automatic)
                    .chain(offered)
                    .fold(menu, |menu, (model_id, name)| {
                        let item = PopupMenuItem::new(name).checked(model_id == chosen_id);

                        menu.item(item.on_click(move |_, window, cx| {
                            choose_model(kind, model_id.clone(), cx);
                            window.refresh();
                        }))
                    })
            }),
    )
}

fn choose_model(kind: AgentKind, model_id: Option<String>, cx: &mut App) {
    Settings::change(
        |settings| settings.agent.models.entry(kind).or_default().chosen = model_id,
        cx,
    );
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
        let rows: Vec<AnyElement> = listed
            .into_iter()
            .map(|kind| self.agent_row(kind, kind == current, cx))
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
            .child(page_title(tr("Who edits", "Кто монтирует")).mb(px(6.0)))
            .child(
                div()
                    .mx(px(-16.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .children(rows),
            )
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

    fn agent_row(&self, kind: AgentKind, is_current: bool, cx: &mut Context<Self>) -> AnyElement {
        let name = match kind {
            AgentKind::Other => tr("Own command", "Своя команда"),
            _ => kind.name(),
        };
        let note = self.note(kind, cx);
        let action = self.setup_of(kind, cx).map(|_| {
            let label = if self.open_setup == Some(kind) {
                tr("Hide", "Свернуть")
            } else if self.last_start(kind, cx) == Some(LastStart::SignInNeeded) {
                tr("How to sign in", "Как войти")
            } else {
                tr("How to install", "Как установить")
            };

            gray_button(("agent-setup", kind as usize), label)
                .on_click(cx.listener(move |view, _, _, cx| view.toggle_setup(kind, cx)))
        });
        let radio = radio_row(name, format!("{name}. {note}"), is_current)
            .flex_1()
            .min_w_0()
            .h_full()
            .on_click(cx.listener(move |_, _, _, cx| {
                Settings::change(|settings| settings.agent.chosen = Some(kind), cx);
                cx.notify();
            }))
            .child(
                div()
                    .min_w_0()
                    .child(div().text_size(px(12.0)).line_height(px(20.0)).child(name))
                    .child(
                        div()
                            .mt(px(2.0))
                            .line_height(px(18.0))
                            .text_color(theme::muted())
                            .child(note),
                    ),
            );

        div()
            .rounded(px(12.0))
            .when(is_current, |card| card.bg(theme::raised()))
            .child(
                div()
                    .h(px(64.0))
                    .pl(px(16.0))
                    .pr(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(radio)
                    .children(action),
            )
            .children(
                self.setup_panel(kind, cx)
                    .map(|panel| div().pl(px(INDENT)).pr(px(12.0)).pb(px(16.0)).child(panel)),
            )
            .children(is_current.then(|| self.chosen_part(kind, cx)).flatten())
            .into_any_element()
    }

    fn chosen_part(&self, kind: AgentKind, cx: &mut Context<Self>) -> Option<Div> {
        match kind {
            AgentKind::BuiltIn => None,
            AgentKind::Other => {
                let label = tr("Agent command", "Команда агента");
                let command = Input::new(&self.command)
                    .appearance(false)
                    .px_0()
                    .aria_label(label);

                let field = under_row().py(px(12.0)).flex().child(
                    inset()
                        .child(command)
                        .relative()
                        .child(field_ring(&self.command, 8.0)),
                );

                Some(div().child(field).children(self.model_row(kind, cx)))
            }
            AgentKind::ClaudeCode | AgentKind::Codex => self.model_row(kind, cx),
            AgentKind::Gemini
            | AgentKind::OpenCode
            | AgentKind::Goose
            | AgentKind::Cursor
            | AgentKind::Antigravity
            | AgentKind::Grok => {
                let limits = tr(
                    "The editor cannot limit the tools of this agent: it may read files and run commands from its own settings. Use it only if you trust it.",
                    "Редактор не может ограничить инструменты этого агента: он может читать файлы и запускать команды из своих настроек. Используйте его, только если доверяете ему.",
                );
                let note = under_row()
                    .py(px(12.0))
                    .text_color(theme::muted())
                    .child(limits);

                Some(div().child(note).children(self.model_row(kind, cx)))
            }
        }
    }

    fn model_row(&self, kind: AgentKind, cx: &mut Context<Self>) -> Option<Div> {
        let trigger = model_picker(kind, Size::default(), cx)?;

        Some(
            under_row()
                .h(px(48.0))
                .flex()
                .items_center()
                .justify_between()
                .child(tr("Model", "Модель"))
                .child(trigger),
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

    fn last_start(&self, kind: AgentKind, cx: &Context<Self>) -> Option<LastStart> {
        let mut agent = cx.global::<Settings>().agent.clone();
        agent.chosen = Some(kind);
        let command = agent.command()?;

        cx.try_global::<AgentStarts>()?.0.get(&command).copied()
    }

    fn note(&self, kind: AgentKind, cx: &Context<Self>) -> SharedString {
        if kind == AgentKind::BuiltIn {
            return self.key.read(cx).summary().into();
        }
        let last = self.last_start(kind, cx);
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

        (self.last_start(kind, cx) == Some(LastStart::SignInNeeded))
            .then_some((run_then_check, setup.sign_in))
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
        let mut agent = cx.global::<Settings>().agent.clone();
        agent.chosen = Some(kind);
        if let Some(command) = agent.command() {
            cx.default_global::<AgentStarts>().0.remove(&command);
        }
        self.checked = Some(kind);
        look_for_programs(cx);
        cx.notify();
    }
}
