mod animation;
mod caption;
mod crop;
mod cut;
mod frame;
mod framing;
mod group;
mod history;
mod look;
mod operation;
mod placement;
mod platform;
mod project;
mod storage;
mod swap;
mod text_animation;
mod time;

pub const DEFAULT_MUSIC_VOLUME: u32 = 60;
pub const DEFAULT_OVERLAY_VOLUME: u32 = 100;
pub const DEFAULT_OVERLAY_SCALE_PERCENT: u32 = 60;
pub const DEFAULT_GREEN_STRENGTH: u32 = 50;
pub const DEFAULT_PICTURE_MICROS: i64 = 3_000_000;

pub use animation::{Camera, CameraKind, Keyframe, Pose, Property, value_at};
pub use caption::{SpokenWord, captions_from_speech};
pub use crop::{Handle, drag_crop, moved_crop, shaped_crop};
pub use frame::{ColorInfo, Matrix, PixelLayout, Rotation, Transfer, VideoFrame};
pub use framing::{Framing, framed};
pub use group::{Copied, Item};
pub use history::{Author, Editor, HistoryEntry};
pub use look::{
    Alignment, Background, FONT_FAMILIES, FontFamily, Outline, Percent, Rgb, Shade, Tenths,
    TextLook, Units,
};
pub use operation::{Edge, Operation, OperationError};
pub use placement::{Border, ClipBackground, Crop, GreenScreen, Placement, SoundItem, Target};
pub use platform::{Platform, PlatformChanges, PlatformRules, PlatformTable, parts};
pub use project::{
    Caption, CaptionId, CaptionStyle, CaptionWord, Clip, ClipId, ColorAdjustment, Effect,
    EffectKind, Filter, FilterKind, MAX_TRACKS, Media, MediaId, MediaKind, MessageId, MusicClip,
    MusicId, Overlay, OverlayId, PlacedClip, PlacedTransition, Project, ProjectId, SCHEMA_VERSION,
    Title, TitleId, TitleStyle, Track, TrackKind, Tracks, Transition, TransitionKind,
    TransitionSound, Video, VideoId,
};
pub use storage::{
    MAX_MEDIA_MICROS, OpenedProject, ProjectHold, SaveQueue, StorageError, folder_inside,
    load_project, media_path, save_project,
};
pub use swap::{can_replace, swap_clip};
pub use text_animation::{MAX_MOTION_SECONDS, Motion, TextAnimation, TextEffect, TextPose};
pub use time::{FrameRate, TimeBase};
