use std::collections::BTreeMap;
use std::sync::Arc;

use editor_agent::{Catalog, Model, Price, Usage, Work};
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, ScrollStrategy, StatefulInteractiveElement, Styled, Subscription,
    UniformListScrollHandle, Window, anchored, deferred, div, prelude::*, px, uniform_list,
};
use gpui_component::input::{
    Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};

use super::Settings;
use crate::account;
use crate::language::{Label, Language, tr};
use crate::parts::{drop_in, field_ring, icon, plain_button, popover_surface};
use crate::theme;

const TRIGGER_WIDTH: f32 = 220.0;
const TRIGGER_HEIGHT: f32 = 32.0;
const POPUP_WIDTH: f32 = 344.0;
const POPUP_GAP: f32 = 8.0;
const OPTION_HEIGHT: f32 = 40.0;
const OPTIONS_SHOWN: usize = 7;
const MICRO_PER_DOLLAR: i64 = 1_000_000;
const PRICE_SECONDS: u32 = 10;
const SECONDS_PER_MINUTE: u32 = 60;
const SECONDS_PER_HOUR: u32 = 3_600;
// Tenths of a cent.
const SHOWN_HOUR_STEP: i64 = 1_000;

const WORKS: [(Work, Label); 8] = [
    (Work::Chat, Label("Chat and editing", "Чат и монтаж")),
    (Work::Watch, Label("Watching video", "Просмотр видео")),
    (Work::CreateVideo, Label("Creating video", "Создание видео")),
    (Work::EditVideo, Label("Editing video", "Правка видео")),
    (Work::Image, Label("Pictures", "Картинки")),
    (Work::Music, Label("Music", "Музыка")),
    (Work::Sound, Label("Sound effects", "Звуковые эффекты")),
    (
        Work::Transcribe,
        Label("Speech recognition", "Распознавание речи"),
    ),
];

enum List {
    Loading,
    Fresh(Arc<Catalog>),
    /// The saved copy, because OpenRouter does not answer.
    Saved(Arc<Catalog>),
    Failed,
}

struct Popup {
    row: usize,
    /// `None` is "Automatic", then the ids of the models that match the search.
    options: Vec<Option<String>>,
    highlighted: usize,
}

pub struct ModelsPage {
    list: List,
    popup: Option<Popup>,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    triggers: [FocusHandle; WORKS.len()],
    _typed: Subscription,
}

impl ModelsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr("Find a model", "Найти модель")));
        let _typed = cx.subscribe_in(&search, window, |page, _, event, window, cx| match event {
            InputEvent::Change => page.filter(cx),
            InputEvent::PressEnter { .. } => page.choose_highlighted(window, cx),
            _ => {}
        });
        let mut page = Self {
            list: List::Loading,
            popup: None,
            search,
            scroll: UniformListScrollHandle::new(),
            triggers: std::array::from_fn(|_| cx.focus_handle().tab_index(0).tab_stop(true)),
            _typed,
        };
        page.load(cx);

        page
    }

    /// The saved list shows at once; a fresh one replaces it when it comes.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.list = List::Loading;
        cx.spawn(async move |page, cx| {
            let saved = cx
                .background_spawn(async { account::saved_catalog().map(Arc::new) })
                .await;
            let is_fresh = saved.as_deref().is_some_and(account::is_fresh);
            if let Some(saved) = saved.clone() {
                let _ = page.update(cx, |page, cx| page.show(List::Fresh(saved), cx));
            }
            if is_fresh {
                return;
            }

            let fetched = cx
                .background_spawn(async { account::fetch_catalog(&account::client(None)?) })
                .await;
            let list = match (fetched, saved) {
                (Ok(catalog), _) => List::Fresh(Arc::new(catalog)),
                (Err(_), Some(saved)) => List::Saved(saved),
                (Err(_), None) => List::Failed,
            };
            let _ = page.update(cx, |page, cx| page.show(list, cx));
        })
        .detach();
    }

    fn show(&mut self, list: List, cx: &mut Context<Self>) {
        self.list = list;
        self.filter(cx);
        cx.notify();
    }

    fn catalog(&self) -> Option<&Catalog> {
        match &self.list {
            List::Fresh(catalog) | List::Saved(catalog) => Some(catalog),
            List::Loading | List::Failed => None,
        }
    }

    fn options(&self, work: Work, cx: &Context<Self>) -> Vec<Option<String>> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let Some(catalog) = self.catalog() else {
            return Vec::new();
        };
        let mut models: Vec<&Model> = catalog
            .for_work(work)
            .filter(|model| model.name.to_lowercase().contains(&query))
            .collect();
        // The models that "Automatic" takes come first, then the rest by name.
        let preferred = work.preferred();
        models.sort_by_cached_key(|model| {
            let place = preferred.iter().position(|&id| id == model.model_id);
            (
                place.unwrap_or(preferred.len()),
                short_name(model).to_lowercase(),
            )
        });

        let automatic = tr("Automatic", "Автоматически").to_lowercase();
        automatic
            .contains(&query)
            .then_some(None)
            .into_iter()
            .chain(models.into_iter().map(|model| Some(model.model_id.clone())))
            .collect()
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.popup.as_ref().map(|popup| popup.row) else {
            return;
        };
        let options = self.options(WORKS[row].0, cx);
        self.popup = Some(Popup {
            row,
            options,
            highlighted: 0,
        });
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn open(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.focus(window, cx);
        });
        let work = WORKS[row].0;
        let options = self.options(work, cx);
        let chosen = cx.global::<Settings>().models.get(work.name());
        let highlighted = options
            .iter()
            .position(|option| option.as_ref() == chosen)
            .unwrap_or(0);
        self.scroll
            .scroll_to_item(highlighted, ScrollStrategy::Center);
        self.popup = Some(Popup {
            row,
            options,
            highlighted,
        });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popup) = self.popup.take() {
            window.focus(&self.triggers[popup.row], cx);
            cx.notify();
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.popup {
            let last = popup.options.len().saturating_sub(1);
            popup.highlighted = popup.highlighted.saturating_add_signed(by).min(last);
            self.scroll
                .scroll_to_item(popup.highlighted, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn choose(&mut self, model_id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.popup.as_ref().map(|popup| popup.row) else {
            return;
        };
        let work = WORKS[row].0.name().to_owned();
        Settings::change(
            |settings| match model_id {
                Some(model_id) => {
                    settings.models.insert(work, model_id);
                }
                None => {
                    settings.models.remove(&work);
                }
            },
            cx,
        );
        self.close(window, cx);
    }

    fn choose_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let option = self
            .popup
            .as_ref()
            .and_then(|popup| popup.options.get(popup.highlighted).cloned());
        if let Some(option) = option {
            self.choose(option, window, cx);
        }
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> Div {
        let (work, label) = WORKS[row];
        let chosen = cx.global::<Settings>().models.get(work.name());
        let listed = chosen.and_then(|model_id| {
            self.catalog()?
                .for_work(work)
                .find(|model| &model.model_id == model_id)
        });
        let is_gone = chosen.is_some() && listed.is_none() && self.catalog().is_some();
        let value = match listed {
            Some(model) => short_name(model).to_owned(),
            None => tr("Automatic", "Автоматически").to_owned(),
        };
        let is_open = self.popup.as_ref().is_some_and(|popup| popup.row == row);

        let trigger = plain_button(("model", row), format!("{}: {value}", label.text()))
            .track_focus(&self.triggers[row])
            .w(px(TRIGGER_WIDTH))
            .h(px(TRIGGER_HEIGHT))
            .px(px(12.0))
            .justify_between()
            .gap(px(8.0))
            .bg(theme::raised())
            .hover(|style| style.bg(theme::track()))
            .on_click(cx.listener(move |page, _, window, cx| {
                if is_open {
                    page.close(window, cx);
                } else {
                    page.open(row, window, cx);
                }
            }))
            .child(div().min_w_0().truncate().child(value))
            .child(icon("chevron-down", px(14.0), theme::muted()));
        let popup = is_open.then(|| {
            div()
                .absolute()
                .top(px(TRIGGER_HEIGHT + POPUP_GAP))
                .left(px(TRIGGER_WIDTH - POPUP_WIDTH))
                .child(deferred(
                    anchored()
                        .snap_to_window_with_margin(px(POPUP_GAP))
                        .child(self.popup_view(cx)),
                ))
        });
        let gone = is_gone.then(|| {
            div()
                .mt(px(4.0))
                .flex()
                .justify_end()
                .items_center()
                .gap(px(8.0))
                .text_size(px(11.0))
                .text_color(theme::muted())
                .child(icon("warning", px(16.0), theme::text()))
                .child(tr(
                    "The chosen model is no longer listed, so Automatic is used",
                    "Выбранной модели больше нет в списке, работает «Автоматически»",
                ))
        });

        div()
            .mb(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(12.0)).child(label.text()))
                    .child(div().relative().child(trigger).children(popup)),
            )
            .children(gone)
    }

    fn popup_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(popup) = &self.popup else {
            return div().into_any_element();
        };
        let work = WORKS[popup.row].0;
        let count = popup.options.len();
        let options = uniform_list(
            "model-options",
            count,
            cx.processor(move |page, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| page.option(index, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .h(px(OPTION_HEIGHT * count.min(OPTIONS_SHOWN) as f32));
        let nothing = (count == 0).then(|| {
            div()
                .h(px(OPTION_HEIGHT))
                .px(px(12.0))
                .flex()
                .items_center()
                .text_color(theme::muted())
                .child(tr("Nothing found", "Ничего не найдено"))
        });

        let surface = popover_surface()
            .w(px(POPUP_WIDTH))
            .p(px(POPUP_GAP))
            .capture_action(cx.listener(|page, _: &MoveUp, _, cx| page.step(-1, cx)))
            .capture_action(cx.listener(|page, _: &MoveDown, _, cx| page.step(1, cx)))
            .capture_action(cx.listener(|page, _: &Escape, window, cx| {
                cx.stop_propagation();
                page.close(window, cx);
            }))
            .capture_action(cx.listener(|page, _: &IndentInline, window, cx| {
                page.close(window, cx);
            }))
            .capture_action(cx.listener(|page, _: &OutdentInline, window, cx| {
                page.close(window, cx);
            }))
            .on_mouse_down_out(cx.listener(|page, _, _, cx| {
                page.popup = None;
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
                            .aria_label(tr("Find a model", "Найти модель")),
                    )
                    .relative()
                    .child(field_ring(&self.search, 12.0)),
            )
            .child(options)
            .children(nothing)
            .child(
                div()
                    .px(px(12.0))
                    .pt(px(12.0))
                    .pb(px(4.0))
                    .text_size(px(11.0))
                    .line_height(px(16.0))
                    .text_color(theme::muted())
                    .child(price_meaning(work)),
            );

        drop_in(("models-in", popup.row), px(0.0), surface).into_any_element()
    }

    fn option(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(popup) = &self.popup else {
            return div().into_any_element();
        };
        let work = WORKS[popup.row].0;
        let option = popup.options.get(index).cloned().flatten();
        let model = option.as_deref().and_then(|id| self.catalog()?.get(id));
        let name = match model {
            Some(model) => short_name(model).to_owned(),
            None => tr("Automatic", "Автоматически").to_owned(),
        };
        let chosen = cx.global::<Settings>().models.get(work.name());
        let is_chosen = option.as_ref() == chosen;
        let price = model.and_then(|model| price_text(model, work));
        let is_highlighted = popup.highlighted == index;

        plain_button(("option", index), name.clone())
            .tab_stop(false)
            .aria_selected(is_chosen)
            .w_full()
            .h(px(OPTION_HEIGHT))
            .px(px(12.0))
            .gap(px(8.0))
            .rounded(px(12.0))
            .when(is_highlighted, |row| row.bg(theme::raised()))
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(move |page, _, window, cx| {
                page.choose(option.clone(), window, cx);
            }))
            .child(div().min_w_0().truncate().text_size(px(12.0)).child(name))
            .children(is_chosen.then(|| icon("check", px(16.0), theme::text())))
            .children(price.map(|price| {
                div()
                    .ml_auto()
                    .flex_none()
                    .text_color(theme::muted())
                    .child(price)
            }))
            .into_any_element()
    }

    fn state_note(&self, cx: &mut Context<Self>) -> Option<Div> {
        let text = match &self.list {
            List::Fresh(_) => return None,
            List::Loading => tr("Getting the list of models…", "Получаю список моделей…"),
            List::Saved(_) => tr(
                "No connection. This is the list saved earlier",
                "Нет связи. Это сохранённый раньше список",
            ),
            List::Failed => tr(
                "No connection, so there is no list of models yet. Check the network and try again",
                "Нет связи, поэтому списка моделей пока нет. Проверьте сеть и повторите",
            ),
        };
        let mark =
            (!matches!(self.list, List::Loading)).then(|| icon("warning", px(16.0), theme::text()));
        let retry = matches!(self.list, List::Failed | List::Saved(_)).then(|| {
            let label = tr("Try again", "Повторить");
            crate::parts::quiet_button("retry-models", label)
                .ml_auto()
                .on_click(cx.listener(|page, _, _, cx| {
                    page.load(cx);
                    cx.notify();
                }))
        });

        Some(
            div()
                .mb(px(16.0))
                .min_h(px(28.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_color(theme::muted())
                .children(mark)
                .child(text)
                .children(retry),
        )
    }
}

impl Render for ModelsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = self.state_note(cx);
        let rows: Vec<Div> = (0..WORKS.len()).map(|row| self.row(row, cx)).collect();

        div().children(rows).children(note)
    }
}

/// What the chat input shows for the model the built-in agent answers with.
pub fn chat_model_name(catalog: Option<&Catalog>, chosen: &BTreeMap<String, String>) -> String {
    let Some(model_id) = chosen.get(Work::Chat.name()) else {
        return tr("Auto", "Авто").to_owned();
    };
    let Some(catalog) = catalog else {
        return model_id.clone();
    };

    catalog
        .for_work(Work::Chat)
        .find(|model| &model.model_id == model_id)
        .map_or(tr("Auto", "Авто"), short_name)
        .to_owned()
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
