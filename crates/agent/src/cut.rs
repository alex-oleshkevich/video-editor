use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, ensure};
use editor_core::{
    Clip, ClipId, FrameRate, MediaId, MusicClip, MusicId, Operation, Project, TimeBase, Video,
    VideoId,
};
use schemars::JsonSchema;
use serde::Deserialize;

/// The pause that stays on each side of a cut.
pub const CUT_MARGIN_MICROS: i64 = 100_000;
const MIN_SILENCE_MS: i64 = 1;
const MAX_SILENCE_MS: i64 = 60_000;
const MAX_WORD_IDS: usize = 500;
const WORD_ID_CHARS: usize = 6;
const MAX_CLIP_IDS: usize = 500;
const MIN_BEAT_CLIP_MICROS: i64 = 500_000;
const MIN_PIECE_MICROS: i64 = 500_000;
/// Shorter video between two joins jumps: a pause beside it stays.
const MIN_BETWEEN_JOINS_MICROS: i64 = 1_000_000;
/// The length of one level of `sounded`.
const LEVEL_MICROS: i64 = 10_000;
/// How far past its recognised time a quiet place is looked for.
const REACH_MICROS: i64 = 300_000;
/// Where nothing is quiet, a word grows at most this far: a little more stays, not less.
const NUDGE_MICROS: i64 = 100_000;
/// Without a quiet place, levels this close to the lowest one are as good as it.
const NEAR_LOWEST_DB: f32 = 3.0;

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct CutSilence {
    /// Pauses at least this long are cut, ms of the source file. A short gap stays on each side.
    pub min_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct CutWords {
    /// Ids of words from `get_transcript`.
    pub word_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct CutToBeat {
    /// The music on the timeline whose beat the cuts follow.
    #[schemars(with = "String")]
    pub music_id: MusicId,
    /// The clips to shorten so that each one ends on a beat.
    #[schemars(with = "Vec<String>")]
    pub clip_ids: Vec<ClipId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CutRequest {
    Silence(CutSilence),
    Words(CutWords),
    Beat(CutToBeat),
}

impl CutRequest {
    pub fn check(&self) -> Result<()> {
        match self {
            Self::Silence(silence) => ensure!(
                (MIN_SILENCE_MS..=MAX_SILENCE_MS).contains(&silence.min_ms),
                "min_ms is from {MIN_SILENCE_MS} to {MAX_SILENCE_MS}"
            ),
            Self::Words(words) => ensure!(
                (1..=MAX_WORD_IDS).contains(&words.word_ids.len()),
                "give from 1 to {MAX_WORD_IDS} word ids"
            ),
            Self::Beat(beat) => ensure!(
                (1..=MAX_CLIP_IDS).contains(&beat.clip_ids.len()),
                "give from 1 to {MAX_CLIP_IDS} clip ids"
            ),
        }
        Ok(())
    }
}

/// The speech of one source file, in microseconds of it.
#[derive(Clone)]
pub struct Heard {
    pub words: Vec<(i64, i64)>,
    /// Quiet stretches that hold no whole word, already shorter by the margin at both ends.
    pub pauses: Vec<(i64, i64)>,
    pub duration: i64,
}

/// The id of the word at `index` of a media, short enough for a long transcript.
pub fn word_id(media_id: MediaId, index: usize) -> String {
    let media = media_id.to_string();

    format!("{}-{index}", &media[media.len() - WORD_ID_CHARS..])
}

/// Each word grown to where its sound goes quiet, so that a cut beside it keeps all of it.
/// `levels` holds the sound in dB, one for each 10 ms, and `quiet_db` is quiet for this sound.
/// A word grows no further than the middle of the word next to it, and never shrinks.
pub fn sounded(words: &[(i64, i64)], levels: &[f32], quiet_db: f32) -> Vec<(i64, i64)> {
    let level = |micros: i64| levels.get(usize::try_from(micros / LEVEL_MICROS).ok()?);
    // `times` go away from the word. The first quiet one wins, else the furthest of the lowest ones
    // near the word.
    let settle = |times: Vec<i64>| {
        let heard = |&at: &i64| Some((at, *level(at)?));
        let near = &times[..times.len().min((NUDGE_MICROS / LEVEL_MICROS) as usize + 1)];
        let lowest = near
            .iter()
            .filter_map(heard)
            .map(|(_, level)| level)
            .min_by(f32::total_cmp)?;
        let quiet = times
            .iter()
            .filter_map(heard)
            .find(|&(_, level)| level < quiet_db);
        let furthest = near
            .iter()
            .filter_map(heard)
            .rfind(|&(_, level)| level <= lowest + NEAR_LOWEST_DB);

        quiet.or(furthest).map(|(at, _)| at)
    };
    let steps = |reach: i64| {
        (0..=reach.clamp(0, REACH_MICROS) / LEVEL_MICROS).map(|step| step * LEVEL_MICROS)
    };

    words
        .iter()
        .enumerate()
        .map(|(index, &(start, end))| {
            let before = index.checked_sub(1).map(|before| words[before]);
            let reach_back = before.map_or(REACH_MICROS, |(from, to)| {
                start - to.min(start) + (to - from) / 2
            });
            let reach_on = words.get(index + 1).map_or(REACH_MICROS, |&(from, to)| {
                from.max(end) - end + (to - from) / 2
            });
            let first = settle(
                steps(reach_back)
                    .map(|step| (start - step).max(0))
                    .collect(),
            );
            let last = settle(steps(reach_on).map(|step| end + step).collect());

            (first.unwrap_or(start), last.unwrap_or(end))
        })
        .collect()
}

/// `heard` holds the media of the video that have a transcript.
pub fn silence_cut(
    project: &Project,
    video_id: VideoId,
    heard: &HashMap<MediaId, Heard>,
    margin_micros: i64,
) -> Result<(Operation, Option<String>)> {
    let video = project.video(video_id).context("the video is gone")?;
    let mut ranges = Vec::new();
    let mut skipped = 0;
    let mut has_transcript = false;

    for placed in video.placed_clips() {
        let clip = placed.clip;
        let said = heard.get(&clip.media_id);
        has_transcript |= said.is_some();
        // Without a heard word a quiet clip is most likely a shot, not a pause.
        let Some(said) = said.filter(|said| !said.words.is_empty()) else {
            skipped += 1;
            continue;
        };
        if clip.is_frozen || clip.is_muted {
            continue;
        }

        let source = Source::of(project, clip, video.frame_rate)?;
        for &pause in &said.pauses {
            for (from, to) in without_words(pause, &said.words, margin_micros) {
                if let Some((start, end)) = source.frames(from, to) {
                    ranges.push((placed.start + start, placed.start + end));
                }
            }
        }
    }
    // The video needs no pause before its first word or after its last: no sliver stays.
    let margin = video.frame_rate.micros_to_frames(margin_micros) + 1;
    for (start, end) in &mut ranges {
        if *start <= margin {
            *start = 0;
        }
        if video.duration() - *end <= margin {
            *end = video.duration();
        }
    }

    ensure!(
        has_transcript,
        "there is no transcript of these clips. Call get_transcript for the speech sources, \
         then try again"
    );
    let ranges = without_jumps(project, video, heard, ranges, &[])?;
    ensure!(
        !ranges.is_empty(),
        "there is no pause that long to cut: give a smaller min_ms or leave the pauses"
    );

    let note = (skipped > 0)
        .then(|| format!("{skipped} clips without heard speech were left as they are"));
    Ok((cut(video, ranges)?, note))
}

/// The pause less each word it still touches, with the margin around the word.
fn without_words(pause: (i64, i64), words: &[(i64, i64)], margin: i64) -> Vec<(i64, i64)> {
    let mut parts = vec![pause];
    for &(start, end) in words {
        let (start, end) = (start - margin, end + margin);
        parts = parts
            .into_iter()
            .flat_map(|(from, to)| [(from, to.min(start)), (from.max(end), to)])
            .filter(|(from, to)| from < to)
            .collect();
        parts.dedup();
    }

    parts
}

pub fn word_cut(
    project: &Project,
    video_id: VideoId,
    heard: &HashMap<MediaId, Heard>,
    word_ids: &[String],
) -> Result<(Operation, Option<String>)> {
    let video = project.video(video_id).context("the video is gone")?;
    let mut wanted: BTreeMap<MediaId, Vec<usize>> = BTreeMap::new();
    for id in word_ids {
        let found = heard.iter().find_map(|(&media_id, said)| {
            let index: usize = id.rsplit_once('-')?.1.parse().ok()?;
            (index < said.words.len() && word_id(media_id, index) == *id)
                .then_some((media_id, index))
        });
        let (media_id, index) = found.with_context(|| {
            format!("word {id:?} is not in a clip of this video: take ids from get_transcript")
        })?;
        wanted.entry(media_id).or_default().push(index);
    }

    let mut ranges = Vec::new();
    for (media_id, mut indexes) in wanted {
        let Some(said) = heard.get(&media_id) else {
            continue;
        };
        indexes.sort_unstable();
        indexes.dedup();
        let spans: Vec<(i64, i64)> = indexes
            .chunk_by(|a, b| a + 1 == *b)
            .map(|run| around(said, run[0], run[run.len() - 1]))
            .collect();

        for placed in video.placed_clips() {
            if placed.clip.media_id != media_id || placed.clip.is_frozen {
                continue;
            }
            let source = Source::of(project, placed.clip, video.frame_rate)?;
            for &(from, to) in &spans {
                if let Some((start, end)) = source.frames(from, to) {
                    ranges.push((placed.start + start, placed.start + end));
                }
            }
        }
    }

    ensure!(
        !ranges.is_empty(),
        "these words are not in the video any more: nothing is left to cut"
    );
    let ranges = without_scraps(project, video, heard, ranges)?;
    Ok((cut(video, ranges)?, None))
}

/// Every clip that was asked about ends on a beat already.
#[derive(Debug, thiserror::Error)]
#[error("the cuts are already on the beat: every clip ends on one")]
pub struct AlreadyOnBeat;

/// Shortens each clip from its end to the last beat in it, never into a word. `beats` are times
/// in the source of the music.
pub fn beat_cut(
    project: &Project,
    video_id: VideoId,
    beats: &[i64],
    request: &CutToBeat,
    heard: &HashMap<MediaId, Heard>,
) -> Result<(Operation, Option<String>)> {
    let video = project.video(video_id).context("the video is gone")?;
    let music = video
        .music
        .iter()
        .find(|music| music.music_id == request.music_id)
        .context("the video has no such music: get_project lists the music")?;
    let media = project
        .media(music.media_id)
        .context("the file of the music is missing: tell the person")?;
    ensure!(
        !beats.is_empty(),
        "this music has no beat to cut to: use other music"
    );
    for clip_id in &request.clip_ids {
        ensure!(
            video.placed_clip(*clip_id).is_some(),
            "a clip is not in this video: get_project lists the clips"
        );
    }

    let rate = video.frame_rate;
    let first = media.time_base.ticks_to_micros(music.source_start);
    let min_length = rate.micros_to_frames(MIN_BEAT_CLIP_MICROS);
    let mut ranges: Vec<(i64, i64)> = Vec::new();
    let mut left_alone = 0;
    for placed in video.placed_clips() {
        if !request.clip_ids.contains(&placed.clip.clip_id) {
            continue;
        }
        let removed = |frame: i64| -> i64 {
            ranges
                .iter()
                .map(|&(start, end)| (frame.min(end) - start).max(0))
                .sum()
        };
        let start = placed.start - removed(placed.start);
        let end = start + placed.clip.duration;
        let music_start = music.start - removed(music.start);
        let spoken_until = match heard.get(&placed.clip.media_id) {
            Some(said) if !placed.clip.is_muted && !placed.clip.is_frozen => {
                let source = Source::of(project, placed.clip, rate)?;
                said.words
                    .iter()
                    .filter_map(|&(from, to)| source.touched(from, to))
                    .max()
                    .map_or(0, |last| start + last)
            }
            _ => 0,
        };
        let beat = beats
            .iter()
            .filter(|&&beat| beat >= first)
            .map(|&beat| music_start + rate.nearest_frame(beat - first))
            .filter(|&frame| frame <= music_start + music.duration)
            .filter(|&frame| frame >= (start + min_length).max(spoken_until) && frame <= end)
            .max();

        match beat {
            Some(beat) if beat < end => {
                let placed_end = placed.start + placed.clip.duration;
                ranges.push((placed_end - (end - beat), placed_end));
            }
            Some(_) => {}
            None => left_alone += 1,
        }
    }

    if ranges.is_empty() && left_alone == 0 {
        return Err(AlreadyOnBeat.into());
    }
    ensure!(
        !ranges.is_empty(),
        "no clip can be shortened to a beat: they end on one already, or none fits before the \
         words end. Leave them or choose other clips"
    );
    let note = (left_alone > 0)
        .then(|| format!("{left_alone} clips had no beat to end on and were left as they are"));
    Ok((cut(video, ranges)?, note))
}

/// The beats of the music that fall on the clip, in frames from its start.
pub fn shake_times(
    video: &Video,
    clip_id: ClipId,
    music: &MusicClip,
    time_base: TimeBase,
    beats: &[i64],
) -> Vec<i64> {
    let Some(placed) = video.placed_clip(clip_id) else {
        return Vec::new();
    };
    let first = time_base.ticks_to_micros(music.source_start);
    let heard = music.start..music.start + music.duration;

    beats
        .iter()
        .filter(|&&beat| beat >= first)
        .map(|&beat| music.start + video.frame_rate.nearest_frame(beat - first))
        .filter(|frame| heard.contains(frame))
        .map(|frame| frame - placed.start)
        .filter(|at| (0..placed.clip.duration).contains(at))
        .collect()
}

/// The words of a run and the pauses at its sides, less the margin next to each neighbour.
fn around(said: &Heard, first: usize, last: usize) -> (i64, i64) {
    let before = first.checked_sub(1).map_or(0, |index| said.words[index].1);
    let after = said
        .words
        .get(last + 1)
        .map_or(said.duration, |word| word.0);
    let gap_before = (said.words[first].0 - before).max(0);
    let gap_after = (after - said.words[last].1).max(0);

    (
        before + CUT_MARGIN_MICROS.min(gap_before / 2),
        after - CUT_MARGIN_MICROS.min(gap_after / 2),
    )
}

/// Everything to cut out of `pauses` and `others`, sorted and joined. Pauses that would leave less
/// than a second between two joins stay in, the shorter side first, so that no piece jumps. No
/// word goes for this.
pub(crate) fn without_jumps(
    project: &Project,
    video: &Video,
    heard: &HashMap<MediaId, Heard>,
    mut pauses: Vec<(i64, i64)>,
    others: &[(i64, i64)],
) -> Result<Vec<(i64, i64)>> {
    let shortest = video.frame_rate.micros_to_frames(MIN_BETWEEN_JOINS_MICROS);
    loop {
        let all = [pauses.as_slice(), others].concat();
        let cuts = without_scraps(project, video, heard, all)?;
        let Some(index) = beside_a_jump(video, &cuts, &pauses, shortest) else {
            return Ok(cuts);
        };
        pauses.remove(index);
    }
}

/// The shortest pause that bounds a piece under `shortest` which has a join on both sides.
fn beside_a_jump(
    video: &Video,
    cuts: &[(i64, i64)],
    pauses: &[(i64, i64)],
    shortest: i64,
) -> Option<usize> {
    let end = video.duration();
    video.placed_clips().find_map(|placed| {
        let mut from = placed.start;
        let clip_end = placed.start + placed.clip.duration;
        let inside = cuts
            .iter()
            .filter(|cut| cut.1 > placed.start && cut.0 < clip_end);
        inside
            .chain([&(clip_end, clip_end)])
            .find_map(|&(start, stop)| {
                let piece = (from, start.min(clip_end));
                from = from.max(stop);
                let is_short = piece.1 > piece.0 && piece.1 - piece.0 < shortest;
                if !is_short || piece.0 == 0 || piece.1 == end {
                    return None;
                }
                (0..pauses.len())
                    .filter(|&index| pauses[index].1 == piece.0 || pauses[index].0 == piece.1)
                    .min_by_key(|&index| pauses[index].1 - pauses[index].0)
            })
    })
}

/// Adds to the ranges each short piece they would leave of a clip in which no word is heard: it
/// would only twitch between two cuts.
fn without_scraps(
    project: &Project,
    video: &Video,
    heard: &HashMap<MediaId, Heard>,
    mut ranges: Vec<(i64, i64)>,
) -> Result<Vec<(i64, i64)>> {
    let shortest = video.frame_rate.micros_to_frames(MIN_PIECE_MICROS);
    let mut scraps = Vec::new();
    for placed in video.placed_clips() {
        let clip = placed.clip;
        let Some(said) = heard.get(&clip.media_id) else {
            continue;
        };
        let source = Source::of(project, clip, video.frame_rate)?;
        let words: Vec<(i64, i64)> = if clip.is_muted || clip.is_frozen {
            Vec::new()
        } else {
            said.words
                .iter()
                .filter_map(|&(from, to)| source.span(from, to))
                .collect()
        };
        let whole = (placed.start, placed.start + clip.duration);
        let mut kept = vec![whole];
        for &(start, end) in &ranges {
            kept = kept
                .into_iter()
                .flat_map(|(from, to)| [(from, to.min(start)), (from.max(end), to)])
                .filter(|(from, to)| from < to)
                .collect();
            kept.dedup();
        }
        scraps.extend(kept.into_iter().filter(|&(from, to)| {
            // A short clip the person placed whole stays.
            let is_spoken = words
                .iter()
                .any(|&(start, end)| placed.start + start < to && from < placed.start + end);
            (from, to) != whole && to - from < shortest && !is_spoken
        }));
    }
    ranges.extend(scraps);
    // A scrap and the cuts beside it are one cut.
    ranges.sort_unstable();
    ranges.dedup_by(|next, last| {
        let is_joined = next.0 <= last.1;
        if is_joined {
            last.1 = last.1.max(next.1);
        }
        is_joined
    });

    Ok(ranges)
}

pub(crate) fn cut(video: &Video, ranges: Vec<(i64, i64)>) -> Result<Operation> {
    let removed: i64 = ranges.iter().map(|(start, end)| end - start).sum();
    ensure!(
        removed < video.duration(),
        "this would cut the whole video: use delete_clips"
    );

    Ok(Operation::CutRanges {
        video_id: video.video_id,
        ranges,
    })
}

/// How the times of a source file land on the frames of one clip.
pub(crate) struct Source {
    first_micros: i64,
    speed_percent: i64,
    duration: i64,
    frame_rate: FrameRate,
}

impl Source {
    pub(crate) fn of(project: &Project, clip: &Clip, frame_rate: FrameRate) -> Result<Self> {
        let media = project
            .media(clip.media_id)
            .context("a clip has no media")?;

        Ok(Self {
            first_micros: media.time_base.ticks_to_micros(clip.source_start),
            speed_percent: i64::from(clip.speed_percent.max(1)),
            duration: clip.duration,
            frame_rate,
        })
    }

    /// The frame of the clip where this stretch stops being heard, if any of it is.
    fn touched(&self, from: i64, to: i64) -> Option<i64> {
        self.span(from, to).map(|(_, end)| end)
    }

    /// The frames of the clip in which any of this stretch is heard.
    fn span(&self, from: i64, to: i64) -> Option<(i64, i64)> {
        let shown =
            |micros: i64| (micros - self.first_micros).saturating_mul(100) / self.speed_percent;
        let start = self.frame_rate.micros_to_frames(shown(from));
        let mut end = self.frame_rate.micros_to_frames(shown(to));
        if self.frame_rate.frames_to_micros(end) < shown(to) {
            end += 1;
        }

        (shown(to) > 0 && start < self.duration).then_some((start.max(0), end.min(self.duration)))
    }

    /// The frames of the clip that hold this stretch, if its middle is heard there.
    pub(crate) fn spot(&self, from: i64, to: i64) -> Option<(i64, i64)> {
        let shown =
            |micros: i64| (micros - self.first_micros).saturating_mul(100) / self.speed_percent;
        let middle = shown(from + (to - from) / 2);
        if middle < 0 || self.frame_rate.micros_to_frames(middle) >= self.duration {
            return None;
        }
        let start = self.frame_rate.micros_to_frames(shown(from).max(0));
        let mut end = self.frame_rate.micros_to_frames(shown(to));
        if self.frame_rate.frames_to_micros(end) < shown(to) {
            end += 1;
        }

        Some((start, end.min(self.duration)))
    }

    /// Only whole frames inside the stretch, so that nothing next to it is touched.
    fn frames(&self, from: i64, to: i64) -> Option<(i64, i64)> {
        let shown = |micros: i64| {
            let micros = (micros - self.first_micros).max(0);
            micros.saturating_mul(100) / self.speed_percent
        };
        let (from, to) = (shown(from), shown(to));
        let mut start = self.frame_rate.micros_to_frames(from);
        if self.frame_rate.frames_to_micros(start) < from {
            start += 1;
        }
        let end = self.frame_rate.micros_to_frames(to).min(self.duration);

        (start < end).then_some((start, end))
    }
}
