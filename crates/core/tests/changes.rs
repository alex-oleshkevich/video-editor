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
    let title = |start| Title {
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
    };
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

fn changes_of(editor: &mut Editor, operation: Operation) -> Vec<ItemChange> {
    let before = editor.project().clone();
    editor.apply(operation).unwrap();
    let after = editor.project();

    after.videos[0].changes_since(&before.videos[0], &after.media)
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
