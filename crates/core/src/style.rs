use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::animation::{Camera, CameraKind};
use crate::look::{Outline, TextLook};
use crate::project::{
    CaptionStyle, ColorAdjustment, Transition, TransitionKind, TransitionSound, Video,
};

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

    pub(crate) fn apply(self, video: &mut Video) {
        let (caption, transition, transition_micros, camera, zoom) = match self {
            Self::Calm => (
                CaptionStyle::Plain,
                TransitionKind::Dissolve,
                360_000,
                CameraKind::ZoomIn,
                16,
            ),
            Self::Upbeat => (
                CaptionStyle::CurrentWord,
                TransitionKind::Push,
                160_000,
                CameraKind::ZoomIn,
                40,
            ),
            Self::Film => (
                CaptionStyle::Outline,
                TransitionKind::ThroughBlack,
                320_000,
                CameraKind::ZoomOut,
                22,
            ),
            Self::Clean => (
                CaptionStyle::Plate,
                TransitionKind::Dissolve,
                120_000,
                CameraKind::ZoomOut,
                0,
            ),
        };
        let old_grade = video.style.map(Self::grade);
        let first_round_grade = video.style.map(|style| {
            let (contrast, saturation, temperature) = match style {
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
        });
        let grade = self.grade();
        let duration = video.frame_rate.nearest_frame(transition_micros).max(1);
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
                clip.transition = (index < last).then_some(Transition {
                    kind: transition,
                    duration,
                    sound: Some(TransitionSound::Silent),
                });
            }
            if !custom.camera {
                clip.camera = (zoom > 0).then(|| Camera::new(camera, zoom));
            }
        }
        video.caption_style = caption;
        video.caption_look = match self {
            Self::Calm => TextLook {
                font: Some("Lora".to_owned()),
                color: Some(0xff_f0dc),
                size: Some(28),
                ..TextLook::default()
            },
            Self::Clean => TextLook::default(),
            Self::Upbeat => TextLook {
                color: Some(0xff_d34d),
                size: Some(28),
                weight: Some(800),
                outline: Some(Outline {
                    color: 0,
                    width: 15,
                }),
                ..TextLook::default()
            },
            Self::Film => TextLook {
                font: Some("Lora".to_owned()),
                color: Some(0xff_e8c4),
                size: Some(28),
                weight: Some(500),
                letter_spacing: Some(4),
                ..TextLook::default()
            },
        };
        video.style = Some(self);
    }
}
