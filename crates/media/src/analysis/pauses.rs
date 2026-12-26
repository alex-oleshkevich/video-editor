use editor_core::TimeBase;

use super::{Span, Word};

// Quiet shorter than this is a breath between words.
const MIN_QUIET_BLOCKS: usize = 20;
// Below this level, in dB of full scale, it is always quiet.
const SILENCE_DB: f32 = -60.0;
// Otherwise quiet is this far under the loud parts, or just over the noise if that is higher.
const UNDER_LOUD_DB: f32 = 35.0;
const LEAST_UNDER_LOUD_DB: f32 = 15.0;
const OVER_NOISE_DB: f32 = 6.0;
// A filler word stands this far from its neighbours.
const FILLER_PAUSE_MICROS: i64 = 150_000;
// How many words after a phrase its second take may start.
const MAX_TAKE_WORDS: usize = 15;
// A phrase said again later counts only from this many words.
const MIN_REPEATED_WORDS: usize = 3;

// Sounds that are never words, with repeated letters written once: "э-э" and "эээ" are "э".
const FILLER_SOUNDS: &[&str] = &[
    "э", "эм", "м", "хм", "ам", "мгм", "е", "ем", "um", "uh", "uhm", "erm", "er", "hm", "m",
];
// Russian, Ukrainian, Belarusian and English words that fill a gap when they stand alone.
const FILLER_WORDS: &[&str] = &[
    "ну",
    "вот",
    "типа",
    "короче",
    "значит",
    "от",
    "типу",
    "коротше",
    "значить",
    "вось",
    "тыпу",
    "карацей",
    "значыць",
    "like",
    "so",
    "well",
    "basically",
    "actually",
];

pub(super) fn level_db(samples: &[f32]) -> f32 {
    let power = samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;

    10.0 * power.max(1e-12).log10()
}

/// A level under this is quiet, for this particular sound.
pub(super) fn quiet_level(levels: &[f32]) -> f32 {
    let mut sorted = levels.to_vec();
    sorted.sort_by(f32::total_cmp);
    let at = |percent: usize| {
        sorted
            .get(sorted.len() * percent / 100)
            .copied()
            .unwrap_or(SILENCE_DB)
    };
    let (noise, loud) = (at(10), at(95));

    (noise + OVER_NOISE_DB)
        .max(loud - UNDER_LOUD_DB)
        .min(loud - LEAST_UNDER_LOUD_DB)
        .max(SILENCE_DB)
}

/// Ranges of quiet blocks in a run of block levels.
pub(super) fn quiet_runs(levels: &[f32]) -> Vec<(usize, usize)> {
    let threshold = quiet_level(levels);

    let mut runs = Vec::new();
    let mut start = None;
    for (index, level) in levels.iter().chain([&f32::INFINITY]).enumerate() {
        if *level < threshold {
            start.get_or_insert(index);
        } else if let Some(from) = start.take()
            && index - from >= MIN_QUIET_BLOCKS
        {
            runs.push((from, index));
        }
    }

    runs
}

/// The parts of `quiet` to cut: at least `min_micros` long, keeping `margin_micros` at both ends.
pub fn pauses(
    quiet: &[Span],
    words: &[Word],
    time_base: TimeBase,
    min_micros: i64,
    margin_micros: i64,
) -> Vec<Span> {
    let min = time_base.micros_to_ticks(min_micros);
    let margin = time_base.micros_to_ticks(margin_micros);
    let mut cuts = Vec::new();
    let mut keep = |start: i64, end: i64| {
        if end - start >= min && end - start > margin * 2 {
            cuts.push(Span {
                start: start + margin,
                end: end - margin,
            });
        }
    };

    for run in quiet {
        let mut start = run.start;
        // A word wholly inside is speech too soft for the level to notice.
        for word in words {
            if word.start >= start && word.end <= run.end {
                keep(start, word.start);
                start = word.end;
            }
        }
        keep(start, run.end);
    }

    cuts
}

/// "Э-э", "um" and the like, and words such as "ну" when they stand alone.
pub fn fillers(words: &[Word], time_base: TimeBase) -> Vec<Span> {
    let pause = time_base.micros_to_ticks(FILLER_PAUSE_MICROS);

    words
        .iter()
        .enumerate()
        .filter(|(index, word)| {
            let plain = plain(&word.text);
            let mut sound: Vec<char> = plain.chars().collect();
            sound.dedup();
            if FILLER_SOUNDS.contains(&sound.iter().collect::<String>().as_str()) {
                return true;
            }

            let is_apart_before = index
                .checked_sub(1)
                .is_none_or(|before| word.start - words[before].end >= pause);
            let is_apart_after = words
                .get(index + 1)
                .is_none_or(|after| after.start - word.end >= pause);

            FILLER_WORDS.contains(&plain.as_str()) && is_apart_before && is_apart_after
        })
        .map(|(_, word)| Span {
            start: word.start,
            end: word.end,
        })
        .collect()
}

/// Words and phrase starts said again: each range is an earlier take, the last one stays.
pub fn repeats(words: &[Word]) -> Vec<Span> {
    let plain: Vec<String> = words.iter().map(|word| plain(&word.text)).collect();
    let mut cuts = Vec::new();
    let mut first = 0;

    while first < words.len() {
        let again = (first + 1..words.len().min(first + MAX_TAKE_WORDS + 1)).find(|&second| {
            let same = plain[first..second]
                .iter()
                .zip(&plain[second..])
                .take_while(|(a, b)| a == b && !a.is_empty())
                .count();

            same == second - first || same >= MIN_REPEATED_WORDS
        });

        match again {
            Some(second) => {
                cuts.push(Span {
                    start: words[first].start,
                    end: words[second].start,
                });
                first = second;
            }
            None => first += 1,
        }
    }

    cuts
}

fn plain(word: &str) -> String {
    word.chars()
        .filter(|letter| letter.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
