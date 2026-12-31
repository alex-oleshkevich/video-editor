use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use crate::operation::{Operation, checked_text};
use crate::project::{
    Caption, CaptionId, CaptionWord, MediaId, MediaKind, MusicClip, MusicId, Project, Video,
};
use crate::time::TimeBase;

pub(crate) const MAX_PAUSE_MICROS: i64 = 600_000;
const HOLD_MICROS: i64 = 300_000;
/// Two lines of the usual caption size.
const MAX_CAPTION_CHARS: usize = 40;
const MAX_LINES: usize = 2;
const LONG_WORD_LETTERS: usize = 7;
const SHORT_PHRASE_WORDS: usize = 4;
const CAPTION_SECONDS: i64 = 3;
/// How far from its sound a word of a caption may show and still count as on it.
const SYNC_TOLERANCE_MICROS: i64 = 300_000;

/// A word heard in a source, with times in microseconds of that source.
#[derive(Clone, Debug)]
pub struct SpokenWord {
    pub start: i64,
    pub end: i64,
    pub text: String,
}

struct Heard<'a> {
    media_id: MediaId,
    /// Where the word starts in its source, in microseconds.
    source_start: i64,
    start: i64,
    end: i64,
    /// The frame a caption of this word cannot be held past: one for all clips, one for each
    /// piece of a voice sound.
    until: i64,
    anchor_music_id: Option<MusicId>,
    text: &'a str,
}

impl Caption {
    /// The words with their times; in a phrase written by hand each one takes time by its length.
    pub fn timed_words(&self) -> Vec<CaptionWord> {
        if !self.words.is_empty() {
            return self.words.clone();
        }
        let whole = CaptionWord {
            start: 0,
            duration: self.duration,
            text: String::new(),
            is_key: false,
        };
        let texts: Vec<&str> = self.text.split_whitespace().collect();
        let mut words = Vec::with_capacity(texts.len());
        shared(&[whole], &texts, &mut words);

        words
    }

    /// The phrase over other frames, its words with it.
    pub fn with_span(&self, start: i64, duration: i64) -> Self {
        let mut words = self.words.clone();
        self.follow_span(&mut words, start, duration);

        Self {
            start,
            duration,
            words,
            ..self.clone()
        }
    }

    /// Fits `words`, timed for this phrase, to `start..start + duration`.
    pub(crate) fn follow_span(&self, words: &mut [CaptionWord], start: i64, duration: i64) {
        if duration == self.duration {
            return;
        }
        // A start moved alone leaves the sound where it was.
        if start + duration == self.start + self.duration {
            move_words(words, 1, 1, start - self.start);
        }
        // Words that still fit stay on their sound: a phrase may be held longer to be read.
        fit_words(words, duration);
    }

    /// The numbers of the key words, counted as the words of `text` are.
    pub fn key_words(&self) -> Vec<usize> {
        let words = self.words.iter().enumerate();

        words
            .filter(|(_, word)| word.is_key)
            .map(|(index, _)| index)
            .collect()
    }

    /// The phrase with other words: the ones that stay keep their times and marks.
    pub fn with_text(&self, text: &str) -> Self {
        Self {
            text: text.to_owned(),
            words: retimed_words(&self.words, text),
            ..self.clone()
        }
    }

    /// The phrase as two, cut between the words nearest to the frame `at` of the video.
    pub fn split(&self, at: i64) -> Option<(Self, Self)> {
        let offset = at - self.start;
        if offset <= 0 || offset >= self.duration {
            return None;
        }
        let text = self.text.trim();
        // Where every word but the first starts in `text`.
        let borders: Vec<usize> = text
            .char_indices()
            .filter(|&(byte, letter)| {
                !letter.is_whitespace() && text[..byte].ends_with(char::is_whitespace)
            })
            .map(|(byte, _)| byte)
            .collect();
        // A project file may carry words that are not those of the text.
        let is_timed = self.words.len() == borders.len() + 1;
        let length = text.chars().count() as i64;
        let distance = |&index: &usize| {
            if is_timed {
                (self.words[index + 1].start - offset).abs()
            } else {
                let space = text[..borders[index]].trim_end().chars().count() as i64;
                (space * self.duration - offset * length).abs()
            }
        };
        let index = (0..borders.len()).min_by_key(distance)?;
        let (first_text, second_text) = text.split_at(borders[index]);

        let (mut first_words, mut second_words) = (Vec::new(), Vec::new());
        let mut cut = offset;
        if is_timed {
            first_words = self.words[..=index].to_vec();
            second_words = self.words[index + 1..].to_vec();
            cut = second_words[0].start.clamp(1, self.duration - 1);
            move_words(&mut second_words, 1, 1, cut);
            clamp_words(&mut first_words, cut);
            clamp_words(&mut second_words, self.duration - cut);
        }
        let first = Self {
            duration: cut,
            text: first_text.trim_end().to_owned(),
            words: first_words,
            ..self.clone()
        };
        let second = Self {
            caption_id: CaptionId::new(),
            start: self.start + cut,
            duration: self.duration - cut,
            text: second_text.to_owned(),
            words: second_words,
            ..self.clone()
        };

        Some((first, second))
    }

    /// The phrase with `next` added to it; `None` when the two texts are too long for one or the
    /// two were made for different sounds.
    pub fn joined(&self, next: &Self) -> Option<Self> {
        if self.anchor_music_id != next.anchor_music_id {
            return None;
        }
        let text = checked_text(&format!("{} {}", self.text.trim(), next.text.trim())).ok()?;
        let mut words = Vec::new();
        if !self.words.is_empty() || !next.words.is_empty() {
            let gap = next.start - self.start;
            words = self.timed_words();
            words.extend(next.timed_words().into_iter().map(|word| CaptionWord {
                start: word.start + gap,
                ..word
            }));
        }

        Some(Self {
            duration: next.start + next.duration - self.start,
            text,
            words,
            ..self.clone()
        })
    }

    pub fn with_key_words(&self, keys: &[usize]) -> Self {
        let mut words = self.timed_words();
        for (index, word) in words.iter_mut().enumerate() {
            word.is_key = keys.contains(&index);
        }

        Self {
            words,
            ..self.clone()
        }
    }
}

/// The captions whose key words change when a plain rule picks them: numbers, names inside a
/// sentence and long words said once; one in a short phrase, two in a longer one.
pub fn find_key_words(captions: &[Caption]) -> Vec<Caption> {
    let mut uses: HashMap<String, u32> = HashMap::new();
    for word in captions
        .iter()
        .flat_map(|caption| caption.text.split_whitespace())
    {
        *uses.entry(bare(word).to_lowercase()).or_default() += 1;
    }

    captions
        .iter()
        .filter_map(|caption| {
            let words: Vec<&str> = caption.text.split_whitespace().collect();
            let mut ranked: Vec<(u8, usize, Reverse<usize>)> = words
                .iter()
                .enumerate()
                .filter_map(|(index, word)| {
                    let word = bare(word);
                    let letters = word.chars().count();
                    let is_name = index > 0
                        && letters > 1
                        && word.starts_with(char::is_uppercase)
                        && !words[index - 1].ends_with(['.', '!', '?', '…']);
                    let rank = if word.contains(char::is_numeric) {
                        3
                    } else if is_name {
                        2
                    } else if letters >= LONG_WORD_LETTERS && uses[&word.to_lowercase()] == 1 {
                        1
                    } else {
                        return None;
                    };

                    Some((rank, letters, Reverse(index)))
                })
                .collect();
            ranked.sort_unstable_by(|first, second| second.cmp(first));
            let count = if words.len() > SHORT_PHRASE_WORDS {
                2
            } else {
                1
            };
            let mut keys: Vec<usize> = ranked
                .into_iter()
                .take(count)
                .map(|(_, _, Reverse(index))| index)
                .collect();
            keys.sort_unstable();

            (keys != caption.key_words()).then(|| caption.with_key_words(&keys))
        })
        .collect()
}

fn bare(word: &str) -> &str {
    word.trim_matches(|letter: char| !letter.is_alphanumeric())
}

/// A stretch of a source as the video plays it.
struct Played<'a> {
    media_id: MediaId,
    /// In ticks of the source.
    source_start: i64,
    /// In frames on the timeline.
    start: i64,
    duration: i64,
    speed_percent: u32,
    voice: Option<&'a MusicClip>,
}

/// Captions for what the clips and the voice sounds of the video play, in the order of the
/// timeline.
pub fn captions_from_speech(
    project: &Project,
    video: &Video,
    speech: &HashMap<MediaId, Vec<SpokenWord>>,
) -> Vec<Caption> {
    let voices = played_voices(video);
    let clips = video
        .placed_clips()
        .filter(|placed| video.is_clip_audible(placed.clip))
        .map(|placed| Played {
            media_id: placed.clip.media_id,
            source_start: placed.clip.source_start,
            start: placed.start,
            duration: placed.clip.duration,
            speed_percent: placed.clip.speed_percent,
            voice: None,
        });

    let mut words: Vec<Heard> = Vec::new();
    let mut voice_words = 0;
    // Voices go first: where two speak at once, the captions follow the first one.
    for played in voices.chain(clips) {
        // Clips play one after another, so only a voice can speak over one.
        let earlier = if played.voice.is_some() {
            words.len()
        } else {
            voice_words
        };
        for word in heard_words(project, video, speech, &played) {
            let is_silenced = played
                .voice
                .is_some_and(|music| music.is_silent_over(word.start..word.end));
            let is_spoken_over = words[..earlier]
                .iter()
                .any(|said| word.start < said.end && said.start < word.end);
            if !is_silenced && !is_spoken_over {
                words.push(word);
            }
        }
        if played.voice.is_some() {
            voice_words = words.len();
        }
    }
    words.sort_by_key(|word| word.start);

    grouped(video, &words)
}

/// What a caption of this sound is tied to. The detached sound of a clip is speech of that clip:
/// its captions stay on the picture.
fn anchor(project: &Project, music: &MusicClip) -> Option<MusicId> {
    let media = project.media(music.media_id)?;
    let is_detached = music.anchor_clip_id.is_some() && media.kind == MediaKind::Video;

    (!is_detached).then_some(music.music_id)
}

/// The sound a caption written by hand or read from a file is made for: the one of the caption it
/// replaces, else the only voice heard there. Over a clip that is heard too nobody can tell.
pub fn sound_of_caption(project: &Project, video: &Video, caption: &Caption) -> Option<MusicId> {
    let middle = caption.start + caption.duration / 2;
    let replaced = video.caption_at(middle);
    if let Some(old) = replaced.filter(|old| video.is_on_sound(old)) {
        return old.anchor_music_id;
    }

    let is_clip_heard = video.clip_at(middle).is_some_and(|placed| {
        let media = project.media(placed.clip.media_id);
        video.is_clip_audible(placed.clip) && media.is_some_and(|media| media.has_audio)
    });
    let mut voices = video
        .heard_voices()
        .filter(|music| (music.start..music.start + music.duration).contains(&middle));
    let voice = voices.next()?;
    if is_clip_heard || voices.next().is_some() {
        return None;
    }

    anchor(project, voice)
}

/// The captions of `after` with those made for a sound put back where the edit left that sound.
pub(crate) fn captions_on_sounds(project: &Project, before: &Video, after: &Video) -> Vec<Caption> {
    let rate = after.frame_rate;
    let video_end = after.duration();
    let is_picture_edit = before.clips != after.clips;
    let left: HashMap<MusicId, &MusicClip> = after
        .music
        .iter()
        .map(|music| (music.music_id, music))
        .collect();
    let time_bases: HashMap<MediaId, TimeBase> = project
        .media
        .iter()
        .map(|media| (media.media_id, media.time_base))
        .collect();
    // How far each sound that is left has moved, and where its captions end at the latest.
    let sounds: HashMap<MusicId, (i64, i64)> = before
        .music
        .iter()
        .filter_map(|old| {
            let new = left.get(&old.music_id)?;
            let time_base = time_bases.get(&new.media_id)?;
            // A sound that lost its head starts later but says its words when it did.
            let head = time_base.ticks_to_micros(new.source_start - old.source_start);
            let by = new.start - old.start - rate.nearest_frame(head);
            // What the picture cuts off a sound takes its captions along; a trim by hand does not.
            let end = if is_picture_edit && new.duration < old.duration {
                video_end.min(new.start + new.duration)
            } else {
                video_end
            };

            Some((old.music_id, (by, end)))
        })
        .collect();
    let sound = |caption: &Caption| sounds.get(&caption.anchor_music_id?).copied();

    let on_picture = after.captions.iter().filter(|one| sound(one).is_none());
    let mut captions: Vec<Caption> = on_picture.cloned().collect();
    for caption in &before.captions {
        let Some((by, end)) = sound(caption) else {
            continue;
        };
        let moved = caption.start + by;
        let start = moved.max(0);
        let duration = (moved + caption.duration).min(end) - start;
        if duration < 1 {
            continue;
        }

        let mut kept = Caption {
            start,
            duration,
            ..caption.clone()
        };
        if duration < caption.duration {
            move_words(&mut kept.words, 1, 1, start - moved);
            clamp_words(&mut kept.words, duration);
        }
        captions.push(kept);
    }
    captions.sort_by_key(|caption| caption.start);

    captions
}

fn played_voices(video: &Video) -> impl Iterator<Item = Played<'_>> {
    video.heard_voices().map(move |music| Played {
        media_id: music.media_id,
        source_start: music.source_start,
        start: music.start,
        duration: music.duration.min(video.duration() - music.start),
        speed_percent: 100,
        voice: Some(music),
    })
}

/// The captions that showed the words of a voice sound in `before`, as it said them, and do not in
/// `after`. A voice whose words are not in `speech` cannot be checked.
pub fn captions_off_voice(
    project: &Project,
    before: &Video,
    after: &Video,
    speech: &HashMap<MediaId, Vec<SpokenWord>>,
) -> Vec<CaptionId> {
    // Captions retimed or reworded alone are what their author wants, not drift.
    if before.clips == after.clips && before.music == after.music {
        return Vec::new();
    }
    let said_before = voice_words(project, before, speech);
    let said_after = voice_words(project, after, speech);
    let tolerance = before.frame_rate.micros_to_frames(SYNC_TOLERANCE_MICROS);
    let now: HashMap<CaptionId, &Caption> = after
        .captions
        .iter()
        .map(|caption| (caption.caption_id, caption))
        .collect();
    // A voice that was taken out leaves its captions nothing to line up with.
    let still_heard: HashSet<MediaId> = after.heard_voices().map(|music| music.media_id).collect();

    before
        .captions
        .iter()
        .filter(|old| {
            let Some(new) = now.get(&old.caption_id) else {
                return false;
            };
            let spoken = said_during(&said_before, old, tolerance);
            let spoken_now = said_during(&said_after, new, tolerance);
            let mut sources: Vec<MediaId> = spoken.iter().map(|said| said.media_id).collect();
            sources.sort_unstable();
            sources.dedup();

            sources.into_iter().any(|media_id| {
                still_heard.contains(&media_id)
                    && is_said(old, media_id, spoken, tolerance)
                    && !is_said(new, media_id, spoken_now, tolerance)
            })
        })
        .map(|old| old.caption_id)
        .collect()
}

/// The words the voice sounds say where the video plays them, in the order of the timeline.
fn voice_words<'a>(
    project: &Project,
    video: &Video,
    speech: &'a HashMap<MediaId, Vec<SpokenWord>>,
) -> Vec<Heard<'a>> {
    let mut words: Vec<Heard> = played_voices(video)
        .flat_map(|played| {
            let mut words = heard_words(project, video, speech, &played);
            words.retain(|word| {
                let span = word.start..word.end;
                !played.voice.is_some_and(|music| music.is_silent_over(span))
            });
            words
        })
        .collect();
    words.sort_by_key(|word| word.start);

    words
}

/// The words said while the caption shows. Found by time, so other narration costs nothing.
fn said_during<'a>(words: &'a [Heard<'a>], caption: &Caption, tolerance: i64) -> &'a [Heard<'a>] {
    let first = caption.start - tolerance;
    let last = caption.start + caption.duration + tolerance;
    let from = words.partition_point(|said| said.start < first);
    let to = words.partition_point(|said| said.start <= last);

    &words[from..to]
}

/// Whether one voice source says most words of the caption, each once and in order, at the times
/// the caption shows them.
fn is_said(caption: &Caption, media_id: MediaId, during: &[Heard], tolerance: i64) -> bool {
    let words = caption.timed_words();
    let mut rest = during.iter().filter(|said| said.media_id == media_id);
    let mut matched = 0;
    for word in &words {
        let shown = caption.start + word.start;
        let mut ahead = rest.clone();
        let is_found = ahead.any(|said| {
            (said.start - shown).abs() <= tolerance
                && bare(said.text).to_lowercase() == bare(&word.text).to_lowercase()
        });
        if is_found {
            rest = ahead;
            matched += 1;
        }
    }

    matched * 2 > words.len()
}

fn heard_words<'a>(
    project: &Project,
    video: &Video,
    speech: &'a HashMap<MediaId, Vec<SpokenWord>>,
    played: &Played,
) -> Vec<Heard<'a>> {
    let media = project.media(played.media_id);
    let (Some(spoken), Some(media)) = (speech.get(&played.media_id), media) else {
        return Vec::new();
    };
    if !media.has_audio {
        return Vec::new();
    }

    let rate = video.frame_rate;
    let speed = i64::from(played.speed_percent);
    let from = media.time_base.ticks_to_micros(played.source_start);
    let to = from + rate.frames_to_micros(played.duration) * speed / 100;
    let frame = |micros: i64| {
        let shown = (micros.clamp(from, to) - from) * 100 / speed;
        played.start + rate.nearest_frame(shown).min(played.duration)
    };
    let last_frame = played.start + played.duration - 1;
    // A voice is not captioned after its sound; a clip may hold its last words into the next one.
    let until = match played.voice {
        Some(_) => played.start + played.duration,
        None => video.duration(),
    };
    let anchor_music_id = played.voice.and_then(|music| anchor(project, music));
    let mut words = Vec::new();
    for word in spoken {
        // A word a cut goes through stays with the side that has most of it.
        if !(from..to).contains(&((word.start + word.end) / 2)) {
            continue;
        }
        let start = frame(word.start).min(last_frame);
        words.extend(word.text.split_whitespace().map(|text| Heard {
            media_id: played.media_id,
            source_start: word.start,
            start,
            end: frame(word.end).max(start + 1),
            until,
            anchor_music_id,
            text,
        }));
    }

    words
}

/// A phrase written by hand from `start` on, at most `CAPTION_SECONDS` long and up to the next one.
/// `None` when there is no room.
pub fn add_caption(
    project: &Project,
    video: &Video,
    start: i64,
    text: &str,
) -> Option<(CaptionId, Operation)> {
    let longest = video
        .frame_rate
        .micros_to_frames(CAPTION_SECONDS * 1_000_000);
    let next = video
        .captions
        .iter()
        .map(|caption| caption.start)
        .find(|next| *next > start)
        .unwrap_or(video.duration());
    let mut caption = Caption {
        caption_id: CaptionId::new(),
        start,
        duration: longest.min(next - start),
        text: text.to_owned(),
        look: None,
        style: None,
        words: Vec::new(),
        anchor_music_id: None,
    };
    if caption.duration < 1 {
        return None;
    }

    caption.anchor_music_id = sound_of_caption(project, video, &caption);
    Some((caption.caption_id, video.add_caption(caption)))
}

fn grouped(video: &Video, words: &[Heard]) -> Vec<Caption> {
    let max_pause = video.frame_rate.micros_to_frames(MAX_PAUSE_MICROS);
    let hold = video.frame_rate.micros_to_frames(HOLD_MICROS);
    let max_words = video
        .words_per_line
        .map_or(usize::MAX, |count| count as usize * MAX_LINES);

    let is_same_phrase = |last: &Heard, word: &Heard| {
        // A cut that skips ahead keeps the sentence; going back or to another file does not.
        let is_other_take = word.media_id != last.media_id || word.source_start < last.source_start;
        let is_sentence_over = last.text.ends_with(['.', '!', '?', '…']);
        let is_other_piece = word.until != last.until;

        !is_sentence_over && !is_other_take && !is_other_piece && word.start - last.end <= max_pause
    };
    let mut groups = Vec::new();
    for phrase in words.chunk_by(is_same_phrase) {
        for part in phrase.chunks(max_words) {
            split_evenly(part, &mut groups);
        }
    }

    let mut captions = Vec::with_capacity(groups.len());
    for (index, group) in groups.iter().enumerate() {
        let start = group[0].start;
        let next = groups
            .get(index + 1)
            .map_or(video.duration(), |next| next[0].start);
        let end = group.iter().map(|word| word.end).max().unwrap_or(start);
        let duration = ((end + hold).min(next).min(group[0].until) - start).max(1);
        captions.push(Caption {
            caption_id: CaptionId::new(),
            start,
            duration,
            text: group
                .iter()
                .map(|word| word.text)
                .collect::<Vec<_>>()
                .join(" "),
            look: None,
            style: None,
            words: group
                .iter()
                .map(|word| CaptionWord {
                    start: word.start - start,
                    duration: (word.end - word.start).min(duration),
                    text: word.text.to_owned(),
                    is_key: false,
                })
                .collect(),
            anchor_music_id: group[0].anchor_music_id,
        });
    }

    captions
}

/// Halves a phrase that is too long at the space nearest its middle, so no word is left alone.
fn split_evenly<'a>(words: &'a [Heard<'a>], groups: &mut Vec<&'a [Heard<'a>]>) {
    let ends: Vec<usize> = words
        .iter()
        .scan(0, |end, word| {
            *end += word.text.chars().count() + 1;
            Some(*end)
        })
        .collect();
    let total = ends.last().copied().unwrap_or(0);
    if words.len() < 2 || total <= MAX_CAPTION_CHARS + 1 {
        groups.push(words);
        return;
    }

    let middle = (1..words.len())
        .min_by_key(|&index| ends[index - 1].abs_diff(total / 2))
        .unwrap_or(1);
    split_evenly(&words[..middle], groups);
    split_evenly(&words[middle..], groups);
}

/// The times of an edited text: words that stayed keep theirs, new ones share the time of the
/// words they replace.
pub(crate) fn retimed_words(old: &[CaptionWord], text: &str) -> Vec<CaptionWord> {
    let new: Vec<&str> = text.split_whitespace().collect();
    if old.is_empty() || new.is_empty() {
        return Vec::new();
    }

    // The longest run of words both texts have, in order.
    let mut common = vec![vec![0_u16; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            common[i][j] = if old[i].text == new[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let mut kept = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i].text == new[j] {
            kept.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if common[i + 1][j] >= common[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    kept.push((old.len(), new.len()));

    let mut words: Vec<CaptionWord> = Vec::with_capacity(new.len());
    let (mut next_old, mut next_new) = (0, 0);
    for (old_end, new_end) in kept {
        let replaced = &old[next_old..old_end];
        let is_added_only = replaced.is_empty() && new_end > next_new;

        // Added words have no time of their own: a neighbour gives up a part of its one.
        if !is_added_only {
            shared(replaced, &new[next_new..new_end], &mut words);
            words.extend(old.get(old_end).cloned());
        } else if let Some(previous) = words.pop() {
            shared(&[previous], &new[next_new - 1..new_end], &mut words);
            words.extend(old.get(old_end).cloned());
        } else {
            shared(&old[..1], &new[..=new_end], &mut words);
        }
        (next_old, next_new) = (old_end + 1, new_end + 1);
    }

    words
}

/// Gives `new` the time from the start of `old` to its end, each word by its length.
fn shared(old: &[CaptionWord], new: &[&str], words: &mut Vec<CaptionWord>) {
    let (Some(first), Some(last)) = (old.first(), old.last()) else {
        return;
    };
    let span = last.start + last.duration - first.start;
    let total: i64 = new.iter().map(|word| word.chars().count() as i64).sum();

    let mut before = 0;
    for (index, text) in new.iter().enumerate() {
        let length = text.chars().count() as i64;
        let start = first.start + span * before / total.max(1);
        before += length;
        let end = first.start + span * before / total.max(1);
        words.push(CaptionWord {
            start,
            duration: end - start,
            text: (*text).to_owned(),
            is_key: old.len() == new.len() && old[index].is_key,
        });
    }
}

/// Words that run past their caption are squeezed into it, each keeping its share.
fn fit_words(words: &mut [CaptionWord], duration: i64) {
    let end = words.iter().map(|word| word.start + word.duration).max();
    if let Some(end) = end.filter(|&end| end > duration) {
        move_words(words, duration, end, 0);
    }
}

/// Words past the end of a trimmed caption keep their text and are never reached.
pub(crate) fn clamp_words(words: &mut [CaptionWord], duration: i64) {
    for word in words {
        let end = (word.start + word.duration).min(duration);
        word.start = word.start.min(duration);
        word.duration = end - word.start;
    }
}

/// Word times are counted from the start of the caption: when the start is cut by `cut` frames or
/// the caption is stretched by `numerator / denominator`, they follow the sound.
pub(crate) fn move_words(words: &mut [CaptionWord], numerator: i64, denominator: i64, cut: i64) {
    for word in words {
        let end = (word.start + word.duration) * numerator / denominator - cut;
        word.start = (word.start * numerator / denominator - cut).max(0);
        word.duration = (end - word.start).max(0);
    }
}
