use editor_core::{Video, VideoId};
use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, ObjectFit,
    ParentElement, StatefulInteractiveElement, Styled, StyledImage, Window, div, img, prelude::*,
    px,
};

use super::{EditorView, Overlay, TITLE_HEIGHT};
use crate::language::tr;
use crate::parts::{button, clock_text, icon, popover_surface};
use crate::theme;

const LIST_WIDTH: f32 = 320.0;
const MAX_VIDEOS_HEIGHT: f32 = 420.0;
const COVER_WIDTH: f32 = 28.0;
const COVER_HEIGHT: f32 = 50.0;
const MICROS_PER_SECOND: i64 = 1_000_000;

impl EditorView {
    pub fn toggle_videos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Videos(_))) {
            self.close_overlay(window, cx);
            return;
        }

        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.overlay = Some(Overlay::Videos(focus));
        cx.notify();
    }

    fn open_video(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        self.session
            .update(cx, |session, cx| session.open_video(video_id, window, cx));
    }

    pub(super) fn video_list(&self, focus: &FocusHandle, cx: &mut Context<Self>) -> AnyElement {
        let project = self.session.read(cx).project().clone();
        let videos: Vec<AnyElement> = project
            .videos
            .iter()
            .enumerate()
            .map(|(index, video)| self.video_row(index, video, cx))
            .collect();

        let new_video = action_row("new-video", "plus", tr("New video", "Новое видео")).on_click(
            cx.listener(|editor, _, window, cx| {
                editor.close_overlay(window, cx);
                editor
                    .session
                    .update(cx, |session, cx| session.add_video(window, cx));
            }),
        );
        let files = action_row(
            "project-files",
            "folder",
            tr("Project files", "Файлы проекта"),
        )
        .on_click(cx.listener(|editor, _, window, cx| editor.show_files(window, cx)));

        popover_surface()
            .track_focus(focus)
            .absolute()
            .top(TITLE_HEIGHT)
            .left(px(8.0))
            .w(px(LIST_WIDTH))
            .px(px(8.0))
            .py(px(11.0))
            // Stopped, so a click on the name closes the list instead of opening it again.
            .on_mouse_down_out(cx.listener(|editor, _, window, cx| {
                cx.stop_propagation();
                editor.close_overlay(window, cx);
            }))
            .child(
                div()
                    .id("videos")
                    .max_h(px(MAX_VIDEOS_HEIGHT))
                    .overflow_y_scroll()
                    .children(videos),
            )
            .child(div().m(px(8.0)).h(px(1.0)).bg(theme::line()))
            .child(new_video)
            .child(files)
            .into_any_element()
    }

    fn video_row(&self, index: usize, video: &Video, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let video_id = video.video_id;
        let is_open = video_id == session.video_id();
        let picture = video
            .clips
            .first()
            .and_then(|clip| session.filmstrip(clip.media_id)?.at(clip.source_start))
            .cloned();
        let seconds = video.frame_rate.frames_to_micros(video.duration()) / MICROS_PER_SECOND;

        button(("video", index), video.name.clone())
            .aria_selected(is_open)
            .w_full()
            .h(px(58.0))
            .px(px(8.0))
            .gap(px(12.0))
            .when(is_open, |row| row.bg(theme::raised()))
            .on_click(cx.listener(move |editor, _, window, cx| {
                editor.open_video(video_id, window, cx);
            }))
            .child(
                div()
                    .w(px(COVER_WIDTH))
                    .h(px(COVER_HEIGHT))
                    .flex_none()
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .bg(theme::raised())
                    .children(picture.map(|picture| {
                        img(picture)
                            .size_full()
                            .rounded(px(4.0))
                            .object_fit(ObjectFit::Cover)
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.0))
                            .child(video.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .text_color(theme::muted())
                            .child(clock_text(seconds)),
                    ),
            )
            .when(is_open, |row| {
                row.child(icon("check", px(16.0), theme::text()))
            })
            .into_any_element()
    }
}

fn action_row(id: &'static str, icon_name: &str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    button(id, label)
        .w_full()
        .h(px(32.0))
        .px(px(8.0))
        .gap(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .child(div().w(px(COVER_WIDTH)).flex().justify_center().child(icon(
            icon_name,
            px(16.0),
            theme::text(),
        )))
        .child(label)
}
