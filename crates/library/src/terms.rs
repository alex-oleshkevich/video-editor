const MIN_PREFIX_CHARS: usize = 3;

pub fn words(text: &str) -> impl Iterator<Item = (usize, &str, String)> {
    let mut offset = 0;
    text.split_inclusive(|character: char| !character.is_alphanumeric())
        .filter_map(move |part| {
            let start = offset;
            offset += part.len();
            let word = part.trim_end_matches(|character: char| !character.is_alphanumeric());
            (!word.is_empty()).then(|| (start, word, word.to_lowercase().replace('ё', "е")))
        })
}

pub fn strength(query: &str, word: &str) -> usize {
    if query == word {
        return 2;
    }

    let query = stem(query);
    let word = stem(word);
    let (shorter, longer) = if query.len() < word.len() {
        (query, word)
    } else {
        (word, query)
    };
    usize::from(shorter.chars().count() >= MIN_PREFIX_CHARS && longer.starts_with(shorter))
}

// Longest first, so that the whole ending goes.
const ENDINGS: [&str; 57] = [
    "ами", "ями", "ого", "его", "ому", "ему", "ыми", "ими", "ает", "ают", "яет", "яют", "ешь",
    "ишь", "ить", "ать", "ять", "еть", "ing", "ий", "ый", "ой", "ая", "яя", "ое", "ее", "ые", "ие",
    "ую", "юю", "ом", "ем", "им", "ым", "ам", "ям", "ах", "ях", "ов", "ев", "ей", "ет", "ит", "ут",
    "ют", "ть", "ed", "es", "а", "я", "у", "ю", "о", "е", "ы", "и", "s",
];

/// A word without its ending, so that the forms of a Russian or English word meet.
fn stem(word: &str) -> &str {
    let word = word
        .strip_suffix("ся")
        .or_else(|| word.strip_suffix("сь"))
        .filter(|stem| stem.chars().count() >= MIN_PREFIX_CHARS)
        .unwrap_or(word);

    ENDINGS
        .iter()
        .find_map(|ending| {
            word.strip_suffix(ending)
                .filter(|stem| stem.chars().count() >= MIN_PREFIX_CHARS)
        })
        .unwrap_or(word)
}

pub fn score(query: &[String], words: &[String]) -> usize {
    query
        .iter()
        .map(|term| {
            words
                .iter()
                .map(|word| strength(term, word))
                .max()
                .unwrap_or_default()
        })
        .sum()
}
