use editor_core::ItemChange;
use gpui::{
    App, Context, Div, Entity, IntoElement, ParentElement, PathBuilder, Pixels, Point, Render, Styled,
    Subscription, Window, canvas, div, px,
};

use super::{FRAME_PADDING, HINT_PADDING, Item, PreviewView, corners};
use crate::agent_layer::{AgentLayer, Turn, cursor, is_label_flipped, keep_inside};
use crate::editor::is_timeline_shown;
use crate::language::tr;
use crate::settings::Settings;
use crate::theme;

const OUTLINE_WIDTH: Pixels = px(2.0);
const RESTING_OPACITY: f32 = 0.6;
const CURSOR_SPACING: f32 = 48.0;

impl PreviewView {
    fn export_cursor(&self, edit_y: Option<f32>, cx: &App) -> Option<Div> {
        let (platform, percent) = self.session.read(cx).agent_export_progress()?;
        if self.is_covered(cx) {
            return None;
        }

        let width = f32::from(self.area_size.width);
        let height = f32::from(self.area_size.height);
        let inset = f32::from(HINT_PADDING);
        let corner = self.place.origin - self.origin;
        let mut x = f32::from(corner.x) + inset;
        let mut label = format!("{} {platform} · {percent}%", tr("Exporting", "Экспорт"));
        if is_label_flipped(&label, x, width) {
            x = inset;
            if is_label_flipped(&label, x, width) {
                label = format!("{percent}%");
            }
        }

        let mut y = f32::from(corner.y) + inset;
        if let Some(edit_y) = edit_y
            && (edit_y - y).abs() < CURSOR_SPACING
        {
            y = edit_y + CURSOR_SPACING;
        }

        let at = keep_inside((x, y), (inset, inset), (width, height));
        Some(cursor(at, Some(label.into()), false, 1.0))
    }

    /// Where the changed things are on the picture now.
    fn changed_frames(
        &mut self,
        changes: &[ItemChange],
        cx: &Context<Self>,
    ) -> Vec<[Point<Pixels>; 4]> {
        if self.is_covered(cx) {
            return Vec::new();
        }
        let is_changed = |item| changes.iter().any(|change| change.item == item);
        let mut frames: Vec<_> = self
            .items_on_screen(cx)
            .iter()
            .filter(|item| {
                is_changed(match item {
                    Item::Clip(clip, ..) => editor_core::Item::Clip(clip.clip_id),
                    Item::Title(title) => editor_core::Item::Title(title.title_id),
                    Item::Overlay(overlay, ..) => editor_core::Item::Overlay(overlay.overlay_id),
                })
            })
            .map(|item| self.item_corners(item))
            .collect();
        let caption = self.caption_box(cx);
        if let Some((_, bounds)) =
            caption.filter(|(caption_id, _)| is_changed(editor_core::Item::Caption(*caption_id)))
        {
            frames.push(corners(bounds.dilate(FRAME_PADDING)));
        }

        frames
    }
}

/// What the agent changes, marked over the picture and never in it. It is a view of its own: an
/// animation leaves the preview as it was.
pub struct AgentOutline {
    layer: Entity<AgentLayer>,
    preview: Entity<PreviewView>,
    /// Where the cursor was drawn last.
    cursor: Option<Point<Pixels>>,
    _changed: [Subscription; 3],
}

impl AgentOutline {
    pub fn new(
        layer: Entity<AgentLayer>,
        preview: Entity<PreviewView>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _changed: [
                cx.observe(&layer, |_, _, cx| cx.notify()),
                cx.observe(&preview, |_, _, cx| cx.notify()),
                cx.observe_global::<Settings>(|_, cx| cx.notify()),
            ],
            layer,
            preview,
            cursor: None,
        }
    }
}

impl Render for AgentOutline {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let marks = div().size_full().relative();
        let layer = self.layer.read(cx);
        let Some(show) = &layer.show else {
            self.cursor = None;
            return marks.children(self.preview.read(cx).export_cursor(None, cx));
        };
        let (changes, since, label) = (show.changes.clone(), show.since, show.label.clone());
        let (is_over, is_glow, turn) = (show.is_over(), show.is_glow, layer.turn);
        let is_still = cx.reduce_motion();
        if !is_over && !is_still {
            window.request_animation_frame();
        }
        let opacity = if is_still {
            1.0
        } else {
            show.brightness(since.elapsed())
        };
        let frames = if is_over {
            Vec::new()
        } else {
            self.preview
                .update(cx, |preview, cx| preview.changed_frames(&changes, cx))
        };

        // With the timeline shown the cursor is there.
        if matches!(turn, Turn::Halted(_)) || is_glow || is_timeline_shown(cx) {
            self.cursor = None;
        } else if let Some(frame) = frames.first() {
            self.cursor = Some(frame[2]);
        }
        let is_resting = is_over && matches!(turn, Turn::Working(_));
        let preview = self.preview.read(cx);
        let width = f32::from(preview.area_size.width);
        let position = self
            .cursor
            .filter(|_| is_resting || !frames.is_empty())
            .map(|corner| {
                let at = corner - preview.origin;
                let height = f32::from(preview.area_size.height);
                keep_inside(
                    (f32::from(at.x), f32::from(at.y)),
                    (0.0, 0.0),
                    (width, height),
                )
            });
        let edit_y = position.filter(|_| !is_resting).map(|at| at.1);
        let export = preview.export_cursor(edit_y, cx);
        let pointer = position
            .filter(|_| !is_resting || export.is_none())
            .map(|at| {
                if is_resting {
                    return cursor(at, None, false, RESTING_OPACITY);
                }
                let is_flipped = is_label_flipped(&label, at.0, width);
                cursor(at, Some(label), is_flipped, 1.0)
            });
        let outlines = canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                for frame in &frames {
                    let mut path = PathBuilder::stroke(OUTLINE_WIDTH);
                    path.move_to(frame[0]);
                    for corner in &frame[1..] {
                        path.line_to(*corner);
                    }
                    path.line_to(frame[0]);
                    if let Ok(path) = path.build() {
                        window.paint_path(path, theme::agent().opacity(opacity));
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        marks.child(outlines).children(pointer).children(export)
    }
}
