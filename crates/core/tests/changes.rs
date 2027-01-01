#![allow(clippy::unwrap_used)]

use editor_core::{
    ChangeKind, Clip, ClipId, Edge, Editor, Item, ItemChange, Media, MediaId, MediaKind, Operation,
    Project, TimeBase, Title, TitleId, TitleStyle, Transition, TransitionKind, VideoId,
};

const SOURCE_TICKS: i64 = 10_000_000;
const SOURCE_STEP: i64 = 2_000_000;

// A clip put earlier is the one that moved; the clips that only slid are no change.
// GIVEN three clips of 30 frames
// WHEN the last one is moved to the start
// THEN the only change is that it moved from frames 60..90 to 0..30
#[test]
fn a_reordered_clip_is_the_only_one_that_moved() {
    let (mut editor, video_id, clips) = project_with_clips(&[30, 30, 30]);

    let changes = changes_of(
        &mut editor,
        Operation::MoveClip {
            video_id,
            clip_id: clips[2],
            to_index: 0,
        },
    );

    assert_eq!(
        changes,
        [ItemChange {
            item: Item::Clip(clips[2]),
            kind: ChangeKind::Moved { from: (60, 90) },
            span: (0, 30),
        }]
    );
}

// A title that slides along with its clips is no change; one moved alone is.
// GIVEN two clips and a title on the second one
// WHEN a clip is inserted at the start, and then the title is moved by hand
// THEN the insert shows the new clip only
// AND the move shows the title with its old frames
#[test]
fn an_insert_shows_the_new_clip_and_not_the_title_it_pushed() {
    let (mut editor, video_id, _) = project_with_clips(&[30, 30]);
    let title_id = TitleId::new();
    let title = |start| title_at(title_id, start);
    editor
        .apply(Operation::AddTitle {
            video_id,
            title: title(35),
        })
        .unwrap();
    let media_id = editor.project().media[0].media_id;
    let clip = Clip::new(media_id, 6 * SOURCE_STEP, 10);
    let clip_id = clip.clip_id;

    let inserted = changes_of(
        &mut editor,
        Operation::InsertClip {
            video_id,
            index: 0,
            clip,
        },
    );
    let start = editor.project().videos[0].titles[0].start;
    let moved = changes_of(
        &mut editor,
        Operation::UpdateTitle {
            video_id,
            title: title(start - 30),
        },
    );

    assert_eq!(
        inserted,
        [ItemChange {
            item: Item::Clip(clip_id),
            kind: ChangeKind::New,
            span: (0, 10),
        }]
    );
    assert_eq!(
        moved,
        [ItemChange {
            item: Item::Title(title_id),
            kind: ChangeKind::Moved {
                from: (start, start + 20)
            },
            span: (start - 30, start - 10),
        }]
    );
}

// Pauses cut out of a clip leave seams, not new clips.
// GIVEN a clip of 90 frames
// WHEN frames 20..30 and 50..55 are cut out
// THEN there is a seam at frame 20 of 10 frames and one at frame 40 of 5 frames
#[test]
fn a_cut_leaves_seams_where_frames_are_gone() {
    let (mut editor, video_id, _) = project_with_clips(&[90]);

    let changes = changes_of(
        &mut editor,
        Operation::CutRanges {
            video_id,
            ranges: vec![(20, 30), (50, 55)],
        },
    );

    let kinds: Vec<ChangeKind> = changes.iter().map(|change| change.kind).collect();
    assert_eq!(
        kinds,
        [
            ChangeKind::Cut { at: 20, length: 10 },
            ChangeKind::Cut { at: 40, length: 5 },
        ]
    );
}

// A trim and a transition each show as what they are, with what was there before.
// GIVEN two clips of 30 frames
// WHEN the first is trimmed by 10 frames, and then gets a zoom transition
// THEN the trim carries the old frames of the clip
// AND the transition carries the frame of the cut and its kind
#[test]
fn a_trim_and_a_transition_name_what_they_did() {
    let (mut editor, video_id, clips) = project_with_clips(&[30, 30]);

    let trimmed = changes_of(
        &mut editor,
        Operation::TrimClip {
            video_id,
            clip_id: clips[0],
            edge: Edge::End,
            by: -10,
        },
    );
    let joined = changes_of(
        &mut editor,
        Operation::SetClipTransition {
            video_id,
            clip_id: clips[0],
            transition: Some(Transition {
                kind: TransitionKind::Zoom,
                duration: 6,
                sound: None,
            }),
        },
    );

    assert_eq!(
        trimmed,
        [ItemChange {
            item: Item::Clip(clips[0]),
            kind: ChangeKind::Trimmed { from: (0, 30) },
            span: (0, 20),
        }]
    );
    assert_eq!(
        joined,
        [ItemChange {
            item: Item::Clip(clips[0]),
            kind: ChangeKind::Transition {
                at: 20,
                kind: Some(TransitionKind::Zoom),
            },
            span: (0, 20),
        }]
    );
}

// A title is named when the person or the agent put it elsewhere, also in the same turn as a cut.
// GIVEN two clips of 60 and 90 frames, one title on the first and two on the second
// WHEN frames 10..30 are cut out, one of the titles on the second clip is put 30 frames later and
//      the title of the first is deleted
// THEN the title that slid with its clip is no change
// AND the one put elsewhere moved
// AND the deleted one would begin where the cut left its frame
#[test]
fn a_cut_does_not_hide_a_title_moved_with_it() {
    let (mut editor, video_id, _) = project_with_clips(&[60, 90]);
    let (gone, slid, moved) = (TitleId::new(), TitleId::new(), TitleId::new());
    for title in [title_at(gone, 35), title_at(slid, 62), title_at(moved, 85)] {
        editor
            .apply(Operation::AddTitle { video_id, title })
            .unwrap();
    }
    let before = editor.project().clone();

    let cut = Operation::CutRanges {
        video_id,
        ranges: vec![(10, 30)],
    };
    editor.apply(cut).unwrap();
    let mut put = editor.project().videos[0].titles.clone();
    put.retain(|title| title.title_id == moved);
    put[0].start += 30;
    let title = put.remove(0);
    let to = title.start;
    editor
        .apply(Operation::UpdateTitle { video_id, title })
        .unwrap();
    editor
        .apply(Operation::DeleteTitle {
            video_id,
            title_id: gone,
        })
        .unwrap();

    let titles: Vec<ItemChange> = all_changes(&before, &editor)
        .into_iter()
        .filter(|change| matches!(change.item, Item::Title(_)))
        .collect();
    assert_eq!(
        titles,
        [
            ItemChange {
                item: Item::Title(moved),
                kind: ChangeKind::Moved { from: (85, 105) },
                span: (to, to + 20),
            },
            ItemChange {
                item: Item::Title(gone),
                kind: ChangeKind::Removed { track: 0 },
                span: (15, 35),
            },
        ]
    );
}

// Ticks round at each split, so the parts of a clip can end a tick after it.
// GIVEN a clip of 100 frames, whose frame 50 is between two ticks
// WHEN frames 40..50 are cut out
// THEN the only change is a seam of 10 frames at frame 40
#[test]
fn a_cut_between_two_ticks_is_still_a_cut() {
    let (mut editor, video_id, _) = project_with_clips(&[100]);

    let changes = changes_of(
        &mut editor,
        Operation::CutRanges {
            video_id,
            ranges: vec![(40, 50)],
        },
    );

    let kinds: Vec<ChangeKind> = changes.iter().map(|change| change.kind).collect();
    assert_eq!(kinds, [ChangeKind::Cut { at: 40, length: 10 }]);
}

// Another speed of a part takes no frames out.
// GIVEN a clip of 90 frames split at frame 60
// WHEN the first part is set to double or half speed
// THEN there is a split where that part ends now with nothing gone, and a changed first part
#[test]
fn a_split_and_another_speed_of_a_part_cut_nothing() {
    for (speed_percent, at) in [(200, 30), (50, 120)] {
        let (mut editor, video_id, clips) = project_with_clips(&[90]);
        let before = editor.project().clone();
        split(&mut editor, video_id, clips[0], 60);

        editor
            .apply(Operation::SetClipSpeed {
                video_id,
                clip_id: clips[0],
                speed_percent,
            })
            .unwrap();

        let kinds: Vec<ChangeKind> = all_changes(&before, &editor)
            .iter()
            .map(|change| change.kind)
            .collect();
        assert_eq!(
            kinds,
            [ChangeKind::Cut { at, length: 0 }, ChangeKind::Changed]
        );
    }
}

// The end of a clip put first is a move, not a cut that took frames out.
// GIVEN a clip of 90 frames
// WHEN it is split at frame 60 and the second part is put first
// THEN the second part moved from 60..90 to 0..30, and nothing else changed
#[test]
fn a_part_split_off_and_put_first_only_moved() {
    let (mut editor, video_id, clips) = project_with_clips(&[90]);
    let before = editor.project().clone();

    let second = split(&mut editor, video_id, clips[0], 60);
    editor
        .apply(Operation::MoveClip {
            video_id,
            clip_id: second,
            to_index: 0,
        })
        .unwrap();

    let moved = ItemChange {
        item: Item::Clip(second),
        kind: ChangeKind::Moved { from: (60, 90) },
        span: (0, 30),
    };
    assert_eq!(all_changes(&before, &editor), [moved]);
}

// A still put in the middle of a clip is a new clip, and no cut.
// GIVEN a clip of 90 frames split at frame 40
// WHEN a frozen frame of its source is put between the parts
// THEN from the whole clip on, the only change is the new clip at 40..70
#[test]
fn a_frozen_frame_between_two_parts_is_a_new_clip() {
    let (mut editor, video_id, clips) = project_with_clips(&[90]);
    let before = editor.project().clone();
    split(&mut editor, video_id, clips[0], 40);
    let media_id = editor.project().media[0].media_id;
    let still = Clip {
        is_frozen: true,
        ..Clip::new(media_id, SOURCE_STEP / 4, 30)
    };
    let clip_id = still.clip_id;

    editor
        .apply(Operation::InsertClip {
            video_id,
            index: 1,
            clip: still,
        })
        .unwrap();

    let new = ItemChange {
        item: Item::Clip(clip_id),
        kind: ChangeKind::New,
        span: (40, 70),
    };
    assert_eq!(all_changes(&before, &editor), [new]);
}

// Undoing a split brings nothing new and removes nothing.
// GIVEN a clip split in two
// WHEN the split is undone
// THEN the clip changed, and no clip is removed
#[test]
fn a_split_taken_back_removes_nothing() {
    let (mut editor, video_id, clips) = project_with_clips(&[90, 30]);
    split(&mut editor, video_id, clips[0], 60);
    let before = editor.project().clone();

    editor.undo(video_id);

    let whole = ItemChange {
        item: Item::Clip(clips[0]),
        kind: ChangeKind::Changed,
        span: (0, 90),
    };
    assert_eq!(all_changes(&before, &editor), [whole]);
}

// A removed clip is shown where the clips around it meet now.
// GIVEN three clips of 30 frames
// WHEN the second half of the first and the whole second are cut out
// THEN the first is trimmed
// AND the second would begin at frame 15, where the third is now
#[test]
fn a_removed_clip_is_where_its_neighbours_meet() {
    let (mut editor, video_id, clips) = project_with_clips(&[30, 30, 30]);

    let changes = changes_of(
        &mut editor,
        Operation::CutRanges {
            video_id,
            ranges: vec![(15, 60)],
        },
    );

    assert_eq!(
        changes,
        [
            ItemChange {
                item: Item::Clip(clips[0]),
                kind: ChangeKind::Trimmed { from: (0, 30) },
                span: (0, 15),
            },
            ItemChange {
                item: Item::Clip(clips[1]),
                kind: ChangeKind::Removed { track: 0 },
                span: (15, 45),
            },
        ]
    );
}

fn split(editor: &mut Editor, video_id: VideoId, clip_id: ClipId, at: i64) -> ClipId {
    editor
        .apply(Operation::SplitClip {
            video_id,
            clip_id,
            at,
        })
        .unwrap();
    let clips = &editor.project().videos[0].clips;
    let index = clips.iter().position(|clip| clip.clip_id == clip_id);

    clips[index.unwrap() + 1].clip_id
}

fn all_changes(before: &Project, editor: &Editor) -> Vec<ItemChange> {
    let after = editor.project();

    after.videos[0].changes_since(&before.videos[0], &after.media)
}

fn changes_of(editor: &mut Editor, operation: Operation) -> Vec<ItemChange> {
    let before = editor.project().clone();
    editor.apply(operation).unwrap();

    all_changes(&before, editor)
}

fn title_at(title_id: TitleId, start: i64) -> Title {
    Title {
        title_id,
        start,
        duration: 20,
        text: "Кофе".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: Default::default(),
        track: 0,
        animation: Default::default(),
    }
}

/// Each clip shows its own part of one long source.
fn project_with_clips(durations: &[i64]) -> (Editor, VideoId, Vec<ClipId>) {
    let mut project = Project::new("Кофе");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "coffee.mp4".into(),
        file: "sources/coffee.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: SOURCE_TICKS * 2,
        width: 1080,
        height: 1920,
        has_audio: true,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    project.videos[0].clips = durations
        .iter()
        .enumerate()
        .map(|(index, duration)| Clip::new(media_id, index as i64 * SOURCE_STEP, *duration))
        .collect();
    let video_id = project.videos[0].video_id;
    let clips = project.videos[0].clips.iter();
    let clips = clips.map(|clip| clip.clip_id).collect();

    (Editor::new(project), video_id, clips)
}
