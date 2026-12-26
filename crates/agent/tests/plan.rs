use editor_agent::Changes;

// Big edits wait for the person; small ones do not.
// GIVEN a video of 300 frames at the start of the message
// WHEN the agent cuts it to 240, to 239, moves a clip, or adds a second clip
// THEN only the cut to 240 and the first added clip need no plan
#[test]
fn a_big_edit_needs_a_plan() {
    let start = Changes {
        length_at_start: 300,
        clips_added: 0,
    };
    let added = Changes {
        clips_added: 1,
        ..start
    };

    assert!(!start.needs_plan(240, false, false));
    assert!(start.needs_plan(239, false, false));
    assert!(start.needs_plan(300, false, true));
    assert!(!start.needs_plan(400, true, false));
    assert!(added.needs_plan(500, true, false));
}
