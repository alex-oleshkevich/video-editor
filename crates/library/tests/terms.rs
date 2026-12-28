use editor_library::terms::{score, words};

// Exact terms rank higher, and common endings still match.
// GIVEN the search "МЁД, pour"
// WHEN the footage contains "мед pour", "медовый pours", or just "pour"
// THEN the exact normalized words get the highest score
// AND Russian and English verb endings match across forms.
#[test]
fn exact_terms_rank_above_prefixes_in_both_languages() {
    let tokens = |text| words(text).map(|(_, _, word)| word).collect::<Vec<_>>();
    let query = tokens("МЁД, pour");
    assert_eq!(score(&query, &tokens("мед pour")), 4);
    assert_eq!(score(&query, &tokens("медовый pours")), 2);
    assert_eq!(score(&query, &tokens("pour")), 2);
    assert_eq!(
        score(&tokens("poured наливают"), &tokens("pouring наливает")),
        2
    );
    assert_eq!(score(&tokens("по"), &tokens("позже")), 0);
}
