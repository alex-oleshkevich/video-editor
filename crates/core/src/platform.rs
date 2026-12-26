use std::collections::BTreeMap;
use std::ops::Range;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
        }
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
}

/// Kept in the app settings, because platforms change their rules.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlatformTable(pub BTreeMap<Platform, PlatformChanges>);

impl PlatformTable {
    pub fn rules(&self, platform: Platform) -> PlatformRules {
        let built_in = platform.built_in();
        let changes = self.0.get(&platform).copied().unwrap_or_default();

        PlatformRules {
            top_percent: changes.top_percent.unwrap_or(built_in.top_percent),
            bottom_percent: changes.bottom_percent.unwrap_or(built_in.bottom_percent),
            left_percent: changes.left_percent.unwrap_or(built_in.left_percent),
            right_percent: changes.right_percent.unwrap_or(built_in.right_percent),
            max_seconds: changes.max_seconds.unwrap_or(built_in.max_seconds),
        }
    }
}

/// Splits a video into parts of at most `longest` frames. A cut falls in the last pause that fits,
/// else on the last clip boundary, and never inside a word.
pub fn parts(
    length: i64,
    longest: i64,
    words: &[Range<i64>],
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
            .map(|pause| ((pause.start + pause.end) / 2).min(limit))
            .filter(is_usable)
            .max();
        let cut = in_pauses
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
