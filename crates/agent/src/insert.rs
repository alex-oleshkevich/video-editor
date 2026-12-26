use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use editor_core::{
    DEFAULT_GREEN_STRENGTH, DEFAULT_MUSIC_VOLUME, DEFAULT_OVERLAY_SCALE_PERCENT,
    DEFAULT_OVERLAY_VOLUME, DEFAULT_PICTURE_MICROS, GreenScreen, Media, MediaId, MediaKind,
    MusicClip, MusicId, Operation, Overlay, OverlayId, Project, VideoId, media_path,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::edit::MAX_TIME_MS;

const DEFAULT_MEMES: u32 = 10;
const MAX_MEMES: u32 = 20;
const MAX_QUERY_CHARS: usize = 100;
const ID_CHARS: usize = 26;
const MICROS_PER_MS: i64 = 1000;
const MEME_CENTER: i32 = 500;

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchMemes {
    #[schemars(description = "Words of the name or description; empty lists the newest")]
    pub query: String,
    #[schemars(range(min = 1, max = 20))]
    pub limit: Option<u32>,
}

impl SearchMemes {
    pub fn limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_MEMES)
    }

    pub(crate) fn check(&self) -> Result<()> {
        ensure!(
            self.query.chars().count() <= MAX_QUERY_CHARS,
            "give a short query"
        );
        ensure!(
            (1..=MAX_MEMES).contains(&self.limit()),
            "give a limit from 1 to {MAX_MEMES}"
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
    #[schemars(range(min = 0, max = 200))]
    pub volume_percent: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InsertRequest {
    Meme(AddMeme),
    Sound(AddSound),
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
                (sound.library_id.as_ref(), [sound.from_ms; 2])
            }
        };
        ensure!(
            times.iter().all(|ms| (0..=MAX_TIME_MS).contains(ms)),
            "a time is outside the video"
        );
        ensure!(
            library_id.is_none_or(|id| {
                id.len() == ID_CHARS && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }),
            "library_id is an id from search_memes"
        );
        Ok(())
    }

    pub fn library_id(&self) -> Option<&str> {
        match self {
            Self::Meme(meme) => Some(&meme.library_id),
            Self::Sound(sound) => sound.library_id.as_deref(),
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
        ensure!(video.duration() > 0, "the video is empty");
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
            Self::Meme(meme) => {
                if media.kind == MediaKind::Audio {
                    bail!("this meme is a sound: use add_sound");
                }
                let (start, end) = (frame(meme.from_ms), frame(meme.to_ms));
                ensure!(
                    end <= video.duration(),
                    "to_ms is after the end of the video"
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
                        overlay_id: OverlayId::new(),
                        media_id: media.media_id,
                        start,
                        duration,
                        source_start: 0,
                        center_x: meme.center_x.unwrap_or(MEME_CENTER),
                        center_y: meme.center_y.unwrap_or(MEME_CENTER),
                        scale_percent: meme.scale_percent.unwrap_or(DEFAULT_OVERLAY_SCALE_PERCENT),
                        volume_percent: DEFAULT_OVERLAY_VOLUME,
                        green_screen: has_green_screen
                            .then_some(GreenScreen::new(DEFAULT_GREEN_STRENGTH)),
                        placement: None,
                        keyframes: Vec::new(),
                        fade_in: 0,
                        fade_out: 0,
                    },
                };
                (overlay, note)
            }
            Self::Sound(sound) => {
                let from = frame(sound.from_ms);
                ensure!(from < video.duration(), "from_ms is outside the video");
                let (start, duration, track) = video.place_for_music(from, length);
                let note = (duration < length).then(|| cut("sound", start, duration));
                let added = Operation::AddMusic {
                    video_id,
                    music: MusicClip {
                        music_id: MusicId::new(),
                        media_id: media.media_id,
                        start,
                        duration,
                        source_start: 0,
                        volume_percent: sound.volume_percent.unwrap_or(DEFAULT_MUSIC_VOLUME),
                        fade_in: 0,
                        fade_out: 0,
                        track,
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
