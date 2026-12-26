use editor_core::{Editor, FrameRate, Operation, Platform, PlatformTable, Project, parts};

// Parts are cut at pauses and never inside a word.
// GIVEN 100 frames with a pause at 40..50, a word over 70..90 and parts of at most 40 frames
// WHEN the video is split
// THEN the first cut is inside the pause
// AND the second moves back to the start of the word, so no cut falls inside it
#[test]
fn parts_are_cut_at_pauses_and_never_inside_a_word() {
    let pause = 30..38;
    let word = 60..80;

    let parts = parts(100, 40, &[word], &[pause], &[]);

    assert_eq!(parts, [0..34, 34..60, 60..100]);
}

// The format and platform of a video are one step that can be undone.
// GIVEN a new vertical project
// WHEN it is set to 4:5 for TikTok, then an odd width is asked for
// THEN the video has the size and platform, the odd width is refused
// AND undo restores the project exactly
#[test]
fn a_video_format_is_set_and_undone() {
    let project = Project::new("film");
    let video_id = project.videos[0].video_id;
    let mut editor = Editor::new(project.clone());
    let format = |width| Operation::SetVideoFormat {
        video_id,
        width,
        height: 1350,
        platform: Some(Platform::TikTok),
    };

    editor.apply(format(1080)).expect("apply");
    let video = editor.project().video(video_id).expect("video").clone();
    let refused = editor.apply(format(1081));
    editor.undo(video_id);

    assert_eq!(
        (video.width, video.height, video.platform),
        (1080, 1350, Some(Platform::TikTok))
    );
    assert_eq!(video.frame_rate, FrameRate::THIRTY);
    assert!(refused.is_err());
    assert_eq!(**editor.project(), project);
}

// The settings hold only what the person changed, so later built-in values reach everyone.
// GIVEN settings that set only the Stories length to 45 seconds
// WHEN they are read and written back
// THEN Stories has that length and every other value is the built-in one
// AND the file still holds only the one change
#[test]
fn only_the_changed_zone_values_are_kept() {
    let written = r#"{"stories":{"max_seconds":45}}"#;

    let table: PlatformTable = serde_json::from_str(written).expect("read");

    let built_in = PlatformTable::default().rules(Platform::Stories);
    let stories = table.rules(Platform::Stories);
    assert_eq!(stories.max_seconds, 45);
    assert_eq!(stories.top_percent, built_in.top_percent);
    assert_eq!(serde_json::to_string(&table).expect("write"), written);
}
