use std::collections::HashSet;
use std::ops::Range;

use crate::caption::MAX_PAUSE_MICROS;
use crate::operation::{MAX_VOLUME_PERCENT, Operation};
use crate::platform::{Platform, PlatformRules, PlatformTable};
use crate::project::{
    Caption, CaptionId, Clip, ClipId, MusicClip, MusicId, Project, TitleId, TrackKind, Video,
};
use crate::time::FrameRate;

const SLOW_START_MICROS: i64 = 1_500_000;
const STILL_START_MICROS: i64 = 5_000_000;
const MAX_CHARS_PER_SECOND: i64 = 20;
const MICROS_PER_SECOND: i64 = 1_000_000;
// Platforms play near -14 LUFS: they turn a louder video down but do not lift a quiet one.
const QUIET_LUFS: f64 = -19.0;
const LOUD_LUFS: f64 = -9.0;
// Music sounds right 15 to 20 dB under speech; past this it is not heard.
const UNHEARD_MUSIC_DB: f64 = 22.0;
const QUIET_END_LU: f64 = 15.0;
const END_MICROS: i64 = 2_000_000;
const SCRAP_MICROS: i64 = 1_000_000;
const MAX_FAST_CAPTIONS: usize = 10;

/// What only the app can measure: it takes the fonts, the sound and the stored speech.
#[derive(Clone, Debug, Default)]
pub struct Measured {
    /// The frame of the video where the first word is said.
    pub first_word: Option<i64>,
    /// The first frame of an audible clip with no transcript.
    pub unknown_speech_at: Option<i64>,
    pub texts: Vec<ShownText>,
    /// Integrated loudness of the mix in LUFS; `None` for silence or a video without sound.
    pub loudness: Option<f64>,
    /// How far the music is under the speech while both are heard, in dB.
    pub music_under_voice_db: Option<f64>,
    /// How far the last two seconds are under the whole, in LU.
    pub end_under_lu: Option<f64>,
    /// What `speech_scraps` found: the first frame of each clip and the clip.
    pub scraps: Vec<(i64, ClipId)>,
}

/// The box of a text in pixels of the video.
#[derive(Clone, Copy, Debug)]
pub struct ShownText {
    pub id: ReviewText,
    /// The first frame it is shown.
    pub at: i64,
    pub left: i64,
    pub top: i64,
    pub right: i64,
    pub bottom: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReviewText {
    Title(TitleId),
    Caption(CaptionId),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// The frame of the video the problem is seen at.
    pub at: i64,
    pub problem: Problem,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    GeneratedMedia,
    /// Nothing is said or written before `until`.
    SlowStart {
        until: i64,
        speech_unknown: bool,
    },
    /// Nothing is said or written at all, and the first shot lasts until `until`.
    StillStart {
        until: i64,
        speech_unknown: bool,
    },
    TitleCovered {
        title_id: TitleId,
        platforms: Vec<(Platform, PlatformRules)>,
    },
    CaptionsCovered {
        caption_id: CaptionId,
        platforms: Vec<(Platform, PlatformRules)>,
    },
    /// A text stands where the platform's viewers get a poll or a link.
    StickerPlaceTaken {
        text: ReviewText,
        platforms: Vec<(Platform, PlatformRules)>,
    },
    FastCaption {
        caption_id: CaptionId,
        chars_per_second: i64,
    },
    Quiet {
        lufs: f64,
    },
    Loud {
        lufs: f64,
    },
    /// Music too far under the speech to be heard.
    UnheardMusic {
        db: f64,
    },
    /// The last two seconds are almost silent.
    QuietEnd,
    /// A short clip with speech that neither neighbour goes on from or into.
    SpeechScrap {
        clip_id: ClipId,
    },
    TooLong {
        platforms: Vec<(Platform, PlatformRules)>,
    },
    /// Music that starts at or after the end of the video, so it is not heard.
    MusicPastEnd {
        music_id: MusicId,
    },
}

impl Video {
    /// Music that would be heard if the video did not end before it starts.
    pub fn is_past_end(&self, music: &MusicClip) -> bool {
        let track = self.tracks.get(TrackKind::Music, music.track);
        let end = self.duration();

        !track.is_muted && end > 0 && music.start >= end
    }
}

/// The audible clips under a second that hold speech and continue neither neighbour's source.
/// `words` are in frames of the video.
pub fn speech_scraps(project: &Project, video: &Video, words: &[Range<i64>]) -> Vec<(i64, ClipId)> {
    let rate = video.frame_rate;
    // `next` goes on in the source where `clip` stops.
    let is_continued = |clip: &Clip, next: &Clip| {
        let media = project.media(clip.media_id);
        media.is_some_and(|media| {
            let stop = clip.source_ticks_at(clip.duration, rate, media.time_base);
            let frame = media.time_base.ticks_of_frames(1, rate, clip.speed_percent);
            clip.media_id == next.media_id && (stop - next.source_start).abs() <= frame
        })
    };

    video
        .placed_clips()
        .filter(|placed| {
            let (clip, end) = (placed.clip, placed.start + placed.clip.duration);
            let before = placed.index.checked_sub(1).map(|index| &video.clips[index]);
            let after = video.clips.get(placed.index + 1);

            rate.frames_to_micros(clip.duration) < SCRAP_MICROS
                && video.is_clip_audible(clip)
                && words
                    .iter()
                    .any(|word| word.start < end && placed.start < word.end)
                && !before.is_some_and(|before| is_continued(before, clip))
                && !after.is_some_and(|after| is_continued(clip, after))
        })
        .map(|placed| (placed.start, placed.clip.clip_id))
        .collect()
}

/// The platforms a video is checked for: its own one, else every one; none for a wide frame.
fn review_platforms(video: &Video, table: &PlatformTable) -> Vec<(Platform, PlatformRules)> {
    if video.is_wide() {
        return Vec::new();
    }
    let all = video
        .platform
        .map_or(Platform::ALL.to_vec(), |own| vec![own]);

    all.into_iter()
        .map(|platform| (platform, table.rules(platform)))
        .collect()
}

/// What would make the person redo the video, in the order of the timeline. Changes nothing.
pub fn review(video: &Video, measured: &Measured, table: &PlatformTable) -> Vec<Finding> {
    let rate = video.frame_rate;
    let platforms = review_platforms(video, table);
    let mut findings = Vec::new();

    let titles = video
        .titles
        .iter()
        .filter(|title| !video.tracks.get(TrackKind::Text, title.track).is_hidden);
    let first_sign = titles
        .map(|title| title.start)
        .chain(
            video
                .overlays
                .iter()
                .filter(|_| !video.tracks.overlays.is_hidden)
                .map(|overlay| overlay.start),
        )
        .chain(
            video
                .captions
                .first()
                .filter(|_| !video.tracks.captions.is_hidden)
                .map(|caption| caption.start),
        )
        .chain(measured.first_word)
        .min();
    match first_sign {
        Some(until) if until > rate.micros_to_frames(SLOW_START_MICROS) => findings.push(Finding {
            at: 0,
            problem: Problem::SlowStart {
                until,
                speech_unknown: measured.unknown_speech_at.is_some_and(|at| at < until),
            },
        }),
        None => {
            let first_shot = video.clips.first().map_or(0, |clip| clip.duration);
            if first_shot > rate.micros_to_frames(STILL_START_MICROS) {
                findings.push(Finding {
                    at: 0,
                    problem: Problem::StillStart {
                        until: first_shot,
                        speech_unknown: measured
                            .unknown_speech_at
                            .is_some_and(|at| at < first_shot),
                    },
                });
            }
        }
        Some(_) => {}
    }

    let mut in_place = HashSet::new();
    for text in &measured.texts {
        let taken: Vec<_> = platforms
            .iter()
            .filter(|_| video.height > video.width)
            .filter(|(_, rules)| is_in_sticker_place(text, rules, video))
            .copied()
            .collect();
        if !taken.is_empty() && in_place.insert(text.id) {
            findings.push(Finding {
                at: text.at,
                problem: Problem::StickerPlaceTaken {
                    text: text.id,
                    platforms: taken,
                },
            });
        }
    }

    let mut reported = HashSet::new();
    for text in &measured.texts {
        let covering: Vec<_> = platforms
            .iter()
            .filter(|_| video.has_platform_buttons())
            .filter(|(_, rules)| is_covered(text, rules, video))
            .copied()
            .collect();
        if covering.is_empty() || !reported.insert(text.id) {
            continue;
        }
        let problem = match text.id {
            ReviewText::Title(title_id) => Problem::TitleCovered {
                title_id,
                platforms: covering,
            },
            ReviewText::Caption(caption_id) => Problem::CaptionsCovered {
                caption_id,
                platforms: covering,
            },
        };
        findings.push(Finding {
            at: text.at,
            problem,
        });
    }

    let fast = video.captions.iter().filter_map(|caption| {
        let chars_per_second = chars_per_second(rate, &caption.text, caption.duration);

        (chars_per_second > MAX_CHARS_PER_SECOND).then_some(Finding {
            at: caption.start,
            problem: Problem::FastCaption {
                caption_id: caption.caption_id,
                chars_per_second,
            },
        })
    });
    if !video.tracks.captions.is_hidden {
        findings.extend(fast.take(MAX_FAST_CAPTIONS));
    }

    if let Some(lufs) = measured.loudness {
        let mut audible = video
            .clips
            .iter()
            .filter(|clip| video.is_clip_audible(clip))
            .peekable();
        // With every clip at the highest volume there is nothing to turn up: the export evens it.
        let is_at_top = audible.peek().is_some()
            && audible.all(|clip| clip.volume_percent >= MAX_VOLUME_PERCENT);
        let problem = if lufs < QUIET_LUFS && !is_at_top {
            Some(Problem::Quiet { lufs })
        } else if lufs > LOUD_LUFS {
            Some(Problem::Loud { lufs })
        } else {
            None
        };
        findings.extend(problem.map(|problem| Finding { at: 0, problem }));
    }

    if let Some(db) = measured
        .music_under_voice_db
        .filter(|&db| db > UNHEARD_MUSIC_DB)
    {
        findings.push(Finding {
            at: 0,
            problem: Problem::UnheardMusic { db },
        });
    }
    if measured.end_under_lu.is_some_and(|lu| lu > QUIET_END_LU) {
        findings.push(Finding {
            at: (video.duration() - rate.micros_to_frames(END_MICROS)).max(0),
            problem: Problem::QuietEnd,
        });
    }

    findings.extend(measured.scraps.iter().map(|&(at, clip_id)| Finding {
        at,
        problem: Problem::SpeechScrap { clip_id },
    }));

    let longest = |rules: &PlatformRules| {
        rate.micros_to_frames(i64::from(rules.max_seconds) * MICROS_PER_SECOND)
    };
    let too_long: Vec<_> = platforms
        .iter()
        .filter(|(_, rules)| video.duration() > longest(rules))
        .copied()
        .collect();
    if let Some(at) = too_long.iter().map(|(_, rules)| longest(rules)).min() {
        findings.push(Finding {
            at,
            problem: Problem::TooLong {
                platforms: too_long,
            },
        });
    }

    let end = video.duration();
    let unheard = video.music.iter().filter(|music| video.is_past_end(music));
    findings.extend(unheard.map(|music| Finding {
        at: end,
        problem: Problem::MusicPastEnd {
            music_id: music.music_id,
        },
    }));

    findings.sort_by_key(|finding| finding.at);
    findings
}

fn chars_per_second(rate: FrameRate, text: &str, duration: i64) -> i64 {
    let micros = rate.frames_to_micros(duration).max(1);

    text.chars().count() as i64 * MICROS_PER_SECOND / micros
}

/// Captions that are too fast to read, given more time on screen with their words unchanged: into
/// the free time after one, else joined with a neighbour. One that neither helps is left alone.
/// `only` limits it to one caption.
pub fn slow_fast_captions(video: &Video, only: Option<CaptionId>) -> Vec<Operation> {
    let (rate, video_id) = (video.frame_rate, video.video_id);
    let mut captions = video.captions.clone();
    let mut operations = Vec::new();
    let mut at = 0;
    while at < captions.len() {
        let caption = &captions[at];
        let is_asked = only.is_none_or(|only| only == caption.caption_id);
        let is_fast =
            chars_per_second(rate, &caption.text, caption.duration) > MAX_CHARS_PER_SECOND;
        if is_asked && is_fast {
            if let Some(longer) = held_longer(video, &captions, at) {
                captions[at] = longer.clone();
                operations.push(Operation::UpdateCaption {
                    video_id,
                    caption: longer,
                });
            } else if let Some((first, joined)) = joined_with_neighbour(rate, &captions, at) {
                let caption_id = captions.remove(first + 1).caption_id;
                captions[first] = joined.clone();
                operations.push(Operation::DeleteCaption {
                    video_id,
                    caption_id,
                });
                operations.push(Operation::UpdateCaption {
                    video_id,
                    caption: joined,
                });
                at = first;
            }
        }
        at += 1;
    }

    operations
}

/// The caption held on screen until it can be read, if the time before the next one allows it.
fn held_longer(video: &Video, captions: &[Caption], at: usize) -> Option<Caption> {
    let caption = &captions[at];
    let next = captions
        .get(at + 1)
        .map_or(video.duration(), |next| next.start);
    let is_readable = |duration: &i64| {
        chars_per_second(video.frame_rate, &caption.text, *duration) <= MAX_CHARS_PER_SECOND
    };

    let duration = (caption.duration + 1..=next - caption.start).find(is_readable)?;
    Some(Caption {
        duration,
        ..caption.clone()
    })
}

/// One readable caption in place of this one and a neighbour, with the index of the first of the
/// two. The shorter text wins.
fn joined_with_neighbour(
    rate: FrameRate,
    captions: &[Caption],
    at: usize,
) -> Option<(usize, Caption)> {
    let longest_pause = rate.micros_to_frames(MAX_PAUSE_MICROS);
    let join = |first: usize| {
        let (one, two) = (captions.get(first)?, captions.get(first + 1)?);
        let pause = two.start - one.start - one.duration;
        if pause > longest_pause
            || one.look != two.look
            || one.style != two.style
            || one.anchor_music_id != two.anchor_music_id
        {
            return None;
        }
        let shift = two.start - one.start;
        let text = format!("{} {}", one.text, two.text);
        let duration = shift + two.duration;
        // Written by hand, neither has times of its words to keep.
        let is_timed = !one.words.is_empty() || !two.words.is_empty();
        let words = is_timed.then(|| {
            let later = two.timed_words().into_iter().map(|mut word| {
                word.start += shift;
                word
            });
            one.timed_words().into_iter().chain(later).collect()
        });
        let joined = Caption {
            text,
            duration,
            words: words.unwrap_or_default(),
            ..one.clone()
        };
        let is_readable = chars_per_second(rate, &joined.text, duration) <= MAX_CHARS_PER_SECOND;

        is_readable.then_some((first, joined))
    };

    [at.checked_sub(1).and_then(join), join(at)]
        .into_iter()
        .flatten()
        .min_by_key(|(_, joined)| joined.text.chars().count())
}

fn is_covered(text: &ShownText, rules: &PlatformRules, video: &Video) -> bool {
    let (width, height) = (i64::from(video.width), i64::from(video.height));
    let share = |side: i64, percent: u32| side * i64::from(percent) / 100;
    // The column of buttons on the right takes the lower half only.
    let is_by_buttons =
        text.bottom > height / 2 && text.right > width - share(width, rules.right_percent);

    text.top < share(height, rules.top_percent)
        || text.bottom > height - share(height, rules.bottom_percent)
        || text.left < share(width, rules.left_percent)
        || is_by_buttons
}

fn is_in_sticker_place(text: &ShownText, rules: &PlatformRules, video: &Video) -> bool {
    let height = i64::from(video.height);

    rules.sticker_place.is_some_and(|(from, to)| {
        text.top < height * i64::from(to) / 100 && text.bottom > height * i64::from(from) / 100
    })
}
