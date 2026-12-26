use std::collections::HashMap;

use anyhow::Result;
use editor_agent::{Grouping, Limits, Total, dollars};
use editor_core::load_project;
use gpui::{
    App, AppContext, Context, Div, Entity, FontWeight, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, div, px, relative,
};
use gpui_component::input::{Input, InputEvent, InputState};

use super::Settings;
use crate::account;
use crate::files;
use crate::language::{Language, tr};
use crate::parts::{Segmented, icon};
use crate::theme;

const MICRO_PER_DOLLAR: i64 = 1_000_000;
const MICRO_PER_CENT: i64 = 10_000;
// $1,000,000, the most the ledger counts.
const MAX_AMOUNT: i64 = 1_000_000 * MICRO_PER_DOLLAR;
// shortcut: the largest rows only, virtualize when a person wants the long tail.
const ROWS_SHOWN: usize = 50;
const AMOUNT_WIDTH: f32 = 96.0;

const LABELS: [(&str, &str); 4] = [
    ("Per task", "На одну задачу"),
    ("Per project", "На проект"),
    ("Per month", "На месяц"),
    ("Ask if it costs more than", "Спрашивать, если дороже"),
];

const GROUPINGS: [Grouping; 4] = [
    Grouping::Work,
    Grouping::Project,
    Grouping::Model,
    Grouping::Task,
];

const MONTHS: [(&str, &str); 12] = [
    ("January", "январь"),
    ("February", "февраль"),
    ("March", "март"),
    ("April", "апрель"),
    ("May", "май"),
    ("June", "июнь"),
    ("July", "июль"),
    ("August", "август"),
    ("September", "сентябрь"),
    ("October", "октябрь"),
    ("November", "ноябрь"),
    ("December", "декабрь"),
];

struct Spent {
    limits: Limits,
    month: usize,
    month_total: i64,
    rows: Vec<Total>,
    /// Ids of projects and models, as the person knows them.
    names: HashMap<String, String>,
}

enum State {
    Loading,
    Ready(Spent),
    Failed,
}

pub struct BudgetPage {
    state: State,
    grouping: usize,
    amounts: [Entity<InputState>; 4],
    is_invalid: [bool; 4],
    has_failed_to_save: bool,
    loading: Option<Task<()>>,
    _typed: Vec<Subscription>,
}

impl BudgetPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let amounts: [Entity<InputState>; 4] =
            std::array::from_fn(|_| cx.new(|cx| InputState::new(window, cx)));
        let _typed = amounts
            .iter()
            .enumerate()
            .map(|(index, input)| {
                cx.subscribe_in(
                    input,
                    window,
                    move |page, input, event, window, cx| match event {
                        InputEvent::Change => {
                            let text = input.read(cx).value();
                            page.is_invalid[index] = parse_amount(&text).is_none();
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } | InputEvent::Blur => {
                            page.finish(index, window, cx);
                        }
                        InputEvent::Focus => {}
                    },
                )
            })
            .collect();
        // Leaving the page does not blur the field first.
        cx.on_release(|page, cx| {
            let changed = (0..LABELS.len()).filter_map(|index| page.commit(index, cx));
            if let Some(limits) = changed.last() {
                write(limits, cx).detach();
            }
        })
        .detach();
        let mut page = Self {
            state: State::Loading,
            grouping: 0,
            amounts,
            is_invalid: [false; 4],
            has_failed_to_save: false,
            loading: None,
            _typed,
        };
        page.load(window, cx);

        page
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let grouping = GROUPINGS[self.grouping];
        let remembered = cx.global::<Settings>().projects.clone();

        self.loading = Some(cx.spawn_in(window, async move |page, cx| {
            let spent = cx
                .background_spawn(async move { read(grouping, remembered) })
                .await;
            let _ = page.update_in(cx, |page, window, cx| {
                match spent {
                    Ok(spent) => {
                        if matches!(page.state, State::Loading) {
                            page.fill(spent.limits, window, cx);
                        }
                        page.state = State::Ready(spent);
                    }
                    Err(error) => {
                        tracing::warn!(error = format!("{error:#}"), "cannot read the budget");
                        page.state = State::Failed;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn fill(&mut self, limits: Limits, window: &mut Window, cx: &mut Context<Self>) {
        let values = [
            limits.task,
            limits.project,
            limits.month,
            limits.confirm_above,
        ];
        for (input, value) in self.amounts.iter().zip(values) {
            let text = value.map(amount_text).unwrap_or_default();
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    /// The limits to write when the field holds a new, good amount.
    fn commit(&mut self, index: usize, cx: &App) -> Option<Limits> {
        let State::Ready(spent) = &mut self.state else {
            return None;
        };
        let amount = parse_amount(&self.amounts[index].read(cx).value())?;
        let limit = match index {
            0 => &mut spent.limits.task,
            1 => &mut spent.limits.project,
            2 => &mut spent.limits.month,
            _ => &mut spent.limits.confirm_above,
        };
        if *limit == Some(amount) {
            return None;
        }
        *limit = Some(amount);

        Some(spent.limits)
    }

    fn finish(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.amounts[index].clone();
        if let Some(amount) = parse_amount(&input.read(cx).value()) {
            let text = amount_text(amount);
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        let Some(limits) = self.commit(index, cx) else {
            return;
        };
        cx.notify();

        let written = write(limits, cx);
        cx.spawn(async move |page, cx| {
            let written = written.await;
            let _ = page.update(cx, |page, cx| {
                page.has_failed_to_save = written.is_err();
                cx.notify();
            });
        })
        .detach();
    }

    fn header(spent: &Spent) -> Div {
        let (english, russian) = MONTHS[spent.month];
        let limit = spent.limits.month;
        let rest = match (limit, Language::current()) {
            (Some(limit), Language::English) => {
                format!("of {} in {english}", amount_text(limit))
            }
            (Some(limit), Language::Russian) => {
                format!("из {} за {russian}", amount_text(limit))
            }
            (None, Language::English) => format!("in {english}"),
            (None, Language::Russian) => format!("за {russian}"),
        };
        let bar = limit.map(|limit| bar(spent.month_total, limit, theme::accent()).mt(px(12.0)));

        div()
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .text_size(px(24.0))
                    .line_height(px(32.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(dollars(spent.month_total))
                    .child(div().text_color(theme::muted()).child(rest)),
            )
            .children(bar)
    }

    fn limit_row(&self, index: usize) -> Div {
        let (english, russian) = LABELS[index];
        let label = tr(english, russian);
        let error = self.is_invalid[index].then(|| {
            note(tr(
                "Enter an amount in dollars, like 2 or 0.50. Not saved",
                "Введите сумму в долларах, например 2 или 0.50. Не сохранено",
            ))
            .mt(px(4.0))
            .justify_end()
        });

        div()
            .mb(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(15.0)).child(label))
                    .child(
                        div()
                            .w(px(AMOUNT_WIDTH))
                            .h(px(32.0))
                            .px(px(12.0))
                            .flex()
                            .items_center()
                            .rounded(px(8.0))
                            .bg(theme::raised())
                            .child(
                                Input::new(&self.amounts[index])
                                    .appearance(false)
                                    .px_0()
                                    .text_right()
                                    .aria_label(label),
                            ),
                    ),
            )
            .children(error)
    }

    fn where_it_went(&self, spent: &Spent, cx: &mut Context<Self>) -> Div {
        let names = [
            tr("Work", "Работа"),
            tr("Project", "Проект"),
            tr("Model", "Модель"),
            tr("Task", "Задача"),
        ];
        let page = cx.weak_entity();
        let switch = Segmented::new(
            "grouping",
            names,
            self.grouping,
            move |index, window, cx| {
                let _ = page.update(cx, |page, cx| {
                    page.grouping = index;
                    page.load(window, cx);
                    cx.notify();
                });
            },
        );
        let grouping = GROUPINGS[self.grouping];
        let rows = spent.rows.iter().take(ROWS_SHOWN).map(|total| {
            let name = row_name(grouping, total, &spent.names);
            let amount = if total.is_estimate {
                let word = tr("estimate", "оценка");
                format!("{word} {}", dollars(total.micro_dollars))
            } else {
                dollars(total.micro_dollars)
            };

            div()
                .mb(px(16.0))
                .child(
                    div()
                        .mb(px(8.0))
                        .flex()
                        .justify_between()
                        .gap(px(16.0))
                        .text_size(px(15.0))
                        .child(div().min_w_0().truncate().child(name))
                        .child(div().flex_none().child(amount)),
                )
                .child(bar(total.micro_dollars, spent.month_total, theme::muted()))
        });
        let empty = spent.rows.is_empty().then(|| {
            div().text_color(theme::muted()).child(tr(
                "Nothing spent this month yet",
                "В этом месяце ещё ничего не потрачено",
            ))
        });
        let unconfirmed = spent.rows.iter().any(|total| total.is_estimate).then(|| {
            note(tr(
                "An estimate is what was held: OpenRouter did not confirm that price",
                "Оценка — это зарезервированная сумма: OpenRouter не подтвердил цену",
            ))
            .mb(px(16.0))
        });

        div()
            .mt(px(32.0))
            .child(
                div()
                    .mb(px(16.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("Where the money went", "Куда ушли деньги")),
                    )
                    .child(div().w(px(300.0)).child(switch)),
            )
            .children(unconfirmed)
            .children(rows)
            .children(empty)
    }
}

impl Render for BudgetPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let spent = match &self.state {
            State::Ready(spent) => spent,
            State::Loading => {
                return div()
                    .text_color(theme::muted())
                    .child(tr("Reading the budget…", "Читаю бюджет…"));
            }
            State::Failed => {
                return div().child(note(tr(
                    "Could not read the budget file. No paid call is made without it",
                    "Не удалось прочитать файл бюджета. Без него платные вызовы не делаются",
                )));
            }
        };
        let rows: Vec<Div> = (0..LABELS.len())
            .map(|index| self.limit_row(index))
            .collect();
        let not_saved = self.has_failed_to_save.then(|| {
            note(tr(
                "The limit could not be saved. Try again",
                "Не удалось сохранить лимит. Попробуйте ещё раз",
            ))
        });

        div()
            .pb(px(24.0))
            .child(Self::header(spent))
            .child(div().mt(px(32.0)).children(rows).children(not_saved))
            .child(self.where_it_went(spent, cx))
    }
}

fn write(limits: Limits, cx: &App) -> Task<Result<()>> {
    cx.background_spawn(async move {
        account::ledger()?.set_limits_chosen_by_the_person(limits)?;
        Ok(())
    })
}

fn note(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(12.0))
        .text_color(theme::muted())
        .child(icon("warning", px(16.0), theme::text()))
        .child(text.into())
}

fn bar(part: i64, whole: i64, color: gpui::Hsla) -> Div {
    let share = (part as f32 / whole.max(1) as f32).clamp(0.0, 1.0);

    div()
        .h(px(2.0))
        .w_full()
        .bg(theme::track())
        .child(div().h_full().w(relative(share)).bg(color))
}

/// `$2`, `$0.50`.
fn amount_text(micro_dollars: i64) -> String {
    let text = dollars(micro_dollars);
    text.strip_suffix(".00").map_or(text.clone(), str::to_owned)
}

/// Dollars with at most two decimals. No float is involved.
fn parse_amount(text: &str) -> Option<i64> {
    let text = text.trim();
    let text = text.strip_prefix('$').unwrap_or(text).replace(',', ".");
    let (whole, part) = text.split_once('.').unwrap_or((&text, ""));
    let digits = [whole, part].concat();
    if digits.is_empty() || part.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cents = format!("{part:0<2}").parse::<i64>().ok()?;
    let dollars = if whole.is_empty() {
        0
    } else {
        whole.parse::<i64>().ok()?
    };
    let amount = dollars
        .checked_mul(MICRO_PER_DOLLAR)?
        .checked_add(cents * MICRO_PER_CENT)?;

    (amount <= MAX_AMOUNT).then_some(amount)
}

fn row_name(grouping: Grouping, total: &Total, names: &HashMap<String, String>) -> String {
    let named = |id: &str, or: &str| names.get(id).cloned().unwrap_or_else(|| or.to_owned());
    match grouping {
        Grouping::Work => match total.key.as_str() {
            "chat" => tr("Chat with the agent", "Чат с агентом"),
            "watch" => tr("Watching video", "Просмотр видео"),
            "create_video" => tr("Creating video", "Создание видео"),
            "edit_video" => tr("Editing video", "Правка видео"),
            "image" => tr("Pictures", "Картинки"),
            "music" => tr("Music", "Музыка"),
            "sound" => tr("Sound effects", "Звуковые эффекты"),
            other => return other.to_owned(),
        }
        .to_owned(),
        Grouping::Project => named(&total.key, tr("Another project", "Другой проект")),
        Grouping::Model => match total.key.as_str() {
            "claude-code" => "Claude Code".to_owned(),
            "other-agent" => tr("Another agent", "Другой агент").to_owned(),
            model_id => named(model_id, model_id),
        },
        Grouping::Task | Grouping::Month => {
            format!("{} {}", tr("Task of", "Задача от"), total.last_at)
        }
    }
}

fn read(grouping: Grouping, remembered: Vec<std::path::PathBuf>) -> Result<Spent> {
    let ledger = account::ledger()?;
    let month = ledger.current_month()?;
    let mut names = HashMap::new();
    if grouping == Grouping::Project {
        let listed = std::fs::read_dir(files::projects_folder())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path());
        for folder in listed.chain(remembered) {
            if let Ok(project) = load_project(&folder) {
                names.insert(project.project_id.to_string(), project.name);
            }
        }
    }
    if grouping == Grouping::Model
        && let Some(catalog) = account::saved_catalog()
    {
        for model in catalog.models {
            names.insert(model.model_id, model.name);
        }
    }

    Ok(Spent {
        limits: ledger.limits()?,
        month: month
            .rsplit('-')
            .next()
            .and_then(|number| number.parse::<usize>().ok())
            .map_or(0, |number| number.clamp(1, 12) - 1),
        month_total: ledger.spent_this_month()?,
        rows: ledger.totals(grouping, Some(&month))?,
        names,
    })
}
