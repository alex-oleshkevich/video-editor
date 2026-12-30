use editor_agent::{Advice, Changes, ChangesByVideo, ReturnToStep, ToolAction};
use editor_core::{Platform, VideoId};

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

// Advice only must not let a change through.
// GIVEN the person wants advice only
// WHEN the agent exports, undoes, looks at the project or looks for issues
// THEN the first two count as changes and the last two do not
// AND reading history is a look, but a return counts as a change
#[test]
fn advice_only_tells_a_change_from_a_look() {
    let platforms = vec![Platform::Stories];

    let export = ToolAction::Export {
        platforms,
        is_youtube: false,
        options: Default::default(),
    };

    assert!(export.changes_something());
    assert!(ToolAction::Undo.changes_something());
    assert!(!ToolAction::GetProject.changes_something());
    assert!(!ToolAction::Review.changes_something());
    assert!(!ToolAction::GetHistory.changes_something());
    assert!(
        ToolAction::ReturnToStep(ReturnToStep {
            step_id: "start".into()
        })
        .changes_something()
    );
}

// Looking at another video does not reset what counts as a big edit.
// GIVEN two videos, and one clip the agent added to the first
// WHEN it looks at the second and comes back
// THEN the first still has its clip and its start length, and the second has none
#[test]
fn the_counts_of_a_big_edit_are_kept_for_each_video() {
    let (first, second) = (VideoId::new(), VideoId::new());
    let mut changes = ChangesByVideo::new([(first, 300), (second, 90)]);

    changes.add_clips(first, 1);

    assert_eq!(changes.of(second).clips_added, 0);
    assert_eq!(changes.of(second).length_at_start, 90);
    assert_eq!(changes.of(first).clips_added, 1);
    assert!(changes.of(first).needs_plan(500, true, false));
}

// Subsequent edits are measured against the restored length.
// GIVEN a reply starts with a 100-frame video and a 40-frame video, and adds a clip to the first
// WHEN returns shorten the first to 40 frames and lengthen the second to 100 frames
// THEN a title on the first needs no plan, a cut to 79 frames on the second needs one
// AND adding another clip to the first still needs a plan
#[test]
fn a_return_resets_the_length_used_for_the_next_edit() {
    let (shorter, longer) = (VideoId::new(), VideoId::new());
    let mut changes = ChangesByVideo::new([(shorter, 100), (longer, 40)]);
    changes.add_clips(shorter, 1);

    changes.set_start_length(shorter, 40);
    changes.set_start_length(longer, 100);

    assert_eq!(
        (
            changes.of(shorter).needs_plan(40, false, false),
            changes.of(longer).needs_plan(79, false, false),
            changes.of(shorter).needs_plan(40, true, false),
        ),
        (false, true, true)
    );
}

// Turning "advice only" on takes back what the person said yes to before.
// GIVEN a yes given while the switch is off
// WHEN the switch is turned on, and then the person says yes again
// THEN the first yes and no yes are refused, and the second is not
// AND the second is taken back too once the switch is turned off and on
#[test]
fn turning_advice_only_on_takes_back_every_yes() {
    let mut advice = Advice::new();
    let before = advice.yes();
    assert!(!advice.refuses(None));

    advice.set(true);
    let after = advice.yes();

    assert!(advice.refuses(Some(before)));
    assert!(advice.refuses(None));
    assert!(!advice.refuses(Some(after)));

    advice.set(false);
    advice.set(true);

    assert!(advice.refuses(Some(after)));
}
