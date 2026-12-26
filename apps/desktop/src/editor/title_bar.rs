use std::f32::consts::TAU;

use gpui::{
    Bounds, Context, Entity, FontWeight, IntoElement, ParentElement, PathBuilder, Pixels, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, canvas,
    div, point, prelude::*, px,
};

use super::EditorView;
use crate::language::tr;
use crate::parts::{
    BUTTON_SIZE, button, icon, icon_button, is_news, primary_button, window_bar, window_bar_group,
};
use crate::session::{ExportSummary, Session};
use crate::theme;

const RING_RADIUS: f32 = 6.0;
const RING_STEPS: u32 = 48;

pub struct TitleBarView {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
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
            _session_changed: cx.observe(&session, move |_, session, cx| {
                let session = session.read(cx);
                let editor = session.editor();
                let video = session.video();
                let now = (
                    video.name.clone(),
                    video.clips.is_empty(),
                    session.export_summary(),
                    editor.can_undo(session.video_id()),
                    editor.can_redo(session.video_id()),
                );
                if is_news(&mut shown, now) {
                    cx.notify();
                }
            }),
            session,
            editor,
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
            ExportSummary::Failed => (
                icon("warning", px(16.0), theme::text()).into_any_element(),
                tr("Failed", "Не получилось").to_owned(),
            ),
        };

        button(
            "export-status",
            format!("{}: {text}", tr("Export", "Экспорт")),
        )
        .mr(px(8.0))
        .h(px(32.0))
        .px(px(8.0))
        .gap(px(8.0))
        .on_click(cx.listener(|bar, _, _, cx| {
            let _ = bar
                .editor
                .update(cx, |editor, cx| editor.toggle_export_queue(cx));
        }))
        .child(picture)
        .child(text)
    }
}

impl Render for TitleBarView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let name = SharedString::from(session.video().name.clone());
        let export_summary = session.export_summary();
        let is_empty = session.video().clips.is_empty();
        let can_undo = session.editor().can_undo(session.video_id());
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
        let videos = button("videos", format!("{}: {name}", tr("Videos", "Видео")))
            .h(BUTTON_SIZE)
            .ml(px(-3.0))
            .px(px(4.0))
            .gap(px(6.0))
            .on_click(cx.listener(|bar, _, window, cx| {
                let _ = bar
                    .editor
                    .update(cx, |editor, cx| editor.toggle_videos(window, cx));
            }))
            .child(
                div()
                    .max_w(px(420.0))
                    .truncate()
                    .text_size(px(15.0))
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
