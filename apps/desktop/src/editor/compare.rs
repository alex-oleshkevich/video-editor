use std::path::PathBuf;
use std::sync::Arc;

use editor_core::{Project, VideoId};
use editor_engine::video_pictures;
use gpui::{
    AnyElement, AppContext, Bounds, Context, Corners, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Pixels, Point, RenderImage, Styled, Window, div,
    point, px, size,
};

use super::preview::CORNER_RADIUS;
use super::preview::PreviewView;
use crate::files;
use crate::language::tr;
use crate::parts::plain_button;
use crate::theme;

const HANDLE: Pixels = px(32.0);
// How far one press of an arrow key moves the divider.
const KEY_STEP: f32 = 0.05;
const LABEL_ROOM: Pixels = px(64.0);
const LABEL_INSET: Pixels = px(12.0);

/// The picture before a change on the left of a divider, the current one on the right.
pub struct Compare {
    /// The snapshot and the video that the picture belongs to.
    of: Option<(Arc<Project>, VideoId)>,
    /// The frame number and picture size the old picture was asked for.
    wanted: Option<(i64, (u32, u32))>,
    picture: Option<Arc<RenderImage>>,
    is_rendering: bool,
    split: f32,
    pub is_splitting: bool,
}

impl Default for Compare {
    fn default() -> Self {
        Self {
            of: None,
            wanted: None,
            picture: None,
            is_rendering: false,
            split: 0.5,
            is_splitting: false,
        }
    }
}

impl Compare {
    /// Renders the old frame off the UI thread, one at a time, for what is on the screen now.
    pub fn render_before(
        &mut self,
        (folder, project, video_id): (PathBuf, Arc<Project>, VideoId),
        frame: i64,
        place: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<PreviewView>,
    ) {
        if !self.is_of(&project, video_id) {
            *self = Self {
                of: Some((project.clone(), video_id)),
                split: self.split,
                ..Self::default()
            };
        }
        let scale = window.scale_factor();
        let pixels = |length: Pixels| (f32::from(length) * scale).round() as u32;
        let wanted = (frame, (pixels(place.size.width), pixels(place.size.height)));
        if self.is_rendering || self.wanted == Some(wanted) || wanted.1.0 == 0 {
            return;
        }
        self.wanted = Some(wanted);
        self.is_rendering = true;

        let snapshot = project.clone();
        cx.spawn(async move |preview, cx| {
            let (frame, (width, height)) = wanted;
            let picture = cx
                .background_spawn(async move {
                    video_pictures(folder, project, video_id, &[frame], width, height)
                        .ok()?
                        .pop()
                        .and_then(|p| files::render_image(p.width, p.height, p.bgra))
                })
                .await;
            let _ = preview.update(cx, |preview, cx| {
                let compare = &preview.compare;
                if !compare.is_of(&snapshot, video_id) || compare.wanted != Some(wanted) {
                    return;
                }
                preview.compare.picture = picture;
                preview.compare.is_rendering = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn is_of(&self, project: &Arc<Project>, video_id: VideoId) -> bool {
        self.of
            .as_ref()
            .is_some_and(|(of, id)| Arc::ptr_eq(of, project) && *id == video_id)
    }

    pub fn move_to(&mut self, x: Pixels, place: Bounds<Pixels>) {
        self.split = ((x - place.left()) / place.size.width).clamp(0.0, 1.0);
    }

    /// The old picture and the divider, over the current picture.
    pub fn painter(&self) -> impl FnOnce(Bounds<Pixels>, &mut Window) + use<> {
        let (picture, split) = (self.picture.clone(), self.split);

        move |place, window| {
            let Some(picture) = picture else {
                return;
            };
            let width = place.size.width * split;
            let mask = gpui::ContentMask {
                bounds: Bounds::new(place.origin, size(width, place.size.height)),
            };
            window.with_content_mask(Some(mask), |window| {
                let corners = Corners::all(CORNER_RADIUS);
                if let Err(error) = window.paint_image(place, place, corners, picture, 0, false) {
                    tracing::warn!(%error, "cannot draw the picture");
                }
            });
            let at = point(place.left() + width, place.top());
            window.paint_quad(gpui::fill(
                Bounds::new(at, size(px(2.0), place.size.height)),
                theme::white(),
            ));
        }
    }

    /// The labels and the handle; `origin` is where the preview itself starts in the window.
    pub fn parts(
        &self,
        place: Bounds<Pixels>,
        origin: Point<Pixels>,
        cx: &mut Context<PreviewView>,
    ) -> Vec<AnyElement> {
        let left = place.left() - origin.x;
        let top = place.top() - origin.y;
        let label = |x: Pixels, text: &'static str| {
            div()
                .absolute()
                .left(x)
                .top(top + LABEL_INSET)
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(8.0))
                .bg(theme::shade())
                .text_size(px(11.0))
                .child(text)
                .into_any_element()
        };
        let handle = plain_button(
            "compare-divider",
            tr(
                "Divider of before and after, move with the arrow keys",
                "Граница «было» и «стало», двигайте стрелками",
            ),
        )
        // The arrows belong to it, not to the playhead.
        .key_context("Slider")
        .absolute()
        .left(left + place.size.width * self.split - HANDLE / 2.0)
        .top(top + (place.size.height - HANDLE) / 2.0)
        .size(HANDLE)
        .justify_center()
        .rounded_full()
        .bg(theme::white())
        .text_color(theme::black())
        .text_size(px(20.0))
        .child("‹›")
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|preview, _, _, cx| {
                cx.stop_propagation();
                preview.compare.is_splitting = true;
                cx.notify();
            }),
        )
        .on_key_down(cx.listener(|preview, event: &KeyDownEvent, _, cx| {
            let step = match event.keystroke.key.as_str() {
                "left" => -KEY_STEP,
                "right" => KEY_STEP,
                _ => return,
            };
            cx.stop_propagation();
            let split = &mut preview.compare.split;
            *split = (*split + step).clamp(0.0, 1.0);
            cx.notify();
        }))
        .into_any_element();

        vec![
            label(left + LABEL_INSET, tr("Before", "Было")),
            label(left + place.size.width - LABEL_ROOM, tr("After", "Стало")),
            handle,
        ]
    }
}
