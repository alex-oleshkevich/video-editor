use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use editor_core::{
    DEFAULT_MUSIC_VOLUME, DEFAULT_OVERLAY_SCALE_PERCENT, DEFAULT_PICTURE_MICROS, Media, MediaId,
    MediaKind, MusicClip, MusicId, Operation, Overlay, Project, VideoId, media_path,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::edit::{AddClip, MAX_TIME_MS, clip_of};

const DEFAULT_MEMES: u32 = 10;
const MAX_MEMES: u32 = 20;
const MAX_MEME_PAGE: u32 = 50;
const MAX_QUERY_CHARS: usize = 100;
const ID_CHARS: usize = 26;
const MICROS_PER_MS: i64 = 1000;
const MEME_CENTER: i32 = 500;
const OVERLAY_UPPER_CENTER: i32 = 300;
const OVERLAY_SMALL_SCALE: u32 = 35;
const MAX_REASON_CHARS: usize = 160;

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchMemes {
    #[schemars(description = "Words of the name or description; empty lists the newest")]
    pub query: String,
    #[schemars(range(min = 1, max = 20))]
    pub limit: Option<u32>,
    #[schemars(
        range(min = 1, max = 50),
        description = "From 1; more reads further down the list"
    )]
    pub page: Option<u32>,
}

impl SearchMemes {
    pub fn page(&self) -> u32 {
        self.page.unwrap_or(1)
    }

    pub fn limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_MEMES)
    }

    pub(crate) fn check(&self) -> Result<()> {
        ensure!(
            self.query.chars().count() <= MAX_QUERY_CHARS,
            "the query is too long: give at most {MAX_QUERY_CHARS} characters"
        );
        ensure!(
            (1..=MAX_MEMES).contains(&self.limit()),
            "give a limit from 1 to {MAX_MEMES}"
        );
        ensure!(
            (1..=MAX_MEME_PAGE).contains(&self.page()),
            "give a page from 1 to {MAX_MEME_PAGE}"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddMeme {
    #[schemars(description = "Id from search_memes")]
    pub library_id: String,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub from_ms: i64,
    #[schemars(description = "Disappears at, ms, not after the end of the video")]
    pub to_ms: i64,
    #[schemars(description = "Thousandths of the frame width, 500 is the middle")]
    pub center_x: Option<i32>,
    #[schemars(description = "Thousandths of the frame height, 500 is the middle")]
    pub center_y: Option<i32>,
    #[schemars(description = "At 100 the whole picture fits into the frame")]
    pub scale_percent: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddSound {
    #[schemars(description = "Id from search_memes. Give this or media_id, not both")]
    pub library_id: Option<String>,
    #[schemars(
        with = "Option<String>",
        description = "A source of the project. Give this or library_id, not both"
    )]
    pub media_id: Option<MediaId>,
    #[schemars(description = "Starts at, ms from the start of the video")]
    pub from_ms: i64,
    #[schemars(description = "Ends at, ms from the start of the video; left out, the sound's end")]
    pub to_ms: Option<i64>,
    #[schemars(description = "Where the sound file starts to play, ms; 0 when left out")]
    pub source_from_ms: Option<i64>,
    #[schemars(
        range(min = 0, max = 200),
        description = "Music is ducked under speech by itself: leave out for 60, never under 40"
    )]
    pub volume_percent: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddOverlay {
    #[schemars(description = "From search_library; not with media_id")]
    pub library_id: Option<String>,
    #[schemars(with = "Option<String>")]
    pub media_id: Option<MediaId>,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub at_ms: i64,
    #[schemars(description = "Start in the source file, ms, not in the video; 0 for a picture")]
    pub from_ms: i64,
    #[schemars(description = "How long it is shown, ms of the video")]
    pub duration_ms: i64,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LibraryKind {
    Music,
    Sound,
    Video,
    Picture,
    Meme,
    Created,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchLibrary {
    pub query: String,
    pub kind: Option<LibraryKind>,
    pub limit: Option<u32>,
}

impl SearchLibrary {
    pub(crate) fn check(&self) -> Result<()> {
        SearchMemes {
            query: self.query.clone(),
            limit: self.limit,
            page: None,
        }
        .check()
    }

    pub fn limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_MEMES)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum InsertRequest {
    Meme(AddMeme),
    Sound(AddSound),
    Overlay(AddOverlay),
    /// A video or a picture of the library on the main track.
    Clip(AddClip),
}

impl InsertRequest {
    /// An id is never a path: only the shape of a library id passes.
    pub fn check(&self) -> Result<()> {
        let (library_id, times) = match self {
            Self::Meme(meme) => {
                ensure!(meme.from_ms < meme.to_ms, "from_ms must be before to_ms");
                (Some(&meme.library_id), [meme.from_ms, meme.to_ms])
            }
            Self::Sound(sound) => {
                ensure!(
                    sound.library_id.is_some() != sound.media_id.is_some(),
                    "give exactly one of library_id and media_id"
                );
                let source_from = sound.source_from_ms.unwrap_or(0);
                ensure!(
                    (0..=MAX_TIME_MS).contains(&source_from),
                    "source_from_ms is outside the file: give 0 or more"
                );
                ensure!(
                    sound.to_ms.is_none_or(|to| sound.from_ms < to),
                    "from_ms must be before to_ms"
                );
                (
                    sound.library_id.as_ref(),
                    [sound.from_ms, sound.to_ms.unwrap_or(sound.from_ms)],
                )
            }
            Self::Clip(clip) => {
                ensure!(
                    clip.library_id.is_some() != clip.media_id.is_some(),
                    "give exactly one of library_id and media_id"
                );
                (clip.library_id.as_ref(), [clip.from_ms, clip.to_ms])
            }
            Self::Overlay(overlay) => {
                ensure!(
                    overlay.library_id.is_some() != overlay.media_id.is_some(),
                    "give exactly one of library_id and media_id"
                );
                ensure!(
                    (1..=MAX_TIME_MS).contains(&overlay.duration_ms),
                    "give duration_ms above 0"
                );
                ensure!(
                    overlay.reason.chars().count() <= MAX_REASON_CHARS,
                    "the reason is too long: give at most {MAX_REASON_CHARS} characters"
                );
                (
                    overlay.library_id.as_ref(),
                    [overlay.at_ms, overlay.from_ms],
                )
            }
        };
        ensure!(
            times.iter().all(|ms| (0..=MAX_TIME_MS).contains(ms)),
            "a time is negative or over 24 hours: check each ms value"
        );
        ensure!(
            library_id.is_none_or(|id| {
                id.len() == ID_CHARS && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }),
            "that is no library id: take one from search_library or search_memes"
        );
        Ok(())
    }

    pub fn library_id(&self) -> Option<&str> {
        match self {
            Self::Meme(meme) => Some(&meme.library_id),
            Self::Sound(sound) => sound.library_id.as_deref(),
            Self::Overlay(overlay) => overlay.library_id.as_deref(),
            Self::Clip(clip) => clip.library_id.as_deref(),
        }
    }

    pub fn media_id(&self) -> Option<MediaId> {
        match self {
            Self::Meme(_) => None,
            Self::Sound(sound) => sound.media_id,
            Self::Overlay(overlay) => overlay.media_id,
            Self::Clip(clip) => clip.media_id,
        }
    }

    /// `media` is the source of the project, or the library file just copied into it: then it
    /// joins the sources in the same step of the history.
    pub fn operation(
        &self,
        project: &Project,
        video_id: VideoId,
        media: &Media,
        has_green_screen: bool,
    ) -> Result<(Operation, Option<String>)> {
        let video = project
            .video(video_id)
            .context("video is not in the project")?;
        ensure!(
            matches!(self, Self::Clip(_)) || video.duration() > 0,
            "the video is empty: add_clip first"
        );
        let frame = |ms: i64| video.frame_rate.nearest_frame(ms * MICROS_PER_MS);
        let micros = match media.kind {
            MediaKind::Image => DEFAULT_PICTURE_MICROS,
            MediaKind::Video | MediaKind::Audio => media.time_base.ticks_to_micros(media.duration),
        };
        let length = video.frame_rate.micros_to_frames(micros).max(1);

        let millis = |frames: i64| video.frame_rate.frames_to_micros(frames) / MICROS_PER_MS;
        let cut = |what: &str, start: i64, duration: i64| {
            format!(
                "The {what} is {} ms long and was cut: it plays from {} to {} ms",
                millis(length),
                millis(start),
                millis(start + duration)
            )
        };

        let (added, note) = match self {
            Self::Clip(request) => (clip_of(video, media, request)?, None),
            Self::Overlay(request) => {
                ensure!(
                    media.kind != MediaKind::Audio,
                    "use add_sound with an audio source"
                );
                ensure!(
                    media.kind != MediaKind::Image || request.from_ms == 0,
                    "a picture has no source time: give from_ms 0"
                );
                let start = frame(request.at_ms);
                let duration = frame(request.duration_ms).max(1);
                let source_start = media
                    .time_base
                    .micros_to_ticks(request.from_ms * MICROS_PER_MS);
                let mut overlay = Overlay {
                    source_start,
                    ..Overlay::new(media.media_id, start, duration, has_green_screen)
                };
                // Footage of the project over a join is a cover shot. What comes from the
                // library is a sticker or a meme, and stays one.
                let is_cover = request.library_id.is_none()
                    && media.is_footage()
                    && !has_green_screen
                    && project
                        .joins(video)
                        .iter()
                        .any(|&join| start < join && join < start + duration);
                if is_cover {
                    overlay.make_cover(video, media);
                } else {
                    overlay.center_y = OVERLAY_UPPER_CENTER;
                    overlay.scale_percent = OVERLAY_SMALL_SCALE;
                }
                let note = (!request.reason.is_empty())
                    .then(|| format!("Overlay reason: {:?}", request.reason));
                (Operation::AddOverlay { video_id, overlay }, note)
            }
            Self::Meme(meme) => {
                if media.kind == MediaKind::Audio {
                    bail!("this meme is a sound: use add_sound");
                }
                let (start, end) = (frame(meme.from_ms), frame(meme.to_ms));
                ensure!(
                    end <= video.duration(),
                    "to_ms is after the end of the video: give at most its length_ms"
                );
                let mut duration = end - start;
                let mut note = None;
                if media.kind == MediaKind::Video && !media.is_loop() && duration > length {
                    duration = length;
                    note = Some(cut("meme", start, duration));
                }
                let overlay = Operation::AddOverlay {
                    video_id,
                    overlay: Overlay {
                        center_x: meme.center_x.unwrap_or(MEME_CENTER),
                        center_y: meme.center_y.unwrap_or(MEME_CENTER),
                        scale_percent: meme.scale_percent.unwrap_or(DEFAULT_OVERLAY_SCALE_PERCENT),
                        ..Overlay::new(media.media_id, start, duration, has_green_screen)
                    },
                };
                (overlay, note)
            }
            Self::Sound(sound) => {
                let from = frame(sound.from_ms);
                ensure!(
                    from < video.duration(),
                    "from_ms is past the end of the video: give less than its length_ms"
                );
                let source_start = media
                    .time_base
                    .micros_to_ticks(sound.source_from_ms.unwrap_or(0) * MICROS_PER_MS);
                let rest = media.duration - source_start;
                ensure!(
                    rest > 0,
                    "source_from_ms is after the end of the sound: give a smaller one"
                );
                let rest = video
                    .frame_rate
                    .micros_to_frames(media.time_base.ticks_to_micros(rest))
                    .max(1);
                let wanted = sound.to_ms.map_or(rest, |to| (frame(to) - from).max(1));
                let (start, duration, track) = video.place_for_music(from, wanted.min(rest));
                let note = (duration < wanted).then(|| cut("sound", start, duration));
                let added = Operation::AddMusic {
                    video_id,
                    music: MusicClip {
                        music_id: MusicId::new(),
                        media_id: media.media_id,
                        start,
                        duration,
                        source_start,
                        volume_percent: sound.volume_percent.unwrap_or(DEFAULT_MUSIC_VOLUME),
                        fade_in: 0,
                        fade_out: 0,
                        track,
                        is_ducked: true,
                        is_voice: false,
                        is_denoised: false,
                        keyframes: Vec::new(),
                        anchor_clip_id: None,
                    },
                };
                (added, note)
            }
        };

        let operation = if project.media(media.media_id).is_some() {
            added
        } else {
            Operation::Batch {
                operations: vec![
                    Operation::AddMedia {
                        media: media.clone(),
                    },
                    added,
                ],
            }
        };

        Ok((operation, note))
    }
}

/// The source of the project that is this very file, so a library item is copied and paid for
/// once. The project format keeps no library id.
pub fn same_media<'a>(project: &'a Project, folder: &Path, file: &Path) -> Option<&'a Media> {
    project.media.iter().find(|media| {
        media_path(folder, &media.file)
            .is_some_and(|source| has_same_bytes(&source, file).unwrap_or(false))
    })
}

fn has_same_bytes(left: &Path, right: &Path) -> io::Result<bool> {
    let (left, right) = (File::open(left)?, File::open(right)?);
    if left.metadata()?.len() != right.metadata()?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (BufReader::new(left), BufReader::new(right));

    loop {
        let (ours, theirs) = (left.fill_buf()?, right.fill_buf()?);
        let length = ours.len().min(theirs.len());
        if length == 0 {
            return Ok(ours.len() == theirs.len());
        }
        if ours[..length] != theirs[..length] {
            return Ok(false);
        }
        left.consume(length);
        right.consume(length);
    }
}
