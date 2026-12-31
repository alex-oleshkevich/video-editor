use std::sync::Arc;

use editor_core::{
    Caption, CaptionWord, Clip, ClipBackground, FrameRate, Mask, Media, MediaKind, Overlay,
    PlacedClip, PlacedTransition, Pose, ProgressBar, Property, TrackKind, Video, VideoFrame,
};

use crate::{
    Backdrop, CaptionLayer, ClipLayout, FrameScene, Incoming, LayerLook, MAX_SHOWN_OVERLAYS,
    OverlayPicture, Picture, SaidWords, ScreenColor,
};

const MICROS_PER_SECOND: f32 = 1_000_000.0;
/// A small number of seconds keeps the noise exact in a 32-bit float.
const NOISE_LOOP_MICROS: i64 = 60_000_000;

/// The decoded pictures that one frame of a video is made of.
pub struct SceneFrames<'a> {
    pub clip: Option<ClipFrame<'a>>,
    /// The next clip, while the transition to it runs.
    pub incoming: Option<(ClipFrame<'a>, PlacedTransition<'a>)>,
    pub overlays: Vec<OverlayFrame<'a>>,
}

pub struct ClipFrame<'a> {
    pub placed: PlacedClip<'a>,
    pub frame: Arc<VideoFrame>,
    /// `None` for a clip that fills the frame as it is.
    pub surround: Option<ClipSurround>,
}

/// What a clip needs beside its own picture when it does not simply fill the frame.
pub struct ClipSurround {
    pub screen: ScreenColor,
    pub image: Option<Arc<VideoFrame>>,
    pub mask: Option<Arc<Mask>>,
}

pub struct OverlayFrame<'a> {
    pub overlay: &'a Overlay,
    pub frame: Arc<VideoFrame>,
    pub screen: ScreenColor,
    pub mask: Option<Arc<Mask>>,
}

/// The clip on the screen and the transition that runs over it.
pub fn shown_clip(
    video: &Video,
    frame: i64,
) -> (Option<PlacedClip<'_>>, Option<PlacedTransition<'_>>) {
    if video.tracks.main.is_hidden {
        return (None, None);
    }

    let transition = video
        .placed_transitions()
        .find(|placed| placed.contains(frame));
    let shown = transition
        .map(|placed| placed.from)
        .or_else(|| video.clip_at(frame));
    (shown, transition)
}

/// The overlays on the screen, without the lowest ones when there are too many.
pub fn shown_overlays(video: &Video, frame: i64) -> Vec<&Overlay> {
    let mut shown: Vec<&Overlay> = video
        .overlays
        .iter()
        .filter(|_| !video.tracks.overlays.is_hidden)
        .filter(|overlay| (overlay.start..overlay.start + overlay.duration).contains(&frame))
        .collect();

    shown.split_off(shown.len().saturating_sub(MAX_SHOWN_OVERLAYS))
}

/// Whether the clip does not simply fill the frame.
pub fn needs_surround(clip: &Clip) -> bool {
    let is_moved = clip.camera.is_some()
        || clip.keyframes.iter().any(|keyframe| {
            matches!(
                keyframe.property,
                Property::CenterX
                    | Property::CenterY
                    | Property::ScalePercent
                    | Property::RotationDegrees
                    | Property::OpacityPercent
            )
        });

    clip.placement.is_some() || clip.green_screen.is_some() || clip.is_cut_out || is_moved
}

/// Where in its source a clip is, `frames_in` after its start.
pub fn clip_ticks(video: &Video, media: &Media, clip: &Clip, frames_in: i64) -> i64 {
    let ticks = clip.source_ticks_at(frames_in, video.frame_rate, media.time_base)
        + media.time_base.slack();

    // Under a transition a clip goes past its cut; where the source ends, its last frame stays.
    if media.kind == MediaKind::Video {
        ticks.clamp(0, (media.duration - 1).max(0))
    } else {
        ticks
    }
}

/// An animation starts over; anything else stays on its last picture.
pub fn overlay_ticks(video: &Video, media: &Media, overlay: &Overlay, frames_in: i64) -> i64 {
    if media.kind == MediaKind::Image {
        return 0;
    }

    let played = media
        .time_base
        .ticks_of_frames(frames_in, video.frame_rate, 100);
    let ticks = overlay
        .source_start
        .saturating_add(played + media.time_base.slack());
    if media.is_loop() {
        ticks % media.duration.max(1)
    } else {
        ticks.clamp(0, (media.duration - 1).max(0))
    }
}

/// Everything on the screen at a frame, for an output of this width. A clean one has only the
/// clips and their effects.
pub fn frame_scene<'a>(
    video: &'a Video,
    frame: i64,
    width: u32,
    frames: &'a SceneFrames<'a>,
    is_clean: bool,
) -> FrameScene<'a> {
    let seconds = video.frame_rate.frames_to_micros(frame) % NOISE_LOOP_MICROS;

    FrameScene {
        effect_layers: video
            .effects
            .iter()
            .take_while(|layer| !video.tracks.effects.is_hidden && layer.start <= frame)
            .filter(|layer| frame < layer.end())
            .map(|layer| LayerLook {
                color: layer.color,
                filter: layer.filter,
                effect: layer
                    .effect_at(frame)
                    .filter(|effect| effect.strength_percent > 0),
            })
            .filter(|look| look.effect.is_some() || look.has_grade())
            .collect(),
        progress_bar: video
            .progress_bar
            .filter(|_| !is_clean && !video.tracks.get(TrackKind::Text, 0).is_hidden)
            .map(|bar| {
                (
                    bar,
                    ProgressBar::filled_width(frame, video.duration(), width),
                )
            }),
        picture: frames
            .clip
            .as_ref()
            .map(|clip| clip_picture(clip, frame, video.frame_rate)),
        incoming: frames.incoming.as_ref().map(|(next, placed)| Incoming {
            picture: clip_picture(next, frame, video.frame_rate),
            kind: placed.transition.kind,
            progress: placed.progress(frame),
        }),
        seconds: seconds as f32 / MICROS_PER_SECOND,
        overlays: frames
            .overlays
            .iter()
            .map(|shown| OverlayPicture {
                overlay: shown.overlay,
                pose: shown.overlay.pose_at(frame - shown.overlay.start),
                frame: &shown.frame,
                screen: shown.screen,
                mask: shown.mask.as_deref(),
            })
            .collect(),
        caption: caption_layer(video, frame)
            .filter(|_| !is_clean && !video.tracks.captions.is_hidden),
        titles: video
            .titles_by_track()
            .into_iter()
            .filter(|title| !video.tracks.get(TrackKind::Text, title.track).is_hidden)
            .filter(|_| !is_clean)
            .filter(|title| (title.start..title.start + title.duration).contains(&frame))
            .map(|title| (title, title.pose_at(frame - title.start, video.frame_rate)))
            .collect(),
    }
}

pub fn caption_layer(video: &Video, frame: i64) -> Option<CaptionLayer<'_>> {
    video.caption_at(frame).map(|caption| {
        let (words_said, word_percent) = words_said(caption, frame - caption.start);

        CaptionLayer {
            word_percent,
            keys: caption.key_words(),
            key_look: video.caption_key_look_of(caption),
            text: &caption.text,
            style: video.caption_style_of(caption),
            look: video.caption_look_of(caption),
            progress_percent: ((frame - caption.start) * 100 / caption.duration) as u32,
            words_said,
            words_per_line: video.words_per_line,
            center_y: video.caption_center_y,
        }
    })
}

/// The words said `into` frames after the caption appears, and how much of the one being said has
/// sounded. A word with no frame is never that one: it only stays in the text.
fn words_said(caption: &Caption, into: i64) -> (Option<SaidWords>, u32) {
    let words = &caption.words;
    if words.is_empty() {
        return (None, 0);
    }
    let has_frame = |word: &CaptionWord| word.duration > 0;
    let first = words.iter().position(has_frame);
    let sounding = words
        .iter()
        .rposition(|word| has_frame(word) && word.start <= into);
    // With no word to sound, the whole text stands as said.
    let silent = match first {
        Some(_) => (0, 0),
        None => (words.len(), 100),
    };
    let (count, percent) = sounding.map_or(silent, |index| {
        let word = &words[index];
        let percent = (into - word.start) * 100 / word.duration;

        (index + 1, percent.clamp(0, 100) as u32)
    });
    let said = SaidWords {
        count,
        current: sounding.or(first),
        is_last: sounding == words.iter().rposition(has_frame),
    };

    (Some(said), percent)
}

fn clip_layout<'a>(clip: &Clip, around: &'a ClipSurround, pose: Pose) -> ClipLayout<'a> {
    let backdrop = match (clip.background, &around.image) {
        (Some(ClipBackground::Blur), _) => Backdrop::Blur,
        (Some(ClipBackground::Color { color }), _) => Backdrop::Color(color),
        (Some(ClipBackground::Image { .. }), Some(image)) => Backdrop::Image(image),
        _ => Backdrop::Black,
    };

    ClipLayout {
        placement: clip.placement.unwrap_or_default(),
        pose,
        green_screen: clip.green_screen,
        screen: around.screen,
        mask: around.mask.as_deref(),
        backdrop,
    }
}

/// The clip as it looks at a frame of the video.
fn clip_picture<'a>(shown: &'a ClipFrame, frame: i64, frame_rate: FrameRate) -> Picture<'a> {
    let clip = shown.placed.clip;
    let at = frame - shown.placed.start;

    Picture {
        frame: &shown.frame,
        color: clip.color_at(at),
        filter: clip.filter,
        effect: clip.effect,
        layout: shown
            .surround
            .as_ref()
            .map(|around| clip_layout(clip, around, clip.pose_at(at, frame_rate))),
    }
}
