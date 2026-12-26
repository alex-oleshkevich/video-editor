use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

use editor_core::{Author, Project};
use editor_engine::video_pictures;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, IntoElement, ObjectFit, ParentElement,
    Render, RenderImage, StatefulInteractiveElement, Styled, StyledImage, Subscription, Window,
    div, img, prelude::*, px, uniform_list,
};

use super::history_text::{age_text, sentence};
use crate::files;
use crate::language::tr;
use crate::parts::{plain_button, quiet_button};
use crate::projects::day_text;
use crate::session::Session;
use crate::theme;

const LIST_WIDTH: f32 = 564.0;
const ROW_HEIGHT: f32 = 44.0;
const TIME_WIDTH: f32 = 52.0;
const PREVIEW_WIDTH: f32 = 324.0;
const PREVIEW_HEIGHT: f32 = 576.0;
const COLUMN_GAP: f32 = 76.0;

enum Row {
    Day(String),
    Entry(usize),
}

pub struct HistoryTab {
    session: Entity<Session>,
    screen_focus: FocusHandle,
    /// The entry under the mouse or chosen with the keyboard.
    shown: Option<usize>,
    /// By the time of the step; `None` is the video before the first one.
    pictures: HashMap<Option<SystemTime>, Option<Arc<RenderImage>>>,
    _session_changed: Subscription,
}

impl HistoryTab {
    pub fn new(
        session: Entity<Session>,
        screen_focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            screen_focus,
            shown: None,
            pictures: HashMap::new(),
        }
    }

    fn rows(&self, cx: &Context<Self>) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut last_day = None;

        let session = self.session.read(cx);
        let entries = session.editor().entries(session.video_id());
        for (index, entry) in entries.iter().enumerate().rev() {
            let day = day_text(entry.at);
            if last_day.as_ref() != Some(&day) {
                rows.push(Row::Day(day.clone()));
                last_day = Some(day);
            }
            rows.push(Row::Entry(index));
        }

        rows
    }

    fn row(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let content = match row {
            Row::Day(day) => div()
                .size_full()
                .px(px(12.0))
                .flex()
                .items_center()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(day.clone())
                .into_any_element(),
            Row::Entry(index) => self.entry_row(*index, cx),
        };

        div()
            .w_full()
            .h(px(ROW_HEIGHT))
            .child(content)
            .into_any_element()
    }

    fn entry_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let applied = session.editor().applied(session.video_id());
        let entry = &session.editor().entries(session.video_id())[index];
        let is_current = index + 1 == applied;
        let is_undone = index >= applied;
        let is_shown = self.shown == Some(index);
        let text = sentence(&entry.operation);
        let author = match entry.author {
            Author::Person => tr("You", "Вы"),
            Author::Agent(_) => tr("Assistant", "Помощник"),
        };
        let time = age_text(entry.at);

        let return_here = (is_shown && !is_current).then(|| {
            quiet_button(("return", index), tr("Return here", "Вернуться сюда"))
                .mx_0()
                .px(px(8.0))
                .on_click(cx.listener(move |tab, _, window, cx| {
                    // The button goes away with this click, and Escape needs a focus.
                    window.focus(&tab.screen_focus, cx);
                    tab.session
                        .update(cx, |session, cx| session.go_to(index + 1, window, cx));
                }))
        });
        let background = if is_current {
            theme::raised()
        } else {
            theme::background()
        };
        let border = if is_shown { theme::wave() } else { background };

        plain_button(("entry", index), text.clone())
            .aria_selected(is_current)
            .w_full()
            .h(px(40.0))
            .px(px(12.0))
            .gap(px(8.0))
            .border_1()
            .border_color(border)
            .bg(background)
            .hover(move |row| row.bg(background))
            .on_hover(cx.listener(move |tab, is_hovered: &bool, _, cx| {
                if *is_hovered {
                    tab.shown = Some(index);
                } else if tab.shown == Some(index) {
                    tab.shown = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |tab, _, _, cx| {
                tab.shown = Some(index);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(TIME_WIDTH))
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(theme::muted())
                    .child(time),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.0))
                    .when(is_undone, |text| text.text_color(theme::muted()))
                    .child(text),
            )
            .children(return_here)
            .child(div().text_color(theme::muted()).child(author))
            .into_any_element()
    }

    fn preview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let (editor, video_id) = (session.editor(), session.video_id());
        let entry = self
            .shown
            .or(editor.applied(video_id).checked_sub(1))
            .and_then(|index| editor.entries(video_id).get(index));
        let step = entry.map(|entry| entry.at);

        if !self.pictures.contains_key(&step) {
            let (project, frame) = match entry {
                Some(entry) => (
                    Arc::new(entry.project_in(session.project())),
                    entry.first_changed_frame(),
                ),
                None => (session.project().clone(), 0),
            };
            self.draw_step(step, project, frame, cx);
        }
        let picture = self.pictures.get(&step).cloned().flatten();

        div()
            .w(px(PREVIEW_WIDTH))
            .h_full()
            .max_h(px(PREVIEW_HEIGHT))
            .flex_none()
            .rounded(px(10.0))
            .overflow_hidden()
            .bg(theme::raised())
            .children(picture.map(|picture| {
                img(picture)
                    .size_full()
                    .rounded(px(10.0))
                    .object_fit(ObjectFit::Cover)
            }))
            .into_any_element()
    }

    /// The step itself, at the place where it changed the video.
    fn draw_step(
        &mut self,
        step: Option<SystemTime>,
        project: Arc<Project>,
        frame: i64,
        cx: &mut Context<Self>,
    ) {
        self.pictures.insert(step, None);
        let session = self.session.read(cx);
        let (folder, video_id) = (session.folder().to_owned(), session.video_id());

        cx.spawn(async move |tab, cx| {
            let drawn = cx
                .background_spawn(async move {
                    let (width, height) = (PREVIEW_WIDTH as u32 * 2, PREVIEW_HEIGHT as u32 * 2);
                    video_pictures(folder, project, video_id, &[frame], width, height)
                })
                .await;
            let picture = match drawn {
                Ok(pictures) => pictures.into_iter().next().and_then(|picture| {
                    files::render_image(picture.width, picture.height, picture.bgra)
                }),
                Err(error) => {
                    tracing::warn!(error = format!("{error:#}"), "cannot draw a history step");
                    return;
                }
            };

            let _ = tab.update(cx, |tab, cx| {
                tab.pictures.insert(step, picture);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for HistoryTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        if rows.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(15.0))
                .text_color(theme::muted())
                .child(tr(
                    "No changes yet. Every edit shows up here",
                    "Пока нет изменений. Здесь появится каждая правка",
                ));
        }

        let list = uniform_list(
            "history",
            rows.len(),
            cx.processor(move |tab, range: std::ops::Range<usize>, _, cx| {
                rows[range].iter().map(|row| tab.row(row, cx)).collect()
            }),
        )
        .w(px(LIST_WIDTH))
        .h_full();
        let preview = self.preview(cx);

        div()
            .size_full()
            .pt(px(28.0))
            .flex()
            .justify_center()
            .items_start()
            .gap(px(COLUMN_GAP))
            .child(list)
            .child(preview)
    }
}
