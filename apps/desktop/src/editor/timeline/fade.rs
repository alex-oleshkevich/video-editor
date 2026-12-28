use editor_core::{Edge, Item, Operation, SoundItem, Video};
use gpui::{Context, IntoElement, Styled, Window, div, px};

use super::{Drag, ROWS_TOP, TimelineView};
use crate::session::Session;
use crate::theme;

const DOT_SIZE: f32 = 10.0;
const DOT_TOP: f32 = 2.0;
const DOT_REACH: f32 = 8.0;
const USUAL_FADE_MICROS: i64 = 500_000;

/// The dot at the start or the end of the selected sound that is pulled to fade it.
#[derive(Clone, Copy)]
pub(super) struct FadeHandle {
    item: SoundItem,
    edge: Edge,
    x: f32,
    y: f32,
    fade: i64,
    other: i64,
    duration: i64,
}

fn sound_of(session: &Session, video: &Video, item: Item) -> Option<(SoundItem, i64, i64)> {
    let (item, media_id, fades) = match item {
        Item::Clip(clip_id) => {
            let clip = video.placed_clip(clip_id)?.clip;
            (
                SoundItem::ClipId(clip_id),
                clip.media_id,
                (clip.fade_in, clip.fade_out),
            )
        }
        Item::Overlay(overlay_id) => {
            let overlay = video
                .overlays
                .iter()
                .find(|overlay| overlay.overlay_id == overlay_id)?;
            (
                SoundItem::OverlayId(overlay_id),
                overlay.media_id,
                (overlay.fade_in, overlay.fade_out),
            )
        }
        Item::Music(music_id) => {
            let music = video
                .music
                .iter()
                .find(|music| music.music_id == music_id)?;
            (
                SoundItem::MusicId(music_id),
                music.media_id,
                (music.fade_in, music.fade_out),
            )
        }
        Item::Title(_) | Item::Caption(_) | Item::Effect(_) => return None,
    };
    let has_audio = session.project().media(media_id)?.has_audio;

    has_audio.then_some((item, fades.0, fades.1))
}

/// The fade of the one selected sound put on, or taken off.
pub fn toggled_fade(session: &Session, edge: Edge) -> Option<Operation> {
    let video = session.video();
    let &[item] = session.picked().as_slice() else {
        return None;
    };
    let (item_with_sound, fade_in, fade_out) = sound_of(session, video, item)?;
    let (start, end) = video.span(item)?;
    let usual = video
        .frame_rate
        .micros_to_frames(USUAL_FADE_MICROS)
        .min(end - start);
    let toggled = |fade| if fade > 0 { 0 } else { usual };
    let (fade_in, fade_out) = match edge {
        Edge::Start => (toggled(fade_in), fade_out),
        Edge::End => (fade_in, toggled(fade_out)),
    };

    Some(Operation::SetFade {
        video_id: session.video_id(),
        item: item_with_sound,
        fade_in,
        fade_out,
    })
}

impl TimelineView {
    /// The handles of the one selected sound that is in sight.
    pub(super) fn fade_handles(&self, session: &Session) -> Vec<FadeHandle> {
        let video = session.video();
        let picked = session.picked();
        let &[item] = picked.as_slice() else {
            return Vec::new();
        };
        let Some((sound, fade_in, fade_out)) = sound_of(session, video, item) else {
            return Vec::new();
        };
        let rows = super::rows::Rows::of(video);
        let (Some(row), Some((start, end))) = (rows.of_item(video, item), video.span(item)) else {
            return Vec::new();
        };
        let y = self.screen_y(row) + DOT_TOP + DOT_SIZE / 2.0;
        if y < ROWS_TOP {
            return Vec::new();
        }
        let scale = self.scale(video);
        // The dot stays inside the block, clear of the edges that trim.
        let inset = super::HANDLE_WIDTH + DOT_SIZE / 2.0;
        let (left, right) = (scale.x(start) + inset, scale.x(end) - inset);
        if left >= right {
            return Vec::new();
        }
        let at = |frame: i64| scale.x(frame).clamp(left, right);
        let duration = end - start;

        [
            (Edge::Start, at(start + fade_in), fade_in, fade_out),
            (Edge::End, at(end - fade_out), fade_out, fade_in),
        ]
        .map(|(edge, x, fade, other)| FadeHandle {
            item: sound,
            edge,
            x,
            y,
            fade,
            other,
            duration,
        })
        .into()
    }

    /// Starts to pull a fade when the press is on its dot.
    pub(super) fn press_fade(&mut self, (x, y): (f32, f32), cx: &mut Context<Self>) -> bool {
        let handle = self
            .fade_handles(self.session.read(cx))
            .into_iter()
            .find(|handle| (handle.x - x).abs() <= DOT_REACH && (handle.y - y).abs() <= DOT_REACH);
        let Some(handle) = handle else {
            return false;
        };
        self.drag = Some(Drag::Fade {
            handle,
            from_x: x,
            has_started: false,
        });

        true
    }

    pub(super) fn drag_fade(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Fade {
            handle,
            from_x,
            has_started,
        }) = self.drag
        else {
            return;
        };
        let session = self.session.read(cx);
        let by = self.scale(session.video()).frames_in(x - from_x);
        let by = match handle.edge {
            Edge::Start => by,
            Edge::End => -by,
        };
        let fade = (handle.fade + by).clamp(0, handle.duration);
        if !has_started && fade == handle.fade {
            return;
        }
        let (fade_in, fade_out) = match handle.edge {
            Edge::Start => (fade, handle.other),
            Edge::End => (handle.other, fade),
        };
        let operation = Operation::SetFade {
            video_id: session.video_id(),
            item: handle.item,
            fade_in,
            fade_out,
        };
        let steps = session.applied_steps();
        self.session.update(cx, |session, cx| {
            if has_started {
                session.apply_drag(operation, window, cx);
            } else {
                session.apply(operation, window, cx);
            }
        });

        // A refused first step must not make the next one replace an older edit.
        let is_applied = self.session.read(cx).applied_steps() > steps;
        if let Some(Drag::Fade { has_started, .. }) = &mut self.drag {
            *has_started |= is_applied;
        }
    }
}

pub(super) fn fade_dot(handle: FadeHandle) -> impl IntoElement {
    div()
        .absolute()
        .left(px(handle.x - DOT_SIZE / 2.0))
        .top(px(handle.y - ROWS_TOP - DOT_SIZE / 2.0))
        .size(px(DOT_SIZE))
        .rounded(px(DOT_SIZE / 2.0))
        .bg(theme::white())
        .border(px(2.0))
        .border_color(theme::accent())
        .cursor_ew_resize()
}
