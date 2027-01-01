use std::cell::Cell;
use std::f32::consts::TAU;
use std::rc::Rc;

use gpui::{
    Anchor, Bounds, ClickEvent, Context, Entity, FocusHandle, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, PathBuilder, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, canvas, div, point,
    prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::popover::Popover;

use super::EditorView;
use super::history_tab::HistoryTab;
use crate::language::tr;
use crate::parts::{
    BUTTON_SIZE, button, icon, icon_button, is_news, popover_surface, primary_button, window_bar,
    window_bar_group,
};
use crate::session::{ExportSummary, Session};
use crate::theme;

const NAME_CLEARANCE: f32 = 880.0;
const MIN_NAME_WIDTH: f32 = 120.0;
const MAX_NAME_WIDTH: f32 = 420.0;
const RING_RADIUS: f32 = 6.0;
const RING_STEPS: u32 = 48;

pub struct TitleBarView {
    session: Entity<Session>,
    history: Entity<HistoryTab>,
    editor: WeakEntity<EditorView>,
    videos_focus: FocusHandle,
    pub export_status_place: Rc<Cell<Bounds<Pixels>>>,
    _session_changed: Subscription,
}

impl TitleBarView {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut shown = None;

        Self {
            history: cx.new(|cx| HistoryTab::new(session.clone(), cx)),
            _session_changed: cx.observe(&session, move |_, session, cx| {
                let session = session.read(cx);
                let editor = session.editor();
                let video = session.video();
                let now = (
                    video.name.clone(),
                    video.clips.is_empty(),
                    session.export_summary(),
                    session.can_undo(),
                    editor.can_redo(session.video_id()),
                );
                if is_news(&mut shown, now) {
                    cx.notify();
                }
            }),
            session,
            editor,
            videos_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            export_status_place: Rc::default(),
        }
    }

    fn export_status(&self, status: ExportSummary, cx: &mut Context<Self>) -> impl IntoElement {
        let (picture, text) = match status {
            ExportSummary::Percent(percent) => (
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| paint_ring(bounds, percent, window),
                )
                .size(px(16.0))
                .into_any_element(),
                format!("{percent}\u{a0}%"),
            ),
            ExportSummary::Done => (
                icon("check", px(16.0), theme::text()).into_any_element(),
                tr("Ready", "Готово").to_owned(),
            ),
            ExportSummary::Failed => (
                icon("warning", px(16.0), theme::text()).into_any_element(),
                tr("Failed", "Не получилось").to_owned(),
            ),
        };

        let place = self.export_status_place.clone();

        button(
            "export-status",
            format!("{}: {text}", tr("Export", "Экспорт")),
        )
        .relative()
        .mr(px(8.0))
        .h(px(28.0))
        .px(px(8.0))
        .gap(px(8.0))
        .on_click(cx.listener(|bar, _, window, cx| {
            let _ = bar
                .editor
                .update(cx, |editor, cx| editor.toggle_export_queue(window, cx));
        }))
        .child(
            canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .child(picture)
        .child(text)
    }
}

impl Render for TitleBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let name = SharedString::from(session.video().name.clone());
        let export_summary = session.export_summary();
        // The frame controls sit in the middle of the bar, and a long name must end before them.
        let name_width = f32::from(window.viewport_size().width) - NAME_CLEARANCE;
        let name_width = (name_width / 2.0).clamp(MIN_NAME_WIDTH, MAX_NAME_WIDTH);
        let is_empty = session.video().clips.is_empty();
        let can_undo = session.can_undo();
        let can_redo = session.editor().can_redo(session.video_id());
        let step_color = |is_possible| {
            if is_possible {
                theme::text()
            } else {
                theme::wave()
            }
        };
        let status =
            export_summary.map(|summary| self.export_status(summary, cx).into_any_element());
        let history_view = self.history.clone();
        let history_label = tr("History", "История");
        let history = Popover::new("history-popover")
            .anchor(Anchor::TopRight)
            .appearance(false)
            .trigger(
                Button::new("open-history")
                    .ghost()
                    .size(BUTTON_SIZE)
                    .accessibility_label(history_label)
                    .tooltip(history_label)
                    .child(icon("history", px(20.0), theme::text())),
            )
            .content(move |_, _, _| {
                popover_surface()
                    .w(px(320.0))
                    .p(px(8.0))
                    .child(history_view.clone())
            });
        let videos = button("videos", format!("{}: {name}", tr("Videos", "Видео")))
            .track_focus(&self.videos_focus)
            .h(BUTTON_SIZE)
            .ml(px(-3.0))
            .px(px(4.0))
            .gap(px(6.0))
            // The second press lands here when the list of the first click is not drawn yet.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|bar, event: &MouseDownEvent, window, cx| {
                    if event.click_count == 2 {
                        // Or the button takes the focus from the field.
                        window.prevent_default();
                        let _ = bar
                            .editor
                            .update(cx, |editor, cx| editor.rename_open_video(window, cx));
                    }
                }),
            )
            .on_click(cx.listener(|bar, event: &ClickEvent, window, cx| {
                if event.click_count() == 1 {
                    let _ = bar
                        .editor
                        .update(cx, |editor, cx| editor.toggle_videos(window, cx));
                }
            }))
            .child(
                div()
                    .max_w(px(name_width))
                    .truncate()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(name),
            )
            .child(icon("chevron-down", px(14.0), theme::muted()));

        window_bar()
            .child(
                window_bar_group()
                    .child(
                        icon_button(
                            "back",
                            "back",
                            tr("Back to projects", "Назад к проектам"),
                            theme::text(),
                        )
                        .on_click(cx.listener(|bar, _, window, cx| {
                            let _ = bar
                                .editor
                                .update(cx, |editor, cx| editor.show_projects(window, cx));
                        })),
                    )
                    .child(videos),
            )
            .child(
                window_bar_group()
                    .mr(px(12.0))
                    .gap(px(4.0))
                    .children(status)
                    .child(
                        icon_button(
                            "undo",
                            "undo",
                            tr("Undo", "Отменить действие"),
                            step_color(can_undo),
                        )
                        .on_click(cx.listener(|bar, _, window, cx| {
                            bar.session
                                .update(cx, |session, cx| session.undo(window, cx));
                        })),
                    )
                    .child(
                        icon_button(
                            "redo",
                            "redo",
                            tr("Redo", "Повторить действие"),
                            step_color(can_redo),
                        )
                        .on_click(cx.listener(|bar, _, window, cx| {
                            bar.session
                                .update(cx, |session, cx| session.redo(window, cx));
                        })),
                    )
                    .child(history)
                    .when(is_empty, |group| {
                        let hint = tr("Add a clip", "Добавьте клип");
                        group.child(div().ml(px(8.0)).text_color(theme::muted()).child(hint))
                    })
                    .child(
                        primary_button("export", tr("Export", "Экспорт"))
                            .ml(px(12.0))
                            .when(is_empty, |button| button.opacity(0.4))
                            .on_click(cx.listener(|bar, _, window, cx| {
                                let _ = bar
                                    .editor
                                    .update(cx, |editor, cx| editor.open_export(window, cx));
                            })),
                    ),
            )
    }
}

fn paint_ring(bounds: Bounds<Pixels>, percent: u32, window: &mut Window) {
    let center = bounds.center();
    let mut arc = |share: f32, color| {
        let steps = (RING_STEPS as f32 * share).ceil().max(1.0) as u32;
        let mut path = PathBuilder::stroke(px(2.0));

        for step in 0..=steps {
            let angle = TAU * share * step as f32 / steps as f32 - TAU / 4.0;
            let place =
                center + point(px(angle.cos() * RING_RADIUS), px(angle.sin() * RING_RADIUS));
            if step == 0 {
                path.move_to(place);
            } else {
                path.line_to(place);
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    };

    arc(1.0, theme::track());
    if percent > 0 {
        arc(percent.min(100) as f32 / 100.0, theme::accent());
    }
}
