use std::f32::consts::{PI, TAU};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::project::Title;
use crate::time::FrameRate;

pub const MAX_MOTION_SECONDS: i64 = 10;
const MICROS_PER_SECOND: i64 = 1_000_000;
const LOOP_SECONDS: i64 = 1;
const FULL: f32 = 100.0;
/// How far a text travels, in thousandths of the frame.
const RISE: f32 = 60.0;
const FROM_SIDE: f32 = 300.0;
const LOOP_FLOAT: f32 = 10.0;
const LOOP_HOP: f32 = 25.0;
const LOOP_SWAY: f32 = 15.0;
const ZOOM: f32 = 0.6;
const BOUNCE_FROM: f32 = 0.4;
/// Higher overshoots more; this one goes a tenth past the end.
const OVERSHOOT: f32 = 1.7;
const LOOP_GROW: f32 = 0.08;
const LOOP_DIM: f32 = 0.6;
/// In tenths of a unit of a frame whose short side is 324.
const BLUR: f32 = 80.0;
const LOOP_BLUR: f32 = 30.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum TextEffect {
    Fade,
    Typing,
    Rise,
    Zoom,
    Bounce,
    Blur,
    ByWord,
    FromSide,
}

/// How a text comes on screen or leaves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    pub kind: TextEffect,
    /// In frames. A longer one than the text is cut to it.
    pub duration: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextAnimation {
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<Motion>,
    #[serde(rename = "out", default, skip_serializing_if = "Option::is_none")]
    pub leave: Option<Motion>,
    #[serde(rename = "loop", default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<TextEffect>,
}

impl TextAnimation {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn motions_mut(&mut self) -> impl Iterator<Item = &mut Motion> {
        self.enter.iter_mut().chain(&mut self.leave)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextPose {
    pub opacity_percent: u32,
    /// In thousandths of the frame width and height.
    pub shift_x: i32,
    pub shift_y: i32,
    pub scale_percent: u32,
    /// In tenths of a unit of a frame whose short side is 324.
    pub blur: u32,
    pub letters_percent: u32,
    pub words_percent: u32,
}

impl Default for TextPose {
    fn default() -> Self {
        Away::default().pose()
    }
}

struct Away {
    opacity: f32,
    shift_x: f32,
    shift_y: f32,
    scale: f32,
    blur: f32,
    letters: f32,
    words: f32,
}

impl Default for Away {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            shift_x: 0.0,
            shift_y: 0.0,
            scale: 1.0,
            blur: 0.0,
            letters: 1.0,
            words: 1.0,
        }
    }
}

impl Away {
    fn pose(&self) -> TextPose {
        let percent = |share: f32| (share.clamp(0.0, 1.0) * FULL).round() as u32;

        TextPose {
            opacity_percent: percent(self.opacity),
            shift_x: self.shift_x.round() as i32,
            shift_y: self.shift_y.round() as i32,
            scale_percent: (self.scale.max(0.0) * FULL).round() as u32,
            blur: self.blur.round() as u32,
            letters_percent: percent(self.letters),
            words_percent: percent(self.words),
        }
    }

    fn arrive(&mut self, effect: TextEffect, done: f32) {
        let left = (1.0 - done) * (1.0 - done);
        match effect {
            TextEffect::Fade => self.opacity *= done,
            TextEffect::Typing => self.letters *= done,
            TextEffect::ByWord => self.words *= done,
            TextEffect::Rise => {
                self.shift_y += RISE * left;
                self.opacity *= 1.0 - left;
            }
            TextEffect::FromSide => {
                self.shift_x -= FROM_SIDE * left;
                self.opacity *= 1.0 - left;
            }
            TextEffect::Zoom => {
                self.scale *= 1.0 + ZOOM * left;
                self.opacity *= 1.0 - left;
            }
            TextEffect::Blur => {
                self.blur += BLUR * left;
                self.opacity *= 1.0 - left;
            }
            TextEffect::Bounce => {
                let back = done - 1.0;
                let sprung = 1.0 + (OVERSHOOT + 1.0) * back.powi(3) + OVERSHOOT * back.powi(2);
                self.scale *= BOUNCE_FROM + (1.0 - BOUNCE_FROM) * sprung;
                self.opacity *= (done * 3.0).min(1.0);
            }
        }
    }

    fn repeat(&mut self, effect: TextEffect, phase: f32) {
        let wave = (phase * TAU).sin();
        let swell = (1.0 - (phase * TAU).cos()) / 2.0;
        match effect {
            TextEffect::Fade => self.opacity *= 1.0 - LOOP_DIM * swell,
            TextEffect::Typing => self.letters *= (phase * 1.5).min(1.0),
            TextEffect::ByWord => self.words *= (phase * 1.5).min(1.0),
            TextEffect::Rise => self.shift_y += LOOP_FLOAT * wave,
            TextEffect::FromSide => self.shift_x += LOOP_SWAY * wave,
            TextEffect::Zoom => self.scale *= 1.0 + LOOP_GROW * swell,
            TextEffect::Blur => self.blur += LOOP_BLUR * swell,
            TextEffect::Bounce => self.shift_y -= LOOP_HOP * (phase * PI).sin(),
        }
    }
}

impl Title {
    pub fn pose_at(&self, frames_in: i64, frame_rate: FrameRate) -> TextPose {
        let mut away = Away::default();
        // The middle of the frame, so that the first and the last one already show something.
        let done = |frames: i64, motion: Motion| {
            let duration = motion.duration.min(self.duration).max(1);
            ((frames as f32 + 0.5) / duration as f32).min(1.0)
        };
        if let Some(motion) = self.animation.enter {
            away.arrive(motion.kind, done(frames_in, motion));
        }
        if let Some(motion) = self.animation.leave {
            let frames_left = self.duration - 1 - frames_in;
            away.arrive(motion.kind, done(frames_left, motion));
        }
        if let Some(effect) = self.animation.repeat {
            let cycle = frame_rate
                .micros_to_frames(LOOP_SECONDS * MICROS_PER_SECOND)
                .max(1);
            away.repeat(effect, (frames_in % cycle) as f32 / cycle as f32);
        }

        away.pose()
    }

    pub fn settled_frame(&self) -> i64 {
        let arrives = self.animation.enter.map_or(0, |motion| motion.duration);

        self.start + arrives.min(self.duration - 1)
    }

    pub fn is_at_rest(&self, frames_in: i64) -> bool {
        let arrives = self.animation.enter.map_or(0, |motion| motion.duration);
        let leaves = self.animation.leave.map_or(0, |motion| motion.duration);

        frames_in >= arrives && frames_in < self.duration - leaves
    }
}
