use std::ops::Range;
use std::path::PathBuf;

use editor_core::{FrameRate, Platform, Video};
use editor_media::{AudioCodec, Content, ExportSettings, VideoCodec};
use gpui::SharedString;
use serde::{Deserialize, Serialize};

use crate::session::part_name;

pub const SHORT_SIDES: [u32; 5] = [540, 720, 1080, 1440, 2160];
/// `None` keeps the rate of the project.
pub const FRAME_RATES: [Option<u32>; 6] = [None, Some(24), Some(25), Some(30), Some(50), Some(60)];
/// `None` lets the quality decide.
pub const VIDEO_MEGABITS: [Option<u32>; 8] = [
    None,
    Some(4),
    Some(8),
    Some(12),
    Some(16),
    Some(24),
    Some(35),
    Some(50),
];
pub const AUDIO_KILOBITS: [u32; 5] = [96, 128, 192, 256, 320];

const PLATFORM_SHORT_SIDE: u32 = 1080;
const PLATFORM_QUALITY: u32 = 75;
const PLATFORM_AUDIO_KILOBITS: u32 = 192;
const DEFAULT_AUDIO_KILOBITS: u32 = 256;
const MAX_NAME_CHARS: usize = 60;
const FORBIDDEN_IN_NAMES: &str = r#"/\:*?"<>|"#;

/// The person's last custom export, kept in the app settings.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportChoice {
    pub content: Content,
    pub short_side: u32,
    pub frames_per_second: Option<u32>,
    pub video_codec: VideoCodec,
    pub quality_percent: u32,
    pub video_megabits: Option<u32>,
    pub is_hdr: bool,
    pub audio_codec: AudioCodec,
    pub audio_kilobits: u32,
    pub is_loudness_even: bool,
    pub folder: Option<PathBuf>,
}

impl Default for ExportChoice {
    fn default() -> Self {
        Self {
            content: Content::VideoWithSound,
            short_side: PLATFORM_SHORT_SIDE,
            frames_per_second: None,
            video_codec: VideoCodec::H264,
            quality_percent: PLATFORM_QUALITY,
            video_megabits: None,
            is_hdr: false,
            audio_codec: AudioCodec::Aac,
            audio_kilobits: DEFAULT_AUDIO_KILOBITS,
            is_loudness_even: true,
            folder: None,
        }
    }
}

impl ExportChoice {
    /// What the platform tabs export.
    pub fn for_platforms() -> Self {
        Self {
            audio_kilobits: PLATFORM_AUDIO_KILOBITS,
            ..Self::default()
        }
    }

    pub fn folder(&self) -> PathBuf {
        self.folder.clone().unwrap_or_else(default_folder)
    }

    /// `still_frame` is the frame a picture export shows.
    pub fn settings(
        &self,
        video: &Video,
        has_hdr_source: bool,
        still_frame: i64,
    ) -> ExportSettings {
        let (width, height) = size(video, self.short_side);
        let chosen_rate = self.frames_per_second.filter(|_| !self.content.is_still());

        ExportSettings {
            content: self.content,
            width,
            height,
            frame_rate: chosen_rate.map_or(video.frame_rate, |numerator| FrameRate {
                numerator,
                denominator: 1,
            }),
            video_codec: self.video_codec,
            audio_codec: self.audio_codec,
            quality_percent: self.quality_percent.clamp(1, 100),
            video_bit_rate: self
                .video_megabits
                .map(|megabits| u64::from(megabits) * 1_000_000),
            audio_bit_rate: u64::from(self.audio_kilobits.clamp(32, 320)) * 1000,
            is_hdr: self.is_hdr && has_hdr_source && self.content.has_video(),
            is_loudness_even: self.is_loudness_even,
            still_frame,
        }
    }
}

/// The one file of a wide video.
pub const YOUTUBE: &str = "YouTube";

/// The size with this short side in the shape of the video. Encoders want even sides.
pub fn platform_files(
    platforms: impl IntoIterator<Item = Platform>,
    stories: &[Range<i64>],
) -> Vec<(SharedString, Option<Range<i64>>)> {
    let mut files = Vec::new();
    for platform in platforms {
        let name = platform.name();
        if platform == Platform::Stories && !stories.is_empty() {
            files.extend(stories.iter().enumerate().map(|(index, frames)| {
                let part = part_name(name, index + 1, stories.len());
                (part, Some(frames.clone()))
            }));
        } else {
            files.push((name.into(), None));
        }
    }
    files
}

pub fn size(video: &Video, short_side: u32) -> (u32, u32) {
    let short_side = if SHORT_SIDES.contains(&short_side) {
        short_side
    } else {
        PLATFORM_SHORT_SIDE
    };
    let shortest = video.width.min(video.height).max(1);
    let fit = |side: u32| (side * short_side / shortest) & !1;

    (fit(video.width), fit(video.height))
}

pub fn default_folder() -> PathBuf {
    let videos = if cfg!(target_os = "macos") {
        "Movies"
    } else {
        "Videos"
    };
    std::env::home_dir().unwrap_or_default().join(videos)
}

/// Why this cannot be a file name, in English and Russian.
pub fn name_problem(name: &str) -> Option<(&'static str, &'static str)> {
    let name = name.trim();
    if name.is_empty() {
        Some(("Enter a name", "Введите имя"))
    } else if name.starts_with('.') {
        Some((
            "A name cannot start with a dot",
            "Имя не начинается с точки",
        ))
    } else if name
        .chars()
        .any(|character| character.is_control() || FORBIDDEN_IN_NAMES.contains(character))
    {
        Some((
            r#"A name cannot have / \ : * ? " < > |"#,
            r#"В имени нельзя / \ : * ? " < > |"#,
        ))
    } else if name.chars().count() > MAX_NAME_CHARS {
        Some(("60 characters at most", "Не больше 60 знаков"))
    } else {
        None
    }
}
