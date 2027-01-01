use std::ops::Range;
use std::sync::Arc;

use editor_agent::{Catalog, Model, Price, SignInState, Usage, Work, read_key};
use gpui::{
    Anchor, AnyElement, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, Render, ScrollStrategy, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window, anchored,
    deferred, div, prelude::*, px, uniform_list,
};
use gpui_component::input::{
    Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};
use gpui_component::tooltip::Tooltip;

use crate::account::{self, ModelList};
use crate::language::{Language, tr};
use crate::parts::{drop_in, field_ring, icon, plain_button, popover_surface};
use crate::settings::sign_in::{self, signs_in};
use crate::settings::{AgentKind, Settings, own_model_label};
use crate::theme;

const FIELD_WIDTH: f32 = 220.0;
const FIELD_HEIGHT: f32 = 32.0;
const INLINE_HEIGHT: f32 = 28.0;
const BUTTON_GAP: f32 = 3.0;
const INLINE_PADDING: f32 = 2.0;
/// The one line that shows in the chat button.
const LABEL_LINE: f32 = 18.0;
/// In a field of settings: the least of a provider's name that stays beside a long model name, and
/// how much faster it gives way than the model.
const PROVIDER_WIDTH: f32 = 36.0;
const PROVIDER_SHRINK: f32 = 100.0;
const POPUP_WIDTH: f32 = 344.0;
const POPUP_GAP: f32 = 8.0;
/// One height for every row: the list draws only the rows that show.
const ROW_HEIGHT: f32 = 28.0;
const ROWS_SHOWN: usize = 16;
const OPENROUTER: &str = "OpenRouter";
const MICRO_PER_DOLLAR: i64 = 1_000_000;
const PRICE_SECONDS: u32 = 10;
const SECONDS_PER_MINUTE: u32 = 60;
const SECONDS_PER_HOUR: u32 = 3_600;
// Tenths of a cent.
const SHOWN_HOUR_STEP: i64 = 1_000;

/// What a menu offers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Groups {
    /// "Automatic" and the OpenRouter models of the work.
    OpenRouter,
    /// The agents, then OpenRouter, each under its name.
    Agents,
}

/// How the closed menu looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Words in the input of the chat; the menu opens upward.
    Inline,
    /// A field of a form; the menu opens downward.
    Field,
}

/// The person asked to connect a provider: the owner of the menu shows the settings for that.
pub struct OpenProviders;

#[derive(Clone, PartialEq, Eq)]
enum Choice {
    /// `None` is "Automatic".
    OpenRouter(Option<String>),
    /// `None` leaves the model to the agent.
    Agent(AgentKind, Option<String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    AllModels,
    Connect,
    AddProvider,
    SignIn(AgentKind),
}

enum Row {
    Header(SharedString),
    Choice(SharedString, Choice),
    Action(SharedString, Action),
}

impl Row {
    /// Whether a search for these words found the row. "Add a provider…" stands under every
    /// search, so only its own words find it.
    fn is_found_by(&self, query: &str) -> bool {
        match self {
            Self::Action(label, Action::AddProvider) => label.to_lowercase().contains(query),
            row => row.is_selectable(),
        }
    }

    fn is_selectable(&self) -> bool {
        !matches!(self, Self::Header(_))
    }
}

struct Popup {
    rows: Vec<Row>,
    /// None while a search finds no choice: then Enter does nothing.
    highlighted: Option<usize>,
}

pub struct ModelMenu {
    work: Work,
    title: &'static str,
    groups: Groups,
    trigger: Trigger,
    catalog: Option<Arc<Catalog>>,
    /// `None` until the keychain answers.
    has_key: Option<bool>,
    /// No list of models, saved or new.
    is_unlisted: bool,
    popup: Option<Popup>,
    /// The person asked for all OpenRouter models.
    lists_all: bool,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _typed: Subscription,
}

impl EventEmitter<OpenProviders> for ModelMenu {}

impl ModelMenu {
    pub fn new(
        work: Work,
        title: &'static str,
        groups: Groups,
        trigger: Trigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder(groups)));
        let _typed = cx.subscribe_in(&search, window, |menu, _, event, window, cx| match event {
            InputEvent::Change => menu.refill(cx),
            InputEvent::PressEnter { .. } => menu.press_highlighted(window, cx),
            _ => {}
        });
        let mut menu = Self {
            work,
            title,
            groups,
            trigger,
            catalog: None,
            has_key: None,
            is_unlisted: false,
            popup: None,
            lists_all: false,
            search,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            _typed,
        };
        menu.read_sources(cx);

        menu
    }

    pub fn set_catalog(&mut self, catalog: Option<Arc<Catalog>>, cx: &mut Context<Self>) {
        // The same list again would move the highlight of an open menu.
        let fetched_at = |list: &Option<Arc<Catalog>>| list.as_ref().map(|list| list.fetched_at);
        if fetched_at(&self.catalog) == fetched_at(&catalog) {
            return;
        }
        self.catalog = catalog;
        self.refill(cx);
        cx.notify();
    }

    /// Reads the key and the saved model list off the UI thread. It asks nothing of the network:
    /// only an open menu does.
    pub fn read_sources(&mut self, cx: &mut Context<Self>) {
        self.load_sources(false, cx);
    }

    /// The menus of the settings page get their list from the page too.
    fn load_sources(&mut self, may_fetch: bool, cx: &mut Context<Self>) {
        if self.groups != Groups::Agents {
            return;
        }
        cx.spawn(async move |menu, cx| {
            let (has_key, saved) = cx
                .background_spawn(async {
                    let has_key = read_key().ok().map(|key| key.is_some());
                    (has_key, account::saved_catalog().map(Arc::new))
                })
                .await;
            let shown = menu.update(cx, |menu, cx| {
                if menu.has_key != has_key {
                    menu.has_key = has_key;
                    menu.refill(cx);
                }
                if saved.is_some() {
                    menu.set_catalog(saved.clone(), cx);
                }
            });
            if shown.is_err() || !may_fetch {
                return;
            }

            let list = cx
                .background_spawn(async { account::refreshed_list(saved) })
                .await;
            let _ = menu.update(cx, |menu, cx| {
                menu.is_unlisted = matches!(list, ModelList::Failed);
                if let ModelList::Fresh(catalog) | ModelList::Saved(catalog) = list {
                    menu.set_catalog(Some(catalog), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn current(&self, cx: &Context<Self>) -> Choice {
        let settings = cx.global::<Settings>();
        let kind = settings.agent.kind();
        if self.groups == Groups::Agents && kind != AgentKind::BuiltIn {
            let chosen = settings.agent.models.get(&kind);
            let chosen = chosen.and_then(|models| models.chosen_model());

            return Choice::Agent(kind, chosen.map(|model| model.model_id.clone()));
        }

        Choice::OpenRouter(settings.models.get(self.work.name()).cloned())
    }

    fn rows(&self, cx: &Context<Self>) -> Vec<Row> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let found = |text: &str| text.to_lowercase().contains(&query);
        let mut rows = Vec::new();

        if self.groups == Groups::Agents {
            let agent = &cx.global::<Settings>().agent;
            for kind in agent.listed() {
                let provider = kind.provider_name();
                let is_whole = found(provider);
                // An own command has no "Check again" in Settings, so only a message can tell.
                let is_signed_out = kind != AgentKind::Other
                    && sign_in::state_of(kind, cx) == SignInState::SignedOut;
                let mut group = Vec::new();
                if is_signed_out {
                    let label = format!("{} {provider}…", tr("Sign in to", "Войти в"));
                    if is_whole || found(&label) {
                        let action = if signs_in(kind) {
                            Action::SignIn(kind)
                        } else {
                            Action::Connect
                        };
                        group.push(Row::Action(label.into(), action));
                    }
                } else {
                    let offered = agent.models.get(&kind).map(|models| &models.offered);
                    let offered = offered
                        .into_iter()
                        .flatten()
                        .map(|model| (model.name.clone(), Some(model.model_id.clone())));
                    group.extend(
                        std::iter::once((own_model_label(kind), None))
                            .chain(offered)
                            .filter(|(name, _)| is_whole || found(name))
                            .map(|(name, model_id)| {
                                Row::Choice(name.into(), Choice::Agent(kind, model_id))
                            }),
                    );
                }
                push_group(&mut rows, provider, group);
            }
        }

        let openrouter = self.openrouter_rows(&query, cx);
        if self.groups == Groups::Agents {
            push_group(&mut rows, OPENROUTER, openrouter);
            let label = tr("Add a provider…", "Добавить провайдера…");
            rows.push(Row::Action(label.into(), Action::AddProvider));
        } else {
            rows.extend(openrouter);
        }

        rows
    }

    fn openrouter_rows(&self, query: &str, cx: &Context<Self>) -> Vec<Row> {
        let is_grouped = self.groups == Groups::Agents;
        let found = |text: &str| text.to_lowercase().contains(query);
        let is_whole = is_grouped && found(OPENROUTER);
        if is_grouped && self.has_key == Some(false) {
            let label = tr("Add a key…", "Добавить ключ…");
            let add = Row::Action(label.into(), Action::Connect);

            return if is_whole || found(label) {
                vec![add]
            } else {
                Vec::new()
            };
        }

        let lists_all = !is_grouped || self.lists_all || !query.is_empty();
        let chosen = cx.global::<Settings>().models.get(self.work.name());
        let preferred = self.work.preferred();
        let mut models: Vec<&Model> = self
            .catalog
            .iter()
            .flat_map(|catalog| catalog.for_work(self.work))
            .filter(|model| {
                lists_all
                    || preferred.contains(&model.model_id.as_str())
                    || chosen == Some(&model.model_id)
            })
            .filter(|model| is_whole || found(&model.name))
            .collect();
        // The models that "Automatic" takes come first, then the rest by name.
        models.sort_by_cached_key(|model| {
            let place = preferred.iter().position(|&id| id == model.model_id);
            (
                place.unwrap_or(preferred.len()),
                short_name(model).to_lowercase(),
            )
        });

        let automatic = tr("Automatic", "Автоматически");
        let automatic = (is_whole || found(automatic))
            .then(|| Row::Choice(automatic.into(), Choice::OpenRouter(None)));
        let all = (!lists_all && self.catalog.is_some()).then(|| {
            let label = tr("All OpenRouter models…", "Все модели OpenRouter…");
            Row::Action(label.into(), Action::AllModels)
        });
        let models = models.into_iter().map(|model| {
            let choice = Choice::OpenRouter(Some(model.model_id.clone()));
            Row::Choice(short_name(model).to_owned().into(), choice)
        });

        automatic.into_iter().chain(models).chain(all).collect()
    }

    /// Builds the rows again. Without a search the chosen model is highlighted, with one the
    /// first that was found.
    fn refill(&mut self, cx: &mut Context<Self>) {
        if self.popup.is_none() {
            return;
        }
        let rows = self.rows(cx);
        let query = self.search.read(cx).value().trim().to_lowercase();
        let is_searching = !query.is_empty();
        let current = self.current(cx);
        let chosen = (!is_searching)
            .then(|| {
                rows.iter()
                    .position(|row| matches!(row, Row::Choice(_, choice) if *choice == current))
            })
            .flatten();
        let highlighted = chosen
            .or_else(|| rows.iter().position(|row| matches!(row, Row::Choice(..))))
            .or_else(|| rows.iter().position(|row| row.is_found_by(&query)));
        let place = if chosen.is_some() {
            ScrollStrategy::Center
        } else {
            ScrollStrategy::Top
        };
        // Above the first choice stands only its header, so the list starts at the top.
        let shown = highlighted.filter(|&index| index > 1).unwrap_or(0);
        self.scroll.scroll_to_item(shown, place);
        self.popup = Some(Popup { rows, highlighted });
        cx.notify();
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lists_all = false;
        self.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.focus(window, cx);
        });
        self.popup = Some(Popup {
            rows: Vec::new(),
            highlighted: None,
        });
        self.refill(cx);
        // A key added or removed since the last look shows now.
        self.load_sources(true, cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn step(&mut self, is_down: bool, cx: &mut Context<Self>) {
        let Some(popup) = &mut self.popup else {
            return;
        };
        let from = popup.highlighted;
        let next = if is_down {
            let below = popup.rows.iter().enumerate();
            let below = below.skip(from.map_or(0, |from| from + 1));
            below
                .filter(|(_, row)| row.is_selectable())
                .map(|(index, _)| index)
                .next()
        } else {
            let above = from.unwrap_or(popup.rows.len());
            popup.rows[..above].iter().rposition(Row::is_selectable)
        };
        if let Some(next) = next {
            popup.highlighted = Some(next);
            // Going up, the header above the row comes into view with it.
            let shown = if is_down {
                next
            } else {
                next.saturating_sub(1)
            };
            self.scroll.scroll_to_item(shown, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn press_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.popup.as_ref().and_then(|popup| popup.highlighted) {
            self.press(index, window, cx);
        }
    }

    fn press(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.popup.as_ref().and_then(|popup| popup.rows.get(index)) else {
            return;
        };
        match row {
            Row::Header(_) => {}
            Row::Choice(_, choice) => {
                let choice = choice.clone();
                self.choose(choice, cx);
                self.close(window, cx);
            }
            Row::Action(_, Action::AllModels) => {
                self.lists_all = true;
                self.refill(cx);
                if let Some(popup) = &mut self.popup {
                    let index = index.min(popup.rows.len().saturating_sub(1));
                    popup.highlighted = Some(index);
                    self.scroll.scroll_to_item(index, ScrollStrategy::Center);
                }
            }
            Row::Action(
                _,
                action @ (Action::Connect | Action::AddProvider | Action::SignIn(_)),
            ) => {
                let signs_in_to = match *action {
                    Action::SignIn(kind) => Some(kind),
                    _ => None,
                };
                self.popup = None;
                cx.emit(OpenProviders);
                cx.notify();
                if let Some(kind) = signs_in_to {
                    // Twice: the providers page opens first and takes the focus, so the question
                    // before a start has to come after it.
                    window.defer(cx, move |window, cx| {
                        window.defer(cx, move |window, cx| sign_in::start(kind, window, cx));
                    });
                }
            }
        }
    }

    /// From the next message on: a reply that runs now keeps its agent and model.
    fn choose(&self, choice: Choice, cx: &mut Context<Self>) {
        let work = self.work.name().to_owned();
        let groups = self.groups;
        Settings::change(
            |settings| match choice {
                Choice::OpenRouter(model_id) => {
                    if groups == Groups::Agents {
                        settings.agent.chosen = Some(AgentKind::BuiltIn);
                    }
                    match model_id {
                        Some(model_id) => settings.models.insert(work, model_id),
                        None => settings.models.remove(&work),
                    };
                }
                Choice::Agent(kind, model_id) => {
                    settings.agent.chosen = Some(kind);
                    settings.agent.models.entry(kind).or_default().chosen = model_id;
                }
            },
            cx,
        );
    }

    /// The provider, in a grouped menu, and the model; an agent that picks its own has none.
    fn value(&self, cx: &Context<Self>) -> (Option<&'static str>, Option<String>) {
        match self.current(cx) {
            Choice::Agent(kind, _) => {
                let models = cx.global::<Settings>().agent.models.get(&kind);
                let model = models.and_then(|models| models.chosen_model());

                (
                    Some(kind.provider_name()),
                    model.map(|model| model.name.clone()),
                )
            }
            Choice::OpenRouter(chosen) => {
                let automatic = match self.trigger {
                    Trigger::Inline => tr("Auto", "Авто"),
                    Trigger::Field => tr("Automatic", "Автоматически"),
                };
                let model = match (chosen, &self.catalog) {
                    (Some(model_id), Some(catalog)) => catalog
                        .for_work(self.work)
                        .find(|model| model.model_id == model_id)
                        .map_or(automatic, short_name)
                        .to_owned(),
                    (Some(model_id), None) => model_id,
                    (None, _) => automatic.to_owned(),
                };
                let provider = (self.groups == Groups::Agents).then_some(OPENROUTER);

                (provider, Some(model))
            }
        }
    }

    fn button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let (provider, model) = self.value(cx);
        let spoken = [provider, model.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        // Alone, the provider reads as the value, not as the grey name before it.
        let (provider, model) = match (provider, model) {
            (Some(provider), None) => (None, provider.to_owned()),
            (provider, model) => (provider, model.unwrap_or_default()),
        };
        let button = plain_button(
            ("model", self.work as usize),
            format!("{}: {spoken}", self.title),
        )
        .track_focus(&self.focus)
        .gap(px(BUTTON_GAP))
        .on_click(cx.listener(|menu, _, window, cx| {
            if menu.popup.is_some() {
                menu.close(window, cx);
            } else {
                menu.open(window, cx);
            }
        }));
        let button = match self.trigger {
            Trigger::Inline => button
                .h(px(INLINE_HEIGHT))
                .flex_shrink_1()
                .min_w_0()
                // The row of the chat field is narrow, and the model name needs the room.
                .px(px(INLINE_PADDING))
                .rounded(px(6.0)),
            Trigger::Field => button
                .w(px(FIELD_WIDTH))
                .h(px(FIELD_HEIGHT))
                .px(px(12.0))
                .bg(theme::raised())
                .hover(|style| style.bg(theme::track())),
        };

        match self.trigger {
            Trigger::Inline => {
                let is_closed = self.popup.is_none();
                button
                    .when(is_closed, |button| {
                        button.tooltip(move |window, cx| {
                            Tooltip::new(spoken.clone()).build(window, cx)
                        })
                    })
                    .child(whole_provider_label(provider, model))
            }
            Trigger::Field => {
                // Short of room, the provider gives way first: the model tells the choices apart.
                let provider = provider.map(|provider| {
                    div()
                        .min_w(px(PROVIDER_WIDTH))
                        .flex_shrink(PROVIDER_SHRINK)
                        .truncate()
                        .text_color(theme::muted())
                        .child(provider)
                });
                let dot = provider
                    .is_some()
                    .then(|| div().flex_none().text_color(theme::muted()).child("·"));
                button
                    .children(provider)
                    .children(dot)
                    .child(div().min_w_0().truncate().child(model))
                    .child(div().flex_1())
            }
        }
        .child(icon("chevron-down", px(14.0), theme::muted()))
    }

    fn popup_view(&self, popup: &Popup, cx: &mut Context<Self>) -> AnyElement {
        let count = popup.rows.len();
        let rows = uniform_list(
            "model-options",
            count,
            cx.processor(|menu, range: Range<usize>, _, cx| {
                range.map(|index| menu.row(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .h(px(ROW_HEIGHT * count.min(ROWS_SHOWN) as f32));
        let query = self.search.read(cx).value().trim().to_lowercase();
        let has_found = popup.rows.iter().any(|row| row.is_found_by(&query));
        let nothing = (!has_found).then(|| {
            div()
                .h(px(ROW_HEIGHT))
                .px(px(12.0))
                .flex()
                .items_center()
                .text_color(theme::muted())
                .child(tr("Nothing found", "Ничего не найдено"))
        });

        let has_prices = popup
            .rows
            .iter()
            .any(|row| matches!(row, Row::Choice(_, Choice::OpenRouter(Some(_)))));
        let is_unlisted = self.is_unlisted && self.catalog.is_none() && self.has_key != Some(false);
        let note = if is_unlisted {
            Some(account::no_list_text())
        } else {
            has_prices.then(|| price_meaning(self.work))
        };
        let note = note.map(|note| {
            // Among the providers, the note says whom it is about.
            let note = match self.groups {
                Groups::OpenRouter => note.to_owned(),
                Groups::Agents => format!("{OPENROUTER}. {note}"),
            };
            div()
                .px(px(12.0))
                .pt(px(12.0))
                .pb(px(4.0))
                .text_size(px(11.0))
                .line_height(px(16.0))
                .text_color(theme::muted())
                .child(note)
        });

        let surface = popover_surface()
            .w(px(POPUP_WIDTH))
            .p(px(POPUP_GAP))
            .text_size(px(12.0))
            .text_color(theme::text())
            // A press on the padding takes no focus from the search field. This runs after the
            // field, which ignores a press whose default is already prevented.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .capture_action(cx.listener(|menu, _: &MoveUp, _, cx| menu.step(false, cx)))
            .capture_action(cx.listener(|menu, _: &MoveDown, _, cx| menu.step(true, cx)))
            .capture_action(cx.listener(|menu, _: &Escape, window, cx| {
                cx.stop_propagation();
                menu.close(window, cx);
            }))
            .capture_action(cx.listener(|menu, _: &IndentInline, window, cx| {
                menu.close(window, cx);
            }))
            .capture_action(cx.listener(|menu, _: &OutdentInline, window, cx| {
                menu.close(window, cx);
            }))
            .on_mouse_down_out(cx.listener(|menu, _, window, cx| {
                // The menu of the search field (right click) has the focus while it is open, and
                // reaches outside this popup. A press then is its own, and the focus stays in the
                // search, so the next press outside closes this one.
                let search = menu.search.focus_handle(cx);
                if !search.is_focused(window) {
                    window.focus(&search, cx);
                    window.prevent_default();
                    return;
                }
                // The click that closes the list does nothing else, so the button does not reopen it.
                cx.stop_propagation();
                menu.popup = None;
                cx.notify();
            }))
            .child(
                div()
                    .h(px(28.0))
                    .mb(px(8.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(12.0))
                    .bg(theme::raised())
                    .child(icon("search", px(16.0), theme::muted()))
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .px_0()
                            .aria_label(placeholder(self.groups)),
                    )
                    .relative()
                    .child(field_ring(&self.search, 12.0)),
            )
            .child(
                div()
                    // Nothing below the field takes focus from it, where the keys are read.
                    .capture_any_mouse_down(|_, window, _| window.prevent_default())
                    .children(nothing)
                    .child(rows)
                    .children(note),
            );

        drop_in(("models-in", cx.entity_id()), px(0.0), surface).into_any_element()
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(popup) = &self.popup else {
            return div().into_any_element();
        };
        let (label, choice, action) = match popup.rows.get(index) {
            Some(Row::Header(name)) => {
                return div()
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .px(px(12.0))
                    .pb(px(4.0))
                    .flex()
                    .items_end()
                    .text_size(px(11.0))
                    .text_color(theme::muted())
                    .child(name.clone())
                    .into_any_element();
            }
            Some(Row::Choice(label, choice)) => (label.clone(), Some(choice), None),
            Some(Row::Action(label, action)) => (label.clone(), None, Some(*action)),
            None => return div().into_any_element(),
        };
        let is_chosen = choice.is_some_and(|choice| *choice == self.current(cx));
        let is_highlighted = popup.highlighted == Some(index);
        let price = match choice {
            Some(Choice::OpenRouter(Some(model_id))) => self
                .catalog
                .as_ref()
                .and_then(|catalog| catalog.get(model_id))
                .and_then(|model| price_text(model, self.work)),
            _ => None,
        };

        let button = plain_button(("option", index), label.clone())
            .tab_stop(false)
            .aria_selected(is_chosen)
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(12.0))
            .gap(px(8.0))
            .when(action.is_some(), |row| row.text_color(theme::muted()))
            .when(is_highlighted, |row| row.bg(theme::raised()))
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(move |menu, _, window, cx| menu.press(index, window, cx)))
            .child(div().min_w_0().truncate().child(label))
            .children(is_chosen.then(|| {
                icon("check", px(16.0), theme::text())
                    .when(price.is_none(), |check| check.ml_auto())
            }))
            .children(price.map(|price| {
                div()
                    .ml_auto()
                    .flex_none()
                    .text_color(theme::muted())
                    .child(price)
            }));
        let line = (action == Some(Action::AddProvider)).then(|| {
            div()
                .absolute()
                .top_0()
                .left(px(12.0))
                .right(px(12.0))
                .h(px(1.0))
                .bg(theme::line())
        });

        div()
            .relative()
            .w_full()
            .child(button)
            .children(line)
            .into_any_element()
    }
}

impl Render for ModelMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = self.button(cx);
        let popup = self.popup.as_ref().map(|popup| {
            let (place, anchor) = match self.trigger {
                Trigger::Inline => (
                    div().absolute().top(px(-POPUP_GAP)).left_0(),
                    Anchor::BottomLeft,
                ),
                Trigger::Field => (
                    div()
                        .absolute()
                        .top(px(FIELD_HEIGHT + POPUP_GAP))
                        .left(px(FIELD_WIDTH - POPUP_WIDTH)),
                    Anchor::TopLeft,
                ),
            };
            place.child(deferred(
                anchored()
                    .anchor(anchor)
                    .snap_to_window_with_margin(px(POPUP_GAP))
                    .child(self.popup_view(popup, cx)),
            ))
        });

        div()
            .relative()
            .flex()
            .min_w_0()
            .child(button)
            .children(popup)
    }
}

/// "Provider · Model" when both fit whole, else the model alone. The model comes first in a
/// reversed row that wraps, so a provider with no room drops to a second line, which is cut off.
fn whole_provider_label(provider: Option<&'static str>, model: String) -> Div {
    let provider = provider.map(|provider| {
        div()
            .flex_none()
            .flex()
            .gap(px(BUTTON_GAP))
            .text_color(theme::muted())
            .child(provider)
            .child("·")
    });

    div()
        .min_w_0()
        .h(px(LABEL_LINE))
        .line_height(px(LABEL_LINE))
        .overflow_hidden()
        .flex()
        .flex_row_reverse()
        .flex_wrap()
        .content_start()
        .gap_x(px(BUTTON_GAP))
        .child(div().min_w_0().max_w_full().truncate().child(model))
        .children(provider)
}

fn push_group(rows: &mut Vec<Row>, provider: &'static str, group: Vec<Row>) {
    if !group.is_empty() {
        rows.push(Row::Header(provider.into()));
        rows.extend(group);
    }
}

fn placeholder(groups: Groups) -> &'static str {
    match groups {
        Groups::OpenRouter => tr("Find a model", "Найти модель"),
        Groups::Agents => tr("Find a model or provider", "Найти модель или провайдера"),
    }
}

// OpenRouter names a model "Vendor: Model".
fn short_name(model: &Model) -> &str {
    model
        .name
        .split_once(": ")
        .map_or(&model.name, |(_, name)| name)
}

/// `$2`, `$0.10`, `$0.035`.
fn money(micro_dollars: i64) -> String {
    let (whole, part) = (
        micro_dollars / MICRO_PER_DOLLAR,
        micro_dollars % MICRO_PER_DOLLAR,
    );
    if part == 0 {
        return format!("${whole}");
    }
    let mut digits = format!("{part:06}");
    while digits.len() > 2 && digits.ends_with('0') {
        digits.pop();
    }

    format!("${whole}.{digits}")
}

fn price_text(model: &Model, work: Work) -> Option<String> {
    match (&model.price, work) {
        // Picodollars a token are micro-dollars a million tokens.
        (Price::Tokens { input, output, .. }, _) => Some(format!(
            "{} / {}",
            money(i64::try_from(*input).ok()?),
            money(i64::try_from(*output).ok()?)
        )),
        (_, Work::CreateVideo | Work::EditVideo) => {
            let clip = model.price_of(Usage::Video {
                seconds: PRICE_SECONDS,
                resolution: "720p",
                input_video_seconds: 0,
                input_images: 0,
            })?;
            Some(money(clip / i64::from(PRICE_SECONDS)))
        }
        (_, Work::Image) => model.estimate(Usage::Images { inputs: 0 }).map(money),
        (_, Work::Music) => model.estimate(Usage::Song).map(money),
        (_, Work::Sound) => model
            .estimate(Usage::Sound {
                seconds: SECONDS_PER_MINUTE,
            })
            .map(money),
        // The price of a second is rounded up, so an hour of them is a hair above the listed one.
        (_, Work::Transcribe) => model
            .estimate(Usage::Speech {
                seconds: SECONDS_PER_HOUR,
            })
            .map(|hour| money(hour - hour % SHOWN_HOUR_STEP)),
        _ => None,
    }
}

fn price_meaning(work: Work) -> &'static str {
    let (english, russian) = match work {
        Work::Chat | Work::Watch => (
            "Price per million tokens: request / answer",
            "Цена за миллион токенов: запрос / ответ",
        ),
        Work::CreateVideo | Work::EditVideo => (
            "Price per second of 720p video",
            "Цена за секунду видео 720p",
        ),
        Work::Image => (
            "The most one picture can cost",
            "Самая высокая цена одной картинки",
        ),
        Work::Music => ("Price per song or fragment", "Цена за песню или фрагмент"),
        Work::Sound => ("Price per minute of sound", "Цена за минуту звука"),
        Work::Transcribe => ("Price per hour of speech", "Цена за час речи"),
    };

    match Language::current() {
        Language::English => english,
        Language::Russian => russian,
    }
}
