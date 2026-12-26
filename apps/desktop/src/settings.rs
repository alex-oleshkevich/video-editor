use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};

use anyhow::{Context, Result};
use editor_agent::AgentCommand;
use editor_core::PlatformTable;
use gpui::{
    AnyElement, App, AppContext, Context as ViewContext, Div, Entity, FontWeight, Global,
    IntoElement, ParentElement, Render, Role, Stateful, StatefulInteractiveElement, Styled,
    Subscription, WeakEntity, Window, accesskit::Toggled, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde::{Deserialize, Serialize};

use crate::app::Workspace;
use crate::editor::ExportChoice;
use crate::language::{Language, tr};
use crate::parts::{
    button, field, icon_button, plain_button, switch, window_bar, window_bar_group,
};
use crate::theme;

mod budget;
mod key;
mod models;

use budget::BudgetPage;
use key::KeyField;
use models::ModelsPage;

const SETTINGS_FILE: &str = "settings.json";
const MAX_REMEMBERED_PROJECTS: usize = 100;
const CLAUDE_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp@0.119.2";

/// Agents of the ACP registry: the name, the program, its arguments and how to get it.
const OTHER_AGENTS: [(&str, &str, &str, &str); 5] = [
    (
        "Codex",
        "codex-acp",
        "",
        "npm install -g @agentclientprotocol/codex-acp",
    ),
    (
        "Gemini CLI",
        "gemini",
        " --acp",
        "npm install -g @google/gemini-cli",
    ),
    ("OpenCode", "opencode", " acp", "opencode.ai"),
    ("Goose", "goose", " acp", "block.github.io/goose"),
    ("Cursor", "cursor-agent", " acp", "cursor.com/cli"),
];

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub agent: AgentChoice,
    pub export: ExportChoice,
    /// Safe zones and length limits, editable here because platforms change them.
    pub platforms: PlatformTable,
    /// Projects opened from outside the usual folder, the newest first.
    pub projects: Vec<PathBuf>,
    /// Model ids chosen for a kind of work, by `Work::name`; none means automatic.
    pub models: BTreeMap<String, String>,
    /// The agent edits without showing a plan first.
    pub skips_plans: bool,
    /// The height of the timeline once the person has dragged its edge.
    pub timeline_height: Option<f32>,
}

impl Global for Settings {}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentChoice {
    pub kind: AgentKind,
    /// The command line of the person's own agent, kept while Claude Code is chosen.
    pub command: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    BuiltIn,
    #[default]
    ClaudeCode,
    Other,
}

impl AgentKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::BuiltIn => tr("Built-in", "Встроенный"),
            Self::ClaudeCode => "Claude Code",
            Self::Other => tr("Another agent", "Другой агент"),
        }
    }
}

impl AgentChoice {
    /// The program is started directly: no shell ever reads the command line.
    pub fn command(&self) -> Option<AgentCommand> {
        let (program, arguments) = match self.kind {
            AgentKind::BuiltIn => return None,
            AgentKind::ClaudeCode => {
                let npx = if cfg!(target_os = "windows") {
                    "npx.cmd"
                } else {
                    "npx"
                };
                (npx.into(), vec!["-y".into(), CLAUDE_PACKAGE.into()])
            }
            AgentKind::Other => {
                let mut parts = split_command(&self.command).into_iter();
                (parts.next()?, parts.collect())
            }
        };

        Some(AgentCommand { program, arguments })
    }
}

fn split_command(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part: Option<String> = None;
    let mut is_quoted = false;
    for character in line.chars() {
        match character {
            '"' => {
                is_quoted = !is_quoted;
                part.get_or_insert_default();
            }
            space if space.is_whitespace() && !is_quoted => parts.extend(part.take()),
            other => part.get_or_insert_default().push(other),
        }
    }
    parts.extend(part);

    parts
}

impl Settings {
    /// A missing or damaged file means the defaults: settings never stop the app.
    pub fn load() -> Self {
        settings_folder()
            .and_then(|folder| fs::read(folder.join(SETTINGS_FILE)).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default()
    }

    fn save(&self) -> Result<()> {
        let folder = settings_folder().context("no folder for settings")?;
        fs::create_dir_all(&folder)?;
        fs::write(folder.join(SETTINGS_FILE), serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    pub fn remember_project(folder: PathBuf, cx: &mut App) {
        Self::change(
            |settings| {
                settings.projects.retain(|known| known != &folder);
                settings.projects.insert(0, folder);
                settings.projects.truncate(MAX_REMEMBERED_PROJECTS);
            },
            cx,
        );
    }

    /// Takes it off the list only; nothing on the disk is touched.
    pub fn forget_project(folder: &Path, cx: &mut App) {
        Self::change(
            |settings| settings.projects.retain(|known| known != folder),
            cx,
        );
    }

    pub fn change(change: impl FnOnce(&mut Self), cx: &mut App) {
        let settings = cx.global_mut::<Self>();
        change(settings);
        let _ = writer().send(settings.clone());
    }
}

/// One thread writes the file, so a newer change never lands before an older one.
fn writer() -> &'static Sender<Settings> {
    static WRITER: OnceLock<Sender<Settings>> = OnceLock::new();

    WRITER.get_or_init(|| {
        let (sender, changes) = channel::<Settings>();
        std::thread::spawn(move || {
            for settings in changes {
                if let Err(error) = settings.save() {
                    tracing::warn!(error = format!("{error:#}"), "cannot save the settings");
                }
            }
        });
        sender
    })
}

pub fn settings_folder() -> Option<PathBuf> {
    let from_variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let base = if cfg!(target_os = "windows") {
        from_variable("APPDATA")?
    } else if cfg!(target_os = "macos") {
        std::env::home_dir()?.join("Library/Application Support")
    } else {
        from_variable("XDG_CONFIG_HOME").or_else(|| Some(std::env::home_dir()?.join(".config")))?
    };

    Some(base.join("video-editor"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Agent,
    Models,
    Budget,
}

pub struct SettingsView {
    workspace: WeakEntity<Workspace>,
    page: Page,
    command: Entity<InputState>,
    key: Entity<KeyField>,
    models: Option<Entity<ModelsPage>>,
    budget: Option<Entity<BudgetPage>>,
    has_claude: Option<bool>,
    /// The program file of each of `OTHER_AGENTS` found on this computer.
    other_agents: Vec<Option<String>>,
    _command_changed: Subscription,
}

impl SettingsView {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        page: Page,
        window: &mut Window,
        cx: &mut ViewContext<Self>,
    ) -> Self {
        let written = cx.global::<Settings>().agent.command.clone();
        let command = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("my-agent --acp")
                .default_value(written)
        });
        let _command_changed = cx.subscribe(&command, |_, command, event, cx| {
            if matches!(event, InputEvent::Change) {
                let written = command.read(cx).value().to_string();
                Settings::change(|settings| settings.agent.command = written, cx);
            }
        });

        cx.spawn(async move |view, cx| {
            let (has_claude, other_agents) = cx
                .background_spawn(async {
                    let has_claude =
                        find_program("claude").is_some() && find_program("npx").is_some();
                    let other_agents = OTHER_AGENTS
                        .iter()
                        .map(|(_, program, ..)| find_program(program))
                        .collect();
                    (has_claude, other_agents)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.has_claude = Some(has_claude);
                view.other_agents = other_agents;
                cx.notify();
            });
        })
        .detach();

        Self {
            workspace,
            page,
            command,
            key: cx.new(|cx| KeyField::new(window, cx)),
            models: None,
            budget: None,
            has_claude: None,
            other_agents: Vec::new(),
            _command_changed,
        }
    }

    fn choose_language(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut ViewContext<Self>,
    ) {
        language.use_everywhere();
        window.set_window_title(tr("Video Editor", "Видеоредактор"));
        cx.refresh_windows();
        Settings::change(|settings| settings.language = language, cx);
    }

    fn page_row(&self, page: Page, cx: &mut ViewContext<Self>) -> AnyElement {
        let (id, name) = match page {
            Page::General => ("general-page", tr("General", "Основные")),
            Page::Agent => ("agent-page", tr("Agent", "Агент")),
            Page::Models => ("models-page", tr("Models", "Модели")),
            Page::Budget => ("budget-page", tr("Budget", "Бюджет")),
        };
        let is_current = self.page == page;

        button(id, name)
            .aria_selected(is_current)
            .w(px(200.0))
            .h(px(32.0))
            .px(px(12.0))
            .when(is_current, |row| row.bg(theme::raised()))
            .when(!is_current, |row| row.text_color(theme::muted()))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.show_page(page, window, cx);
            }))
            .child(name)
            .into_any_element()
    }

    /// The models and the budget are read anew each time their page opens.
    fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut ViewContext<Self>) {
        self.page = page;
        self.models = (page == Page::Models).then(|| cx.new(|cx| ModelsPage::new(window, cx)));
        self.budget = (page == Page::Budget).then(|| cx.new(|cx| BudgetPage::new(window, cx)));
        cx.notify();
    }

    fn general_page(&self, cx: &mut ViewContext<Self>) -> Div {
        let languages = Language::ALL.map(|language| {
            radio_row(language.name(), language == Language::current())
                .h(px(44.0))
                .items_center()
                .text_size(px(15.0))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.choose_language(language, window, cx);
                }))
                .child(language.name())
        });

        div()
            .child(page_title(tr("Language", "Язык")))
            .children(languages)
    }

    fn plan_switch(&self, cx: &mut ViewContext<Self>) -> Div {
        let is_on = !cx.global::<Settings>().skips_plans;
        let label = tr(
            "Show a plan before big edits",
            "Показывать план перед большими правками",
        );

        let row = div()
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(15.0))
            .child(label)
            .child(switch("shows-plans", label, is_on).on_click(cx.listener(
                move |_, _, _, cx| {
                    Settings::change(|settings| settings.skips_plans = is_on, cx);
                    cx.notify();
                },
            )));
        let cost = tr(
            "A plan built as “Thorough” costs about twice as much",
            "План, собранный «тщательно», стоит примерно вдвое дороже",
        );

        div().mt(px(32.0)).child(row).child(
            div()
                .mt(px(4.0))
                .line_height(px(18.0))
                .text_color(theme::muted())
                .child(cost),
        )
    }

    /// A click only writes the command: nothing is installed or started.
    fn catalogue(&self, cx: &mut ViewContext<Self>) -> Div {
        let rows = OTHER_AGENTS.iter().zip(&self.other_agents).enumerate().map(
            |(index, (&(name, _, arguments, source), found))| {
                let row = div()
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(name);
                let Some(program) = found else {
                    let text = match Language::current() {
                        Language::English => format!("Not installed. Get it: {source}"),
                        Language::Russian => format!("Не установлен. Где взять: {source}"),
                    };
                    return row.child(div().text_color(theme::muted()).child(text));
                };
                let command = format!("{program}{arguments}");
                let label = tr("Use", "Выбрать");

                row.child(
                    button(("use-agent", index), name)
                        .px(px(8.0))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            let written = command.clone();
                            view.command.update(cx, |input, cx| {
                                input.set_value(written.clone(), window, cx);
                            });
                            Settings::change(|settings| settings.agent.command = written, cx);
                            cx.notify();
                        }))
                        .child(label),
                )
            },
        );

        div().mt(px(8.0)).ml(px(28.0)).children(rows)
    }

    fn agent_page(&self, cx: &mut ViewContext<Self>) -> Div {
        let current = cx.global::<Settings>().agent.kind;
        let claude_found = match self.has_claude {
            Some(true) => tr("Found on this computer", "Найден на этом компьютере"),
            Some(false) => tr(
                "Not found. Install Claude Code and Node.js",
                "Не найден. Установите Claude Code и Node.js",
            ),
            None => tr("Looking for it…", "Ищу…"),
        };
        let other = tr("Any agent with ACP support", "Любой с поддержкой ACP");
        let built_in = tr(
            "Works through OpenRouter, needs your key",
            "Работает через OpenRouter, нужен ваш ключ",
        );
        let rows = [
            (AgentKind::BuiltIn, built_in),
            (AgentKind::ClaudeCode, claude_found),
            (AgentKind::Other, other),
        ]
        .map(|(kind, detail)| {
            radio_row(kind.name(), kind == current)
                .items_start()
                .py(px(8.0))
                .on_click(cx.listener(move |_, _, _, cx| {
                    Settings::change(|settings| settings.agent.kind = kind, cx);
                    cx.notify();
                }))
                .child(
                    div()
                        .child(
                            div()
                                .text_size(px(15.0))
                                .line_height(px(20.0))
                                .child(kind.name()),
                        )
                        .child(
                            div()
                                .mt(px(2.0))
                                .line_height(px(18.0))
                                .text_color(theme::muted())
                                .child(detail),
                        ),
                )
        });
        let command = (current == AgentKind::Other).then(|| {
            field().mt(px(8.0)).ml(px(28.0)).child(
                Input::new(&self.command)
                    .appearance(false)
                    .px_0()
                    .aria_label(tr("Agent command", "Команда агента")),
            )
        });

        div()
            .child(page_title(tr("Who edits", "Кто монтирует")))
            .children(rows)
            .children(command)
            .children((current == AgentKind::Other).then(|| self.catalogue(cx)))
            .child(self.key.clone())
            .child(self.plan_switch(cx))
    }
}

fn page_title(title: &'static str) -> Div {
    div()
        .h(px(32.0))
        .mb(px(8.0))
        .flex()
        .items_center()
        .text_size(px(15.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

fn radio_row(label: &'static str, is_current: bool) -> Stateful<Div> {
    let ring = div()
        .flex_none()
        .size(px(16.0))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .justify_center();
    let ring = if is_current {
        ring.bg(theme::text())
            .child(div().size(px(6.0)).rounded(px(3.0)).bg(theme::background()))
    } else {
        ring.border_1().border_color(theme::muted())
    };

    // As tall as a line of the label, so the ring is centred on the first line.
    let ring = div().h(px(20.0)).flex().items_center().child(ring);

    plain_button(label, label)
        .role(Role::RadioButton)
        .aria_toggled(if is_current {
            Toggled::True
        } else {
            Toggled::False
        })
        .gap(px(12.0))
        .hover(|row| row.opacity(0.85))
        .child(ring)
}

/// The file name to start, with the extension Windows needs.
fn find_program(program: &str) -> Option<String> {
    let extensions: &[&str] = if cfg!(target_os = "windows") {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    let path = std::env::var_os("PATH")?;

    std::env::split_paths(&path).find_map(|folder| {
        extensions
            .iter()
            .map(|extension| format!("{program}{extension}"))
            .find(|file| folder.join(file).is_file())
    })
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut ViewContext<Self>) -> impl IntoElement {
        let title = tr("Settings", "Настройки");
        let pages = [Page::General, Page::Agent, Page::Models, Page::Budget]
            .map(|page| self.page_row(page, cx));
        let content = match self.page {
            Page::General => self.general_page(cx),
            Page::Agent => self.agent_page(cx),
            Page::Models => div().children(self.models.clone()),
            Page::Budget => div().children(self.budget.clone()),
        };
        let back = icon_button("back", "back", tr("Back", "Назад"), theme::text()).on_click(
            cx.listener(|view, _, window, cx| {
                let workspace = view.workspace.clone();
                window.defer(cx, move |window, cx| {
                    let _ =
                        workspace.update(cx, |workspace, cx| workspace.leave_settings(window, cx));
                });
            }),
        );

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                window_bar().child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(1.0))
                        .text_size(px(15.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(window_bar_group().child(back))
                        .child(title),
                ),
            )
            .child(
                div()
                    .id("settings-pages")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .py(px(28.0))
                            .flex()
                            .justify_center()
                            .items_start()
                            .gap(px(48.0))
                            .child(div().flex().flex_col().gap(px(4.0)).children(pages))
                            .child(content.w(px(520.0))),
                    ),
            )
    }
}
