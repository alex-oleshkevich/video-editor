use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::animation::{Camera, CameraKind, Property};
use crate::look::{Outline, TextLook};
use crate::project::{
    CaptionStyle, ColorAdjustment, Transition, TransitionKind, TransitionSound, Video,
};
use crate::time::FrameRate;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VideoStyle {
    Calm,
    Upbeat,
    Film,
    Clean,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StyleOverride {
    pub color: bool,
    pub transition: bool,
    pub camera: bool,
}

impl VideoStyle {
    fn grade(self) -> ColorAdjustment {
        let (contrast, saturation, temperature, fade) = match self {
            Self::Calm => (-19, -25, -8, 24),
            Self::Upbeat => (15, 23, 3, 0),
            Self::Film => (28, -65, 16, 5),
            Self::Clean => (0, 0, 0, 0),
        };
        ColorAdjustment {
            contrast,
            saturation,
            temperature,
            fade,
            ..ColorAdjustment::default()
        }
    }

    /// The grade the style gave in the first round of styles; saved projects still carry it.
    fn first_round_grade(self) -> ColorAdjustment {
        let (contrast, saturation, temperature) = match self {
            Self::Calm => (-7, -9, 8),
            Self::Upbeat => (12, 14, 3),
            Self::Film => (16, -18, 12),
            Self::Clean => (3, 0, 0),
        };
        ColorAdjustment {
            contrast,
            saturation,
            temperature,
            ..ColorAdjustment::default()
        }
    }

    /// The color and the camera move the style gives a clip, and the transition after it.
    fn clip_values(self, frame_rate: FrameRate) -> (ColorAdjustment, Transition, Option<Camera>) {
        let (transition, transition_micros, camera, zoom) = match self {
            Self::Calm => (TransitionKind::Dissolve, 360_000, CameraKind::ZoomIn, 16),
            Self::Upbeat => (TransitionKind::Push, 160_000, CameraKind::ZoomIn, 40),
            Self::Film => (
                TransitionKind::ThroughBlack,
                320_000,
                CameraKind::ZoomOut,
                22,
            ),
            Self::Clean => (TransitionKind::Dissolve, 120_000, CameraKind::ZoomOut, 0),
        };
        let transition = Transition {
            kind: transition,
            duration: frame_rate.nearest_frame(transition_micros).max(1),
            // Upbeat keeps the sound that comes with its push.
            sound: (self != Self::Upbeat).then_some(TransitionSound::Silent),
        };

        (
            self.grade(),
            transition,
            (zoom > 0).then(|| Camera::new(camera, zoom)),
        )
    }

    fn captions(self) -> (CaptionStyle, TextLook) {
        match self {
            Self::Calm => (
                CaptionStyle::Plain,
                TextLook {
                    font: Some("Lora".to_owned()),
                    color: Some(0xff_f0dc),
                    size: Some(28),
                    ..TextLook::default()
                },
            ),
            Self::Clean => (CaptionStyle::Plate, TextLook::default()),
            Self::Upbeat => (
                CaptionStyle::CurrentWord,
                TextLook {
                    color: Some(0xff_d34d),
                    size: Some(28),
                    weight: Some(800),
                    outline: Some(Outline {
                        color: 0,
                        width: 15,
                    }),
                    ..TextLook::default()
                },
            ),
            Self::Film => (
                CaptionStyle::Outline,
                TextLook {
                    font: Some("Lora".to_owned()),
                    color: Some(0xff_e8c4),
                    size: Some(28),
                    weight: Some(500),
                    letter_spacing: Some(4),
                    ..TextLook::default()
                },
            ),
        }
    }

    pub(crate) fn apply(self, video: &mut Video) {
        let (grade, transition, camera) = self.clip_values(video.frame_rate);
        let old_grade = video.style.map(Self::grade);
        let first_round_grade = video.style.map(Self::first_round_grade);
        let last = video.clips.len().saturating_sub(1);

        for (index, clip) in video.clips.iter_mut().enumerate() {
            let mut custom = video
                .style_overrides
                .get(&clip.clip_id)
                .copied()
                .unwrap_or_default();
            custom.color |= clip.color != ColorAdjustment::default()
                && Some(clip.color) != old_grade
                && Some(clip.color) != first_round_grade;
            if old_grade.is_none() {
                custom.transition |= clip.transition.is_some();
                custom.camera |=
                    clip.camera.is_some() || clip.placement.is_some() || !clip.keyframes.is_empty();
            }
            if custom != StyleOverride::default() {
                video.style_overrides.insert(clip.clip_id, custom);
            }
            if !custom.color {
                clip.color = grade;
            }
            if !custom.transition {
                clip.transition = (index < last).then_some(transition);
            }
            if !custom.camera {
                clip.camera.clone_from(&camera);
            }
        }
        (video.caption_style, video.caption_look) = self.captions();
        video.style = Some(self);
    }

    /// Takes the style of the whole video off. What was set by hand stays, and no clip becomes
    /// "set by hand", so a later style applies to it.
    pub(crate) fn remove(video: &mut Video) {
        let Some(style) = video.style.take() else {
            return;
        };
        let grades = [style.grade(), style.first_round_grade()];

        for clip in &mut video.clips {
            let custom = video
                .style_overrides
                .get(&clip.clip_id)
                .copied()
                .unwrap_or_default();
            if !custom.color && grades.contains(&clip.color) {
                clip.color = ColorAdjustment::default();
            }
            if !custom.transition {
                clip.transition = None;
            }
            if !custom.camera {
                clip.camera = None;
            }
        }
        video.caption_style = CaptionStyle::default();
        video.caption_look = TextLook::default();
    }

    /// Styles what is inside `from..to`, whose edges are on cuts, over what was set by hand. The
    /// style of the whole video and of the caption track stays.
    pub(crate) fn apply_to_range(self, video: &mut Video, from: i64, to: i64) {
        let (grade, transition, camera) = self.clip_values(video.frame_rate);
        let inside: Vec<usize> = video
            .placed_clips()
            .filter(|placed| placed.start >= from && placed.end() <= to)
            .map(|placed| placed.index)
            .collect();

        for &index in &inside {
            // The cuts at the edges of the range are not the style's.
            let is_cut_inside = Some(&index) != inside.last();
            let clip = &mut video.clips[index];
            clip.color = grade;
            clip.keyframes.retain(|keyframe| {
                !matches!(
                    keyframe.property,
                    Property::Brightness
                        | Property::Contrast
                        | Property::Saturation
                        | Property::Temperature
                )
            });
            clip.camera.clone_from(&camera);
            if is_cut_inside {
                clip.transition = Some(transition);
            }
            let custom = video.style_overrides.entry(clip.clip_id).or_default();
            custom.color = true;
            custom.camera = true;
            custom.transition |= is_cut_inside;
        }

        let (caption_style, caption_look) = self.captions();
        for caption in &mut video.captions {
            if (from..to).contains(&(caption.start + caption.duration / 2)) {
                caption.style = Some(caption_style);
                caption.look = Some(caption_look.clone());
            }
        }
    }
}
