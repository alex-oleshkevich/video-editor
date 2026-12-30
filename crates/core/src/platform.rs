use std::collections::BTreeMap;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::Video;

const MICROS_PER_SECOND: i64 = 1_000_000;
const REELS_PROFILE_GRID: (u32, u32) = (3, 4);
// Thousandths of the frame: half of two caption lines with their plate, and where the captions of
// a style sit when the video gives no height.
const CAPTION_HALF_HEIGHT: i32 = 100;
const BOTTOM_CAPTION_CENTER: i32 = 800;
const FRAME_UNITS: i32 = 1000;
// Our choice: under the top bar, above the middle.
const STORIES_STICKER_PLACE: (u32, u32) = (17, 32);

/// Where something put over the video without a place given goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreePlace {
    pub center_x: i32,
    pub center_y: i32,
    pub scale_percent: u32,
}

pub const TALL_FRAME: (u32, u32) = (1080, 1920);
pub const PORTRAIT_FRAME: (u32, u32) = (1080, 1350);
pub const SQUARE_FRAME: (u32, u32) = (1080, 1080);
pub const WIDE_FRAME: (u32, u32) = (1920, 1080);

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Reels,
    #[serde(rename = "tiktok", alias = "tik_tok")]
    TikTok,
    Stories,
    Shorts,
}

impl Platform {
    pub const ALL: [Self; 4] = [Self::Reels, Self::TikTok, Self::Stories, Self::Shorts];

    pub fn name(self) -> &'static str {
        match self {
            Self::Reels => "Reels",
            Self::TikTok => "TikTok",
            Self::Stories => "Stories",
            Self::Shorts => "Shorts",
        }
    }

    fn built_in(self) -> PlatformRules {
        let (top_percent, bottom_percent, right_percent, max_seconds) = match self {
            Self::Reels => (12, 20, 14, 180),
            Self::TikTok => (8, 20, 13, 600),
            Self::Stories => (14, 14, 4, 60),
            Self::Shorts => (10, 20, 13, 180),
        };

        PlatformRules {
            top_percent,
            bottom_percent,
            left_percent: 4,
            right_percent,
            max_seconds,
            profile_grid: (self == Self::Reels).then_some(REELS_PROFILE_GRID),
            sticker_place: (self == Self::Stories).then_some(STORIES_STICKER_PLACE),
        }
    }
}

impl Video {
    /// A frame wider than high is for YouTube.
    pub fn is_wide(&self) -> bool {
        self.width > self.height
    }

    /// Whether platforms put their buttons over the picture: over a full vertical screen, not over a
    /// 4:5 or square post in the feed.
    pub fn has_platform_buttons(&self) -> bool {
        u64::from(self.height) * 4 > u64::from(self.width) * 5
    }

    /// The chosen platform, if it fits the frame: every one of them is vertical. The choice stays
    /// in the project and comes back with a vertical frame.
    pub fn active_platform(&self) -> Option<Platform> {
        self.platform.filter(|_| !self.is_wide())
    }
}

/// The parts of the frame the platform's interface covers, and its longest video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformRules {
    pub top_percent: u32,
    pub bottom_percent: u32,
    pub left_percent: u32,
    pub right_percent: u32,
    pub max_seconds: u32,
    pub profile_grid: Option<(u32, u32)>,
    /// Kept free for a poll or a link sticker: from and to, in percent of the height.
    pub sticker_place: Option<(u32, u32)>,
}

/// What the person changed in a platform's rules; the rest follows the built-in values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_grid: Option<(u32, u32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sticker_place: Option<(u32, u32)>,
}

/// The short sides an export can have, as in "1080p".
pub const SHORT_SIDES: [u32; 5] = [540, 720, 1080, 1440, 2160];
/// The frame rates of an export; `None` keeps the rate of the project.
pub const FRAME_RATES: [Option<u32>; 6] = [None, Some(24), Some(25), Some(30), Some(50), Some(60)];

/// Kept in the app settings, because platforms change their rules.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlatformTable(pub BTreeMap<Platform, PlatformChanges>);

impl PlatformTable {
    pub fn exceeded_export_limit(&self, platform: Platform, video: &Video) -> Option<u32> {
        let seconds = self.rules(platform).max_seconds;
        let duration = video.frame_rate.frames_to_micros(video.duration());
        (platform != Platform::Stories && duration > i64::from(seconds) * MICROS_PER_SECOND)
            .then_some(seconds)
    }

    /// Clear of the captions, the platform's interface and its sticker place, for a picture of this
    /// size at this scale, made smaller if it does not fit. A vertical video with no platform
    /// chosen stays clear of every platform.
    pub fn free_place(
        &self,
        video: &Video,
        (width, height): (u32, u32),
        scale_percent: u32,
    ) -> FreePlace {
        let platforms = match video.platform {
            Some(ref platform) => std::slice::from_ref(platform),
            None => &Platform::ALL,
        };
        let covered = platforms
            .iter()
            .filter(|_| video.has_platform_buttons())
            .map(|&platform| self.rules(platform));
        let (mut top, mut bottom, mut left, mut right) = (0, 0, 0, 0);
        for rules in covered {
            // Only the project's own platform keeps its sticker place free.
            let sticker_end = rules.sticker_place.filter(|_| video.platform.is_some());
            let covered_top = sticker_end.map_or(rules.top_percent, |(_, to)| to);
            top = top.max(covered_top.min(100) as i32 * 10);
            bottom = bottom.max(rules.bottom_percent.min(100) as i32 * 10);
            left = left.max(rules.left_percent.min(100) as i32 * 10);
            right = right.max(rules.right_percent.min(100) as i32 * 10);
        }

        let captions = video.caption_center_y.unwrap_or(BOTTOM_CAPTION_CENTER);
        let above = (top, captions - CAPTION_HALF_HEIGHT);
        let below = (captions + CAPTION_HALF_HEIGHT, FRAME_UNITS - bottom);
        let (from, to) = if above.1 - above.0 >= below.1 - below.0 {
            above
        } else {
            below
        };
        // Centered in the width, so the wider of the two sides sets the room.
        let room_across = FRAME_UNITS - 2 * left.max(right);
        let room_down = to - from;

        let (width, height) = (width.max(1) as f32, height.max(1) as f32);
        let fit = (video.width as f32 / width).min(video.height as f32 / height);
        let across = width * fit / video.width as f32 * FRAME_UNITS as f32;
        let down = height * fit / video.height as f32 * FRAME_UNITS as f32;
        let largest = (room_across as f32 / across).min(room_down as f32 / down) * 100.0;

        FreePlace {
            center_x: FRAME_UNITS / 2,
            center_y: from + room_down / 2,
            scale_percent: scale_percent.min(largest.max(1.0) as u32),
        }
    }

    pub fn rules(&self, platform: Platform) -> PlatformRules {
        let built_in = platform.built_in();
        let changes = self.0.get(&platform).copied().unwrap_or_default();

        PlatformRules {
            top_percent: changes.top_percent.unwrap_or(built_in.top_percent),
            bottom_percent: changes.bottom_percent.unwrap_or(built_in.bottom_percent),
            left_percent: changes.left_percent.unwrap_or(built_in.left_percent),
            right_percent: changes.right_percent.unwrap_or(built_in.right_percent),
            max_seconds: changes.max_seconds.unwrap_or(built_in.max_seconds),
            profile_grid: changes
                .profile_grid
                .filter(|&(width, height)| width > 0 && height > 0)
                .or(built_in.profile_grid),
            sticker_place: changes
                .sticker_place
                .filter(|&(from, to)| from < to && to <= 100)
                .or(built_in.sticker_place),
        }
    }
}

/// Splits a video into parts of at most `longest` frames. A cut falls on the last end of a sentence
/// that fits, else in the last pause, else on the last clip boundary, and never inside a word.
pub fn parts(
    length: i64,
    longest: i64,
    words: &[Range<i64>],
    sentences: &[i64],
    pauses: &[Range<i64>],
    boundaries: &[i64],
) -> Vec<Range<i64>> {
    let longest = longest.max(1);
    let word_at = |frame: i64| {
        words
            .iter()
            .filter(|word| word.start < frame && frame < word.end)
            .map(|word| word.start)
            .min()
    };
    let mut parts = Vec::new();
    let mut start = 0;
    while length - start > longest {
        let limit = start + longest;
        // A cut nearer to the start would leave many short parts.
        let is_usable = |&frame: &i64| {
            frame > start + longest / 2 && frame <= limit && word_at(frame).is_none()
        };
        let in_pauses = pauses
            .iter()
            .filter(|pause| pause.start <= limit)
            .map(|pause| ((pause.start + pause.end) / 2).min(limit))
            .filter(is_usable)
            .max();
        let cut = sentences
            .iter()
            .copied()
            .filter(is_usable)
            .max()
            .or(in_pauses)
            .or_else(|| boundaries.iter().copied().filter(is_usable).max())
            .unwrap_or_else(|| {
                let mut frame = limit;
                while let Some(word_start) = word_at(frame).filter(|&word| word > start) {
                    frame = word_start;
                }
                frame
            });
        parts.push(start..cut);
        start = cut;
    }
    parts.push(start..length);

    parts
}
