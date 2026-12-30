use std::path::Path;

use crate::project::{is_footage_file, is_loop_file};
use crate::{DEFAULT_PICTURE_MICROS, MediaKind, Project, TrackKind, Video};

// A shot dropped over a jump lasts this long around it.
const COVER_MICROS: i64 = 2_000_000;
const TITLE_MICROS: i64 = 3_000_000;
const SHORTEST_BLOCK_MICROS: i64 = 1_000_000;

/// What is dragged to the timeline, as far as its place there depends on it. Lengths are frames.
#[derive(Clone, Copy)]
pub enum Dropped {
    Sound {
        length: i64,
    },
    Picture {
        length: i64,
        is_loop: bool,
        is_footage: bool,
    },
    /// A found moment of a video. It always joins the video itself.
    Moment {
        length: i64,
    },
    Title {
        is_on_timeline: bool,
    },
}

impl Dropped {
    /// Footage with a green screen is laid over the video, so it never covers a jump. Until the
    /// file is read (`None`), it may have one.
    pub fn with_green_screen(mut self, has_screen: Option<bool>) -> Self {
        if let Self::Picture { is_footage, .. } = &mut self {
            *is_footage &= has_screen == Some(false);
        }
        self
    }

    /// A whole file of this kind.
    pub fn file(kind: MediaKind, file: &Path, length: i64) -> Self {
        match kind {
            MediaKind::Audio => Self::Sound { length },
            MediaKind::Video | MediaKind::Image => Self::Picture {
                length,
                is_loop: is_loop_file(file),
                is_footage: is_footage_file(kind, file),
            },
        }
    }
}

/// Where the pointer is on the timeline.
#[derive(Clone, Copy)]
pub struct Pointed {
    pub frame: i64,
    /// The track of the row under the pointer.
    pub track: Option<(TrackKind, u32)>,
    pub is_over_the_video: bool,
    /// Another file of the same drop ends at `frame`: this one starts exactly there.
    pub is_following: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landing {
    pub kind: TrackKind,
    pub track: u32,
    pub start: i64,
    pub duration: i64,
    /// A picture over a jump, which it hides.
    pub is_cover: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    NoVideo,
    Locked(TrackKind, u32),
    /// A caption style let go on the timeline beside every phrase.
    NoPhrase,
    /// A caption style let go on a frame that shows no phrase.
    NoPhraseInFrame,
    /// Every track of its kind is taken in these frames.
    NoFreeTrack,
    NoRoom,
    /// A sound let go on the video.
    SoundOnVideo,
}

impl Project {
    /// Where `dropped` goes when it is let go at `pointed`. The block drawn during a drag and the
    /// edit of the drop both take it from here.
    pub fn landing(
        &self,
        video: &Video,
        dropped: Dropped,
        pointed: Pointed,
    ) -> Result<Landing, Refused> {
        let end = video.duration();
        let rate = video.frame_rate;
        let wanted = |kind: TrackKind| {
            let track = pointed.track.filter(|(of, _)| *of == kind);
            track.map(|(_, track)| track)
        };

        let landing = match dropped {
            Dropped::Picture {
                length,
                is_loop,
                is_footage,
            } if pointed.is_over_the_video && end > 0 => {
                let length = if is_loop {
                    rate.micros_to_frames(DEFAULT_PICTURE_MICROS)
                } else {
                    length
                };
                let mut start = pointed.frame.clamp(0, end - 1);
                let cover = length.min(rate.micros_to_frames(COVER_MICROS));
                // A cover would hide the file before it.
                let joins = if is_footage && !pointed.is_following {
                    self.joins(video)
                } else {
                    Vec::new()
                };
                let join = joins
                    .into_iter()
                    .find(|join| (join - start).abs() <= cover / 2);
                let mut duration = length;
                if let Some(join) = join {
                    start = (join - cover / 2).max(0);
                    duration = cover;
                }

                Landing {
                    kind: TrackKind::Overlays,
                    track: 0,
                    start,
                    duration: duration.min(end - start),
                    is_cover: join.is_some(),
                }
            }
            Dropped::Picture { length, .. } | Dropped::Moment { length } => {
                let index = video.cut_near(pointed.frame);
                Landing {
                    kind: TrackKind::Main,
                    track: 0,
                    start: video
                        .placed_clips()
                        .nth(index)
                        .map_or(end, |placed| placed.start),
                    duration: length,
                    is_cover: false,
                }
            }
            Dropped::Sound { .. } | Dropped::Title { .. } if end == 0 => {
                return Err(Refused::NoVideo);
            }
            Dropped::Title { is_on_timeline } => {
                let full = rate.micros_to_frames(TITLE_MICROS).min(end);
                // Near the end a title gives up length on the timeline, and moves earlier over
                // the video.
                let kept = if is_on_timeline {
                    rate.micros_to_frames(SHORTEST_BLOCK_MICROS).min(end)
                } else {
                    full
                };
                let start = pointed.frame.clamp(0, end - kept);
                let duration = full.min(end - start);
                let wanted = wanted(TrackKind::Text).unwrap_or(0);
                Landing {
                    kind: TrackKind::Text,
                    track: video.free_track(TrackKind::Text, wanted, (start, duration), &[]),
                    start,
                    duration,
                    is_cover: false,
                }
            }
            Dropped::Sound { length } => {
                // At the very end it starts earlier, long enough to be seen and grabbed.
                let shortest = if pointed.is_following {
                    0
                } else {
                    rate.micros_to_frames(SHORTEST_BLOCK_MICROS)
                };
                let from = pointed.frame.min(end - length.min(shortest).min(end));
                let (start, duration, free) = video.place_for_music(from, length);
                let track = wanted(TrackKind::Music).map_or(free, |wanted| {
                    video.free_track(TrackKind::Music, wanted, (start, duration), &[])
                });
                Landing {
                    kind: TrackKind::Music,
                    track,
                    start,
                    duration,
                    is_cover: false,
                }
            }
        };

        // What follows was not moved back, so another start means the video ends before it.
        if pointed.is_following && landing.kind != TrackKind::Main && landing.start != pointed.frame
        {
            return Err(Refused::NoRoom);
        }

        // A locked track under the pointer refuses, though a free one could be found.
        let pointed_at = wanted(landing.kind).unwrap_or(landing.track);
        if let Some(track) = [pointed_at, landing.track]
            .into_iter()
            .find(|track| video.tracks.get(landing.kind, *track).is_locked)
        {
            return Err(Refused::Locked(landing.kind, track));
        }
        let span = (landing.start, landing.duration);
        if !video.is_free_track(landing.kind, landing.track, span, &[]) {
            return Err(Refused::NoFreeTrack);
        }

        Ok(landing)
    }
}
