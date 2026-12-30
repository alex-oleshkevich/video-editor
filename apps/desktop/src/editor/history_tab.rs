use std::collections::HashMap;

use editor_core::{Author, VideoId};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, IntoElement, ParentElement, Render,
    Styled, Subscription, Window, div, prelude::*, px, uniform_list,
};

use super::history_text::{age_text, sentence};
use crate::language::tr;
use crate::parts::{icon, plain_button, quiet_button};
use crate::projects::day_text;
use crate::session::Session;
use crate::theme;

const ROW_HEIGHT: f32 = 46.0;
const MAX_ROWS: usize = 8;
const MARK_SIZE: f32 = 16.0;

enum Row {
    Day(String),
    Entry(usize),
}

pub struct HistoryTab {
    session: Entity<Session>,
    focus: FocusHandle,
    row_focus: HashMap<(VideoId, usize), (FocusHandle, Subscription)>,
    _session_changed: Subscription,
}

impl HistoryTab {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        Self {
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            focus: cx.focus_handle(),
            row_focus: HashMap::new(),
        }
    }

    fn rows(&self, cx: &Context<Self>) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut last_day = None;
        let session = self.session.read(cx);
        for (index, entry) in session
            .editor()
            .entries(session.video_id())
            .iter()
            .enumerate()
            .rev()
        {
            let day = day_text(entry.at);
            if last_day.as_ref() != Some(&day) {
                rows.push(Row::Day(day.clone()));
                last_day = Some(day);
            }
            rows.push(Row::Entry(index));
        }
        rows
    }

    fn row(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Row::Entry(index) = row else {
            let Row::Day(day) = row else { unreachable!() };
            return div()
                .w_full()
                .h(px(ROW_HEIGHT))
                .px(px(8.0))
                .flex()
                .items_center()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::muted())
                .child(day.clone())
                .into_any_element();
        };
        let index = *index;
        let session = self.session.read(cx);
        let video_id = session.video_id();
        let applied = session.editor().applied(video_id);
        let entry = &session.editor().entries(video_id)[index];
        let step_id = entry.step_id;
        let is_current = index + 1 == applied;
        let is_undone = !session.editor().is_in_effect(video_id, index);
        let text = sentence(&entry.operation);
        let author = match entry.author {
            Author::Person => tr("You", "Вы"),
            Author::Agent(_) => tr("Assistant", "Помощник"),
        };
        let meta = format!("{author}, {}", age_text(entry.at));
        let label = if is_current {
            format!("{text}, {meta}, {}", tr("current step", "текущий шаг"))
        } else if is_undone {
            format!("{text}, {meta}, {}", tr("undone step", "отменённый шаг"))
        } else {
            format!("{text}, {meta}")
        };

        let step = (video_id, index);
        let (focus, _) = self.row_focus.entry(step).or_insert_with(|| {
            let focus = cx.focus_handle().tab_index(0).tab_stop(true);
            let focused = cx.on_focus(&focus, window, |_, _, cx| cx.notify());
            (focus, focused)
        });
        let is_selected = focus.contains_focused(window, cx);
        let focus = focus.clone();

        plain_button(("entry", index), label)
            .track_focus(&focus)
            .aria_selected(is_current)
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(8.0))
            .gap(px(8.0))
            .hover(|row| row.bg(theme::raised()))
            .when(is_current, |row| row.bg(theme::raised()))
            .when(is_selected && !is_current, |row| {
                row.border_1().border_color(theme::muted())
            })
            .on_click(move |_, window, cx| {
                window.focus(&focus, cx);
            })
            .child(
                div()
                    .size(px(MARK_SIZE))
                    .flex_none()
                    .when(is_current, |mark| {
                        mark.child(icon("check", px(MARK_SIZE), theme::text()))
                    })
                    .when(is_undone, |mark| {
                        mark.child(icon("undo", px(MARK_SIZE), theme::muted()))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.0))
                            .when(is_undone, |text| text.text_color(theme::muted()))
                            .child(text),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme::muted())
                            .child(meta),
                    ),
            )
            .when(!is_current && is_selected, |row| {
                row.child(
                    quiet_button(("return", index), tr("Go back", "Вернуться"))
                        .mx_0()
                        .px(px(4.0))
                        .on_click(cx.listener(move |tab, _, window, cx| {
                            cx.stop_propagation();
                            window.focus(&tab.focus, cx);
                            tab.session.update(cx, |session, cx| {
                                let _ = session.return_to(
                                    Author::Person,
                                    video_id,
                                    step_id,
                                    window,
                                    cx,
                                );
                            });
                        })),
                )
            })
            .into_any_element()
    }
}

impl Render for HistoryTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        if rows.is_empty() {
            return div()
                .px(px(8.0))
                .py(px(8.0))
                .text_size(px(13.0))
                .text_color(theme::muted())
                .child(tr(
                    "No changes yet. Every edit shows up here",
                    "Пока нет изменений. Здесь появится каждая правка",
                ))
                .into_any_element();
        }
        let height = ROW_HEIGHT * rows.len().min(MAX_ROWS) as f32;
        div()
            .id("history-list")
            .track_focus(&self.focus)
            .child(
                uniform_list(
                    "history",
                    rows.len(),
                    cx.processor(move |tab, range: std::ops::Range<usize>, window, cx| {
                        rows[range]
                            .iter()
                            .map(|row| tab.row(row, window, cx))
                            .collect()
                    }),
                )
                .w_full()
                .h(px(height)),
            )
            .into_any_element()
    }
}
