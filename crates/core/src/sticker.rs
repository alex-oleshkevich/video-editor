use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::look::Rgb;
use crate::operation::Operation;
use crate::platform::PlatformTable;
use crate::project::{Media, MediaId, MediaKind, Overlay, Project, VideoId};
use crate::time::TimeBase;

pub const MAX_STICKER_THICKNESS: u32 = 20;
const USUAL_STICKER_THICKNESS: u32 = 6;
pub(crate) const MAX_APPEAR_FRAMES: i64 = 1200;
/// The file behind a sticker's media: a sticker is drawn from its fields, so it stays empty.
pub const STICKER_CANVAS_FILE: &str = "sources/stickers.svg";
pub const STICKER_CANVAS_SVG: &str =
    r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1000"/>"#;
const CANVAS_SIDE: u32 = 1000;
const APPEAR_MICROS: i64 = 500_000;
const STICKER_SCALE_PERCENT: u32 = 40;
const WHITE: Rgb = 0xff_ffff;
const YELLOW: Rgb = 0xff_d60a;
const GREEN: Rgb = 0x30_d158;
const RED: Rgb = 0xff_453a;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StickerKind {
    ArrowCurved,
    ArrowStraight,
    ArrowWavy,
    ArrowDown,
    Ellipse,
    Underline,
    Marker,
    Burst,
    Square,
    Corners,
    Dashed,
    Circle,
    Check,
    Cross,
    Exclaim,
    Heart,
}

impl StickerKind {
    pub fn color(self) -> Rgb {
        match self {
            Self::Marker | Self::ArrowCurved => YELLOW,
            Self::Check => GREEN,
            Self::Cross | Self::Heart => RED,
            _ => WHITE,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StickerAppearance {
    #[default]
    AtOnce,
    Smooth,
    Drawn,
}

/// An arrow, highlight, frame or sign of the editor's own, on an overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sticker {
    pub kind: StickerKind,
    pub color: Rgb,
    /// Of its line, in hundredths of the drawing's side.
    pub thickness: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_shadow: bool,
    #[serde(default, skip_serializing_if = "is_at_once")]
    pub appearance: StickerAppearance,
    /// How long it takes to appear.
    pub appear_frames: i64,
}

fn is_at_once(appearance: &StickerAppearance) -> bool {
    *appearance == StickerAppearance::AtOnce
}

impl Sticker {
    pub fn new(kind: StickerKind, appear_frames: i64) -> Self {
        Self {
            kind,
            color: kind.color(),
            thickness: USUAL_STICKER_THICKNESS,
            has_shadow: true,
            appearance: StickerAppearance::Drawn,
            appear_frames,
        }
    }

    pub(crate) fn is_valid(self) -> bool {
        self.color <= 0xff_ffff
            && (1..=MAX_STICKER_THICKNESS).contains(&self.thickness)
            && (0..=MAX_APPEAR_FRAMES).contains(&self.appear_frames)
    }
}

impl Project {
    /// An overlay with this sticker, with its canvas when the project has none yet. A center left
    /// out is a place that is clear of captions and of what the platform covers.
    pub fn add_sticker(
        &self,
        video_id: VideoId,
        kind: StickerKind,
        (start, duration): (i64, i64),
        (center_x, center_y): (Option<i32>, Option<i32>),
        platforms: &PlatformTable,
    ) -> Option<(Operation, Overlay)> {
        let video = self.video(video_id)?;
        let canvas = self.media.iter().find(|media| media.is_sticker_canvas());
        let is_new = canvas.is_none();
        let canvas = canvas.cloned().unwrap_or_else(Media::sticker_canvas);

        let mut overlay = Overlay::new(canvas.media_id, start, duration, false);
        let appear_frames = video
            .frame_rate
            .micros_to_frames(APPEAR_MICROS)
            .min(duration - 1);
        overlay.sticker = Some(Sticker::new(kind, appear_frames));
        let size = (CANVAS_SIDE, CANVAS_SIDE);
        let place = platforms.free_place(video, size, STICKER_SCALE_PERCENT);
        overlay.center_x = center_x.unwrap_or(place.center_x);
        overlay.center_y = center_y.unwrap_or(place.center_y);
        overlay.scale_percent = place.scale_percent;

        let added = Operation::AddOverlay {
            video_id,
            overlay: overlay.clone(),
        };
        let operation = if is_new {
            Operation::Batch {
                operations: vec![Operation::AddMedia { media: canvas }, added],
            }
        } else {
            added
        };

        Some((operation, overlay))
    }
}

impl Media {
    /// Imports take no SVG, so such a picture is the canvas of the stickers.
    pub fn is_sticker_canvas(&self) -> bool {
        self.kind == MediaKind::Image
            && Path::new(&self.file)
                .extension()
                .is_some_and(|extension| extension == "svg")
    }

    pub fn sticker_canvas() -> Self {
        Self {
            media_id: MediaId::new(),
            kind: MediaKind::Image,
            name: "stickers".to_owned(),
            file: PathBuf::from(STICKER_CANVAS_FILE),
            time_base: TimeBase {
                numerator: 1,
                denominator: 1_000_000,
            },
            duration: 0,
            width: CANVAS_SIDE,
            height: CANVAS_SIDE,
            has_audio: false,
            is_hdr: false,
            is_generated: false,
            is_removed: false,
        }
    }
}
