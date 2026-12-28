use std::cmp::Reverse;
use std::path::Path;
use std::sync::Arc;

use editor_agent::load_notes;
use editor_core::{Media, MediaId, media_path};
use editor_library::terms::{score, strength, words};
use editor_media::Analysis;

const WORDS_PER_MOMENT: usize = 16;
const MICROS_PER_MILLI: i64 = 1_000;

pub(super) struct Moment {
    pub media_id: MediaId,
    pub start: i64,
    pub end: i64,
    pub text: String,
    terms: Arc<[String]>,
}

pub(super) fn find(folder: &Path, media: &[Media], query: &str) -> (Vec<Moment>, bool) {
    let mut query: Vec<_> = words(query).map(|(_, _, word)| word).collect();
    let mut hits = Vec::new();
    let mut has_notes = false;
    if query.is_empty() {
        return (Vec::new(), false);
    }
    if query.iter().any(|term| !is_query_filler(term)) {
        query.retain(|term| !is_query_filler(term));
    }
    query.sort_unstable();
    query.dedup();
    let query: Arc<[String]> = query.into();

    for media in media {
        let duration = media.time_base.ticks_to_micros(media.duration).max(0);
        let mut add = |start: i64, end: i64, text: String| {
            if end <= start && start != 0 {
                return;
            }
            let terms: Vec<_> = words(&text).map(|(_, _, word)| word).collect();
            let score = score(&query, &terms);
            if score > 0 {
                hits.push((
                    score,
                    Moment {
                        media_id: media.media_id,
                        start: start.clamp(0, duration),
                        end: end.clamp(0, duration),
                        text,
                        terms: query.clone(),
                    },
                ));
            }
        };
        add(0, duration, media.name.clone());
        if let Some(notes) = load_notes(folder, media.media_id) {
            has_notes |= !notes.is_empty();
            for note in notes {
                add(
                    note.from_ms.saturating_mul(MICROS_PER_MILLI),
                    note.to_ms.saturating_mul(MICROS_PER_MILLI),
                    note.text(),
                );
            }
        }
        if let Some(path) = media_path(folder, &media.file)
            && let Some(analysis) = Analysis::load_for_source(folder, media.media_id, &path)
            && let Some(transcript) = analysis.transcript
        {
            let micros = |tick| analysis.time_base.ticks_to_micros(tick);
            for phrase in transcript
                .words
                .split_inclusive(|word| word.text.trim_end().ends_with(['.', '?', '!']))
            {
                for phrase in phrase.chunks(WORDS_PER_MOMENT) {
                    if let (Some(first), Some(last)) = (phrase.first(), phrase.last()) {
                        let text = phrase
                            .iter()
                            .map(|word| word.text.trim())
                            .collect::<Vec<_>>();
                        add(micros(first.start), micros(last.end), text.join(" "));
                    }
                }
            }
        }
    }

    hits.sort_by_key(|(score, hit)| (Reverse(*score), hit.start));
    (hits.into_iter().map(|(_, hit)| hit).collect(), has_notes)
}

impl Moment {
    pub fn highlights(&self) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        words(&self.text).filter_map(|(start, text, word)| {
            self.terms
                .iter()
                .any(|term| strength(term, &word) > 0)
                .then_some(start..start + text.len())
        })
    }
}

fn is_query_filler(term: &str) -> bool {
    matches!(
        term,
        "where" | "the" | "a" | "an" | "is" | "was" | "где" | "это"
    )
}
