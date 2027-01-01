use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock, PoisonError};

use anyhow::{Context, Result};
use editor_agent::{Advice, AgentCommand, AgentModel, Naming};
use editor_core::{Platform, PlatformTable, ProjectId, VideoId};
use gpui::{
    AnyElement, App, AppContext, Context as ViewContext, Div, Entity, FocusHandle, FontWeight,
    Global, IntoElement, KeyDownEvent, ParentElement, Render, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, accesskit::Toggled, div,
    prelude::*, px,
};
use gpui_component::input::{Escape, InputEvent, InputState};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::Workspace;
use crate::editor::ExportChoice;
use crate::language::{Language, tr};
use crate::mac_menu;
use crate::model_menu::OpenProviders;
use crate::parts::{button, icon_button, plain_button, window_bar, window_bar_group};
use crate::session::LeftArea;
use crate::theme;

mod agents;
mod budget;
mod key;
mod models;
pub mod sign_in;

pub use agents::{
    AgentStarts, LastStart, find_installed_agent, last_start, own_model_label, record_start,
};

use agents::Found;
use budget::BudgetPage;
use key::KeyField;
use models::ModelsPage;

const PAGE_BLEED: f32 = 16.0;
static ADVICE: Mutex<Advice> = Mutex::new(Advice::new());

const SETTINGS_FILE: &str = "settings.json";
const MAX_REMEMBERED_PROJECTS: usize = 100;
const CLAUDE_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp@0.119.2";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub agent: AgentChoice,
    pub export: ExportChoice,
    pub show_export_details: bool,
    /// The platforms the person ticked at the last export of a project.
    pub export_platforms: BTreeMap<ProjectId, Vec<Platform>>,
    pub export_folders: BTreeMap<ProjectId, PathBuf>,
    /// Safe zones and length limits, editable here because platforms change them.
    pub platforms: PlatformTable,
    /// Projects opened from outside the usual folder, the newest first.
    pub projects: Vec<PathBuf>,
    /// The video the person had open last in a project.
    pub last_videos: BTreeMap<ProjectId, VideoId>,
    /// Model ids chosen for a kind of work, by `Work::name`; none means automatic.
    pub models: BTreeMap<String, String>,
    /// The agent shows a plan before a big edit and waits.
    pub plans_first: bool,
    /// The assistant only advises: the app refuses what would change the project or cost money.
    pub advises_only: bool,
    /// Outside agents are not asked about: what goes beyond the editor is refused.
    pub skips_questions: bool,
    /// The file was there and could not be read, so "advice only" is on.
    #[serde(skip)]
    pub was_unreadable: bool,
    /// The height of the timeline once the person has dragged its edge.
    pub timeline_height: Option<f32>,
    pub is_timeline_hidden: bool,
    pub is_agent_hidden: bool,
    pub left: LeftArea,
}

impl Settings {
    pub fn remember_export_platforms(&mut self, project_id: ProjectId, platforms: Vec<Platform>) {
        self.export_platforms.insert(project_id, platforms);
        // Ids grow with time, so the first one is the oldest project.
        while self.export_platforms.len() > MAX_REMEMBERED_PROJECTS {
            self.export_platforms.pop_first();
        }
    }

    pub fn remember_export_folder(&mut self, project_id: ProjectId, folder: Option<PathBuf>) {
        if let Some(folder) = folder {
            self.export_folders.insert(project_id, folder);
            while self.export_folders.len() > MAX_REMEMBERED_PROJECTS {
                self.export_folders.pop_first();
            }
        } else {
            self.export_folders.remove(&project_id);
        }
    }
}

impl Global for Settings {}

fn cap_last_videos(last_videos: &mut BTreeMap<ProjectId, VideoId>) {
    while last_videos.len() > MAX_REMEMBERED_PROJECTS {
        last_videos.pop_first();
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentChoice {
    /// None until the person picks one.
    #[serde(rename = "kind", skip_serializing_if = "Option::is_none")]
    pub chosen: Option<AgentKind>,
    /// The one to use until then, by what is on this computer.
    #[serde(skip)]
    installed: AgentKind,
    /// The agents that were found on this computer.
    #[serde(skip)]
    pub found: Vec<AgentKind>,
    /// The command line of the person's own agent, kept while Claude Code is chosen.
    pub command: String,
    pub models: BTreeMap<AgentKind, AgentModels>,
    /// The agents that last said they need a sign in. Only their names: nothing of an account.
    pub signed_out: BTreeSet<AgentKind>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentModels {
    /// What the agent offered when it last started.
    pub offered: Vec<AgentModel>,
    /// None leaves the model to the agent.
    pub chosen: Option<String>,
}

impl AgentModels {
    /// None while the chosen model is not offered: then the agent picks.
    pub fn chosen_model(&self) -> Option<&AgentModel> {
        let chosen = self.chosen.as_ref()?;

        self.offered.iter().find(|model| &model.model_id == chosen)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    #[default]
    BuiltIn,
    ClaudeCode,
    Codex,
    Gemini,
    OpenCode,
    Goose,
    Cursor,
    Antigravity,
    Grok,
    Muse,
    Other,
}

impl AgentKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::BuiltIn => tr("Built-in", "Встроенный"),
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Gemini => "Gemini CLI",
            Self::OpenCode => "OpenCode",
            Self::Goose => "Goose",
            Self::Cursor => "Cursor",
            Self::Antigravity => "Antigravity",
            Self::Grok => "Grok",
            Self::Muse => "Muse",
            Self::Other => tr("Own agent", "Свой агент"),
        }
    }

    /// The name of its group of models: the built-in agent is paid through OpenRouter.
    pub fn provider_name(self) -> &'static str {
        match self {
            Self::BuiltIn => "OpenRouter",
            Self::Other => tr("Own command", "Своя команда"),
            _ => self.name(),
        }
    }
}

impl AgentChoice {
    pub fn kind(&self) -> AgentKind {
        self.chosen.unwrap_or(self.installed)
    }

    /// The outside agents the person can pick: the found ones, the chosen one and their own
    /// command once it is written.
    pub fn listed(&self) -> impl Iterator<Item = AgentKind> {
        agents::KINDS.into_iter().filter(|&kind| match kind {
            AgentKind::BuiltIn => false,
            AgentKind::Other => !self.command.trim().is_empty(),
            _ => kind == self.kind() || self.found.contains(&kind),
        })
    }

    pub fn command(&self) -> Option<AgentCommand> {
        self.command_of(self.kind())
    }

    /// The program is started directly: no shell ever reads the command line.
    pub fn command_of(&self, kind: AgentKind) -> Option<AgentCommand> {
        match kind {
            AgentKind::BuiltIn => None,
            AgentKind::Codex => Some(AgentCommand::Codex {
                program: if cfg!(windows) {
                    "codex-acp.cmd"
                } else {
                    "codex-acp"
                }
                .into(),
            }),
            AgentKind::ClaudeCode => {
                let npx = if cfg!(target_os = "windows") {
                    "npx.cmd"
                } else {
                    "npx"
                };
                Some(AgentCommand::ClaudeCode {
                    program: npx.into(),
                    arguments: vec!["-y".into(), CLAUDE_PACKAGE.into()],
                })
            }
            AgentKind::Muse => Some(AgentCommand::Muse {
                program: kind.setup()?.program_file(),
            }),
            AgentKind::Gemini
            | AgentKind::OpenCode
            | AgentKind::Goose
            | AgentKind::Cursor
            | AgentKind::Antigravity
            | AgentKind::Grok => {
                let setup = kind.setup()?;
                Some(AgentCommand::Outside {
                    program: setup.program_file(),
                    arguments: split_command(setup.arguments),
                    naming: match kind {
                        AgentKind::Gemini => Some(Naming::GeminiCli),
                        AgentKind::Goose => Some(Naming::Goose),
                        _ => None,
                    },
                })
            }
            AgentKind::Other => {
                let mut parts = split_command(&self.command).into_iter();
                Some(AgentCommand::Outside {
                    program: parts.next()?,
                    arguments: parts.collect(),
                    naming: None,
                })
            }
        }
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
    /// Settings never stop the app. A missing file means the defaults; a file that cannot be read
    /// may have held "advice only", so that is on until the person says otherwise.
    pub fn load() -> Self {
        let mut settings = match Self::read() {
            Ok(settings) => settings.unwrap_or_default(),
            Err(error) => {
                tracing::warn!(error = format!("{error:#}"), "cannot read the settings");
                Self {
                    advises_only: true,
                    was_unreadable: true,
                    ..Self::default()
                }
            }
        };
        cap_last_videos(&mut settings.last_videos);
        set_advice(settings.advises_only);
        set_questions_off(settings.skips_questions);

        settings
    }

    /// None when there is no file.
    fn read() -> Result<Option<Self>> {
        let Some(folder) = settings_folder() else {
            return Ok(None);
        };
        Self::read_from(&folder)
    }

    fn read_from(folder: &Path) -> Result<Option<Self>> {
        match fs::read(folder.join(SETTINGS_FILE)) {
            Ok(json) => Ok(Some(serde_json::from_slice(&json)?)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    // A new file takes the place of the old one at once, so it is never read half written.
    fn save(folder: &Path, settings: &Value) -> Result<()> {
        let new = folder.join(format!("{SETTINGS_FILE}.{}", std::process::id()));
        let mut file = fs::File::create(&new)?;
        file.write_all(&serde_json::to_vec_pretty(settings)?)?;
        file.sync_all()?;
        fs::rename(&new, folder.join(SETTINGS_FILE))?;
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

    pub fn remember_video(project_id: ProjectId, video_id: VideoId, cx: &mut App) {
        Self::change(
            |settings| {
                settings.last_videos.insert(project_id, video_id);
                cap_last_videos(&mut settings.last_videos);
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
        let before = serde_json::to_value(&*settings);
        let advised = settings.advises_only;
        change(settings);
        set_questions_off(settings.skips_questions);
        if settings.advises_only != advised {
            settings.was_unreadable = false;
            set_advice(settings.advises_only);
        }
        if let (Ok(before), Ok(after)) = (before, serde_json::to_value(&*settings)) {
            let _ = writer().send(Write::Change { before, after });
        }
    }

    fn set_signed_out(kind: AgentKind, is_signed_out: bool, cx: &mut App) {
        update_signed_out(&mut cx.global_mut::<Self>().agent, kind, is_signed_out);
        let _ = writer().send(Write::SignIn {
            kind,
            is_signed_out,
        });
    }
}

fn update_signed_out(agent: &mut AgentChoice, kind: AgentKind, is_signed_out: bool) {
    if is_signed_out {
        agent.signed_out.insert(kind);
    } else {
        agent.signed_out.remove(&kind);
    }
}

static QUESTIONS_OFF: AtomicBool = AtomicBool::new(false);
// Counts the times the switch went on: what was sent without questions before stays asked.
static ASKED_AGAIN: AtomicU64 = AtomicU64::new(0);

/// What a message keeps of the switch when it is sent.
pub fn questions_off_now() -> Option<u64> {
    QUESTIONS_OFF
        .load(Ordering::Relaxed)
        .then(|| ASKED_AGAIN.load(Ordering::Relaxed))
}

/// Whether that message still goes on without questions. Turning the switch on, or "advice
/// only", works at once. Also off the UI thread.
pub fn is_unasked(sent: Option<u64>) -> bool {
    sent.is_some() && sent == questions_off_now() && !advice().refuses(None)
}

fn set_questions_off(is_off: bool) {
    if QUESTIONS_OFF.swap(is_off, Ordering::Relaxed) && !is_off {
        ASKED_AGAIN.fetch_add(1, Ordering::Relaxed);
    }
}

fn set_advice(is_on: bool) {
    ADVICE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .set(is_on);
}

/// For work off the UI thread too.
pub fn advice() -> Advice {
    *ADVICE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns once every change made so far is in the file. It blocks: for the quit of the app.
pub fn flush() {
    let (written, wait) = channel();
    if writer().send(Write::Flush(written)).is_ok() {
        let _ = wait.recv();
    }
}

/// Writes into `saved` only what differs between `before` and `after`: another copy of the app
/// may have written the file since this one read it.
fn apply_changes(saved: &mut Value, before: &Value, after: &Value) {
    if before == after {
        return;
    }
    match (saved, before, after) {
        (Value::Object(saved), Value::Object(before), Value::Object(after)) => {
            for name in before.keys().filter(|name| !after.contains_key(*name)) {
                saved.remove(name);
            }
            for (name, value) in after {
                match before.get(name) {
                    Some(old) if old == value => {}
                    Some(old) => {
                        let kept = saved.entry(name.clone()).or_insert(Value::Null);
                        apply_changes(kept, old, value);
                    }
                    None => {
                        saved.insert(name.clone(), value.clone());
                    }
                }
            }
        }
        (saved, _, after) => *saved = after.clone(),
    }
}

enum Write {
    Change {
        before: Value,
        after: Value,
    },
    SignIn {
        kind: AgentKind,
        is_signed_out: bool,
    },
    Flush(Sender<()>),
}

fn write_settings(folder: &Path, write: Write) -> Result<()> {
    fs::create_dir_all(folder)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(folder.join("settings.lock"))?;
    lock.lock()?;
    let saved = Settings::read_from(folder);
    let settings = match write {
        Write::Change { before, after } => match saved.ok().flatten() {
            Some(saved) => {
                let mut saved = serde_json::to_value(saved)?;
                apply_changes(&mut saved, &before, &after);
                saved
            }
            None => after,
        },
        Write::SignIn {
            kind,
            is_signed_out,
        } => {
            let mut saved = saved?.unwrap_or_default();
            update_signed_out(&mut saved.agent, kind, is_signed_out);
            serde_json::to_value(saved)?
        }
        Write::Flush(_) => unreachable!(),
    };
    Settings::save(folder, &settings)
}

/// One thread writes the file, so a newer change never lands before an older one.
fn writer() -> &'static Sender<Write> {
    static WRITER: OnceLock<Sender<Write>> = OnceLock::new();

    WRITER.get_or_init(|| {
        let (sender, writes) = channel::<Write>();
        std::thread::spawn(move || {
            for write in writes {
                if let Write::Flush(written) = write {
                    let _ = written.send(());
                    continue;
                }
                let saved = settings_folder()
                    .context("no folder for settings")
                    .and_then(|folder| write_settings(&folder, write));
                if let Err(error) = saved {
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
    /// Where the keyboard rests, so that Esc is heard.
    focus: FocusHandle,
    command: Entity<InputState>,
    key: Entity<KeyField>,
    models: Option<Entity<ModelsPage>>,
    budget: Option<Entity<BudgetPage>>,
    /// None while the programs of the agents are looked for.
    found: Option<Found>,
    /// The agent whose install or sign in command is shown.
    open_setup: Option<AgentKind>,
    /// The agent the person last asked to check again.
    checked: Option<AgentKind>,
    is_copied: bool,
    _subscriptions: [Subscription; 4],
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
        let command_changed = cx.subscribe(&command, |_, command, event, cx| {
            if matches!(event, InputEvent::Change) {
                let written = command.read(cx).value().to_string();
                Settings::change(
                    |settings| {
                        if settings.agent.command != written {
                            settings.agent.models.remove(&AgentKind::Other);
                            settings.agent.command = written;
                        }
                    },
                    cx,
                );
                cx.notify();
            }
        });
        let key = cx.new(|cx| KeyField::new(window, cx));
        let key_changed = cx.observe(&key, |_, _, cx| cx.notify());
        let started = cx.observe_global::<AgentStarts>(|_, cx| cx.notify());
        let signed_in = sign_in::observe(cx);
        agents::look_for_programs(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let mut view = Self {
            workspace,
            page,
            focus,
            command,
            key,
            models: None,
            budget: None,
            found: None,
            open_setup: None,
            checked: None,
            is_copied: false,
            _subscriptions: [command_changed, key_changed, started, signed_in],
        };
        // A page opened from outside has its parts only this way.
        view.show_page(page, window, cx);

        view
    }

    fn leave(&self, window: &mut Window, cx: &mut ViewContext<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| workspace.leave_settings(window, cx));
        });
    }

    fn choose_language(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut ViewContext<Self>,
    ) {
        language.use_everywhere();
        window.set_window_title(tr("Video Editor", "Видеоредактор"));
        if cfg!(target_os = "macos") {
            mac_menu::set_menus(cx);
        }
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
            .h(px(28.0))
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
        self.models = (page == Page::Models).then(|| {
            let models = cx.new(|cx| ModelsPage::new(window, cx));
            cx.subscribe_in(&models, window, |view, _, _: &OpenProviders, window, cx| {
                view.show_page(Page::Agent, window, cx);
            })
            .detach();

            models
        });
        self.budget = (page == Page::Budget).then(|| cx.new(|cx| BudgetPage::new(window, cx)));
        cx.notify();
    }

    fn general_page(&self, cx: &mut ViewContext<Self>) -> Div {
        let languages = Language::ALL.map(|language| {
            radio_row(
                language.name(),
                language.name(),
                language == Language::current(),
            )
            .h(px(44.0))
            .items_center()
            .text_size(px(12.0))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.choose_language(language, window, cx);
            }))
            .child(language.name())
        });

        div()
            .child(page_title(tr("Language", "Язык")))
            .children(languages)
    }
}

fn page_title(title: &'static str) -> Div {
    div()
        .h(px(28.0))
        .mb(px(8.0))
        .flex()
        .items_center()
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

fn radio_row(id: &'static str, label: impl Into<SharedString>, is_current: bool) -> Stateful<Div> {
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

    plain_button(id, label)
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
        let back = icon_button("back", "back", tr("Back", "Назад"), theme::text())
            .on_click(cx.listener(|view, _, window, cx| view.leave(window, cx)));

        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            // A field passes Esc on: it is left first, and the next Esc leaves the settings.
            .on_action(cx.listener(|view, _: &Escape, window, cx| {
                window.focus(&view.focus, cx);
            }))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.leave(window, cx);
                }
            }))
            .child(
                window_bar().child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(1.0))
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(window_bar_group().child(back))
                        .child(title),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .justify_center()
                    .gap(px(48.0 - PAGE_BLEED))
                    // The list of pages stays; only the page scrolls.
                    .child(
                        div()
                            .py(px(28.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .children(pages),
                    )
                    .child(
                        div()
                            .id("settings-pages")
                            .h_full()
                            // Agent cards and quiet buttons hang over the edge of the page by their padding.
                            .px(px(PAGE_BLEED))
                            .overflow_y_scroll()
                            .child(content.w(px(520.0)).py(px(28.0))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::{AgentKind, Settings, Write, apply_changes, write_settings};

    // A second copy of the app keeps what the first one turned on.
    // GIVEN a file where another copy turned "advice only" and plans on since this one read it
    // WHEN this copy saves a new timeline height
    // THEN the file has the new height and keeps both switches
    #[test]
    fn a_save_writes_only_what_this_copy_changed() {
        let before = json!({"advises_only": false, "plans_first": true, "timeline_height": null});
        let after = json!({"advises_only": false, "plans_first": true, "timeline_height": 300.0});
        let mut saved =
            json!({"advises_only": true, "plans_first": false, "timeline_height": null});

        apply_changes(&mut saved, &before, &after);

        let kept = json!({"advises_only": true, "plans_first": false, "timeline_height": 300.0});
        assert_eq!(saved, kept);
    }

    // Two copies can record or clear different provider states independently.
    // GIVEN a settings file written by an earlier release
    // WHEN a copy records that Muse needs sign-in, and another clears Codex
    // THEN the file keeps Muse, clears Codex, and preserves the other settings
    #[test]
    fn a_sign_in_write_updates_only_its_provider() {
        let folder = std::env::temp_dir().join(format!("vid-sign-in-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        Settings::save(
            &folder,
            &json!({"agent": {"signed_out": ["codex", "grok"]}, "advises_only": true}),
        )
        .unwrap();

        for (kind, is_signed_out) in [(AgentKind::Muse, true), (AgentKind::Codex, false)] {
            write_settings(
                &folder,
                Write::SignIn {
                    kind,
                    is_signed_out,
                },
            )
            .unwrap();
        }

        let saved = Settings::read_from(&folder).unwrap().unwrap();
        fs::remove_dir_all(folder).unwrap();
        assert_eq!(
            saved.agent.signed_out,
            [AgentKind::Grok, AgentKind::Muse].into()
        );
        assert!(saved.advises_only);
    }
}
