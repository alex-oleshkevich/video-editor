mod animation;
mod caption;
mod changes;
mod chat;
mod crop;
mod cut;
mod frame;
mod framing;
mod group;
mod history;
mod landing;
mod look;
mod operation;
mod part_file;
mod placement;
mod platform;
mod project;
mod review;
mod sent;
mod split;
mod sticker;
mod storage;
mod style;
mod subtitle;
mod swap;
mod text_animation;
mod time;

pub const DEFAULT_MUSIC_VOLUME: u32 = 60;
pub const DEFAULT_OVERLAY_VOLUME: u32 = 100;
pub const DEFAULT_OVERLAY_SCALE_PERCENT: u32 = 60;
pub const DEFAULT_GREEN_STRENGTH: u32 = 50;
pub const DEFAULT_PICTURE_MICROS: i64 = 3_000_000;

pub use animation::{Camera, CameraKind, CameraTiming, Keyframe, Pose, Property, value_at};
pub use caption::{
    SpokenWord, add_caption, captions_from_speech, captions_off_voice, find_key_words,
    sound_of_caption,
};
pub use changes::{ChangeKind, ItemChange};
pub use chat::{ChatMessage, ChatPlan, ChatPlanState, ChatTurn, read_chat, write_chat};
pub use crop::{Handle, drag_crop, moved_crop, shaped_crop};
pub use frame::{
    ColorInfo, Mask, Matrix, PixelLayout, Rotation, Transfer, VideoFrame, apple_log_to_srgb,
};
pub use framing::{Framing, framed};
pub use group::{Copied, Item};
pub use history::{Author, Editor, HistoryEntry, PreparedEdit, ReplySteps};
pub use landing::{Dropped, LAYER_MICROS, Landing, LandsOn, Over, Pointed, Refused};
pub use look::{
    Alignment, Background, FONT_FAMILIES, FontFamily, Outline, Percent, Rgb, Shade, Tenths,
    TextLook, Units,
};
pub use operation::{
    Edge, MAX_HASHTAGS, MAX_POST_CHARS, Operation, OperationError, can_replace_source, check_post,
    trimmed_clip,
};
pub use part_file::PartFile;
pub use placement::{Border, ClipBackground, Crop, GreenScreen, Placement, SoundItem, Target};
pub use platform::{
    FRAME_RATES, FreePlace, PORTRAIT_FRAME, Platform, PlatformChanges, PlatformRules,
    PlatformTable, SHORT_SIDES, SQUARE_FRAME, TALL_FRAME, WIDE_FRAME, parts,
};
pub use project::{
    Brief, Caption, CaptionId, CaptionStyle, CaptionWord, Clip, ClipId, ClipLayers,
    ColorAdjustment, Effect, EffectId, EffectKind, EffectLayer, Filter, FilterKind,
    GeneratedVariant, MAX_ACTIVE_EFFECT_LAYERS, MAX_BRIEF_CHARS, MAX_TRACKS, Media, MediaId,
    MediaKind, MessageId, MusicClip, MusicId, Overlay, OverlayId, PlacedClip, PlacedTransition,
    ProgressBar, Project, ProjectId, SCHEMA_VERSION, Title, TitleId, TitleStyle, Track, TrackKind,
    Tracks, Transition, TransitionKind, TransitionSound, Video, VideoId,
};
pub use review::{
    Finding, Measured, Problem, ReviewText, ShownText, review, slow_fast_captions, speech_scraps,
};
pub use sent::{SentRange, sent_range};
pub use split::{Split, split_screen};
pub use sticker::{
    MAX_STICKER_THICKNESS, STICKER_CANVAS_FILE, STICKER_CANVAS_SVG, Sticker, StickerAppearance,
    StickerKind,
};
pub use storage::{
    MAX_FRAME_SIDE, MAX_MEDIA_MICROS, MIN_FRAME_SIDE, OpenedProject, ProjectHold, SaveQueue,
    StorageError, folder_inside, load_project, media_path, project_json, read_project,
    save_project,
};
pub use style::{StyleOverride, VideoStyle};
pub use subtitle::{SubtitleError, SubtitleFormat, read_subtitles, write_subtitles};
pub use swap::{is_as_sent, place_result, swap_clip, version_ceiling};
pub use text_animation::{MAX_MOTION_SECONDS, Motion, TextAnimation, TextEffect, TextPose};
pub use time::{FrameRate, TimeBase};
