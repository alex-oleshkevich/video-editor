use editor_core::{
    CaptionId, Clip, Editor, FrameRate, Measured, Media, MediaId, MediaKind, Operation, Platform,
    PlatformTable, Problem, Project, ReviewText, ShownText, TimeBase, parts, review, speech_scraps,
};

// Parts end with a sentence where one fits, else are cut at pauses, and never inside a word.
// GIVEN 100 frames with pauses at 30..38 and 90..95, a word over 60..80 and a 40-frame limit
// WHEN the video is split
// THEN the first cut is inside the pause
// AND the second moves back to the start of the word, so no cut falls inside it
// AND with a sentence that ends at 28 the first cut is there, not in the later pause
#[test]
fn parts_are_cut_at_pauses_and_never_inside_a_word() {
    let pauses = [30..38, 90..95];
    let word = 60..80;

    let cut = parts(100, 40, std::slice::from_ref(&word), &[], &pauses, &[]);
    let at_sentence = parts(100, 40, &[word], &[28], &pauses, &[]);

    assert_eq!(cut, [0..34, 34..60, 60..100]);
    assert_eq!(at_sentence[0], 0..28);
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

// A meme put in without a place covers neither the captions nor the platform's buttons.
// GIVEN a vertical video for Reels with captions at 720 thousandths
// WHEN a free place is asked for a square meme at 60 % and for a tall one
// THEN each sits between the top of the safe area and the captions
// AND the tall one is made smaller to fit
#[test]
fn a_free_place_is_clear_of_captions_and_platform() {
    let mut project = Project::new("film");
    let video = &mut project.videos[0];
    video.platform = Some(Platform::Reels);
    video.caption_center_y = Some(720);
    let platforms = PlatformTable::default();

    for (size, scale) in [((500, 500), 60), ((500, 1000), 50)] {
        let place = platforms.free_place(video, size, 60);
        let fit = (1080.0 / size.0 as f32).min(1920.0 / size.1 as f32);
        let half = size.1 as f32 * fit * place.scale_percent as f32 / 100.0 / 1920.0 * 500.0;

        assert_eq!((place.center_x, place.scale_percent), (500, scale));
        assert!(place.center_y as f32 - half >= 120.0);
        assert!(place.center_y as f32 + half <= 620.0);
    }
}

// Every platform is vertical, so a wide frame is not checked for any of them.
// GIVEN a video for Reels with a caption near the bottom
// WHEN it is checked in a vertical frame and in a wide one
// THEN the caption is under the buttons only in the vertical frame, not in a feed post either
// AND the wide frame has no platform, with the choice still kept
#[test]
fn a_wide_frame_takes_no_vertical_platform() {
    let mut project = Project::new("film");
    let video = &mut project.videos[0];
    video.platform = Some(Platform::Reels);
    let is_covered = |video: &editor_core::Video| {
        let measured = Measured {
            first_word: Some(0),
            unknown_speech_at: None,
            texts: vec![ShownText {
                id: ReviewText::Caption(CaptionId::new()),
                at: 0,
                left: 0,
                top: i64::from(video.height) - 100,
                right: i64::from(video.width),
                bottom: i64::from(video.height),
            }],
            loudness: None,
            ..Measured::default()
        };
        review(video, &measured, &PlatformTable::default())
            .iter()
            .any(|finding| matches!(finding.problem, Problem::CaptionsCovered { .. }))
    };

    let in_vertical = is_covered(video);
    for feed_post in [(1080, 1350), (1080, 1080)] {
        (video.width, video.height) = feed_post;
        assert!(!is_covered(video));
    }
    (video.width, video.height) = (1920, 1080);

    assert!(in_vertical);
    assert!(!is_covered(video));
    assert_eq!(video.active_platform(), None);
    assert_eq!(video.platform, Some(Platform::Reels));
}

// A Stories viewer gets a poll or a link, so its place stays free.
// GIVEN a vertical video for Stories with a title in the sticker place
// WHEN it is checked and a free place is asked for a meme
// THEN the title gets a remark and the meme goes below the place
#[test]
fn stories_keep_a_place_for_a_poll_or_a_link() {
    let mut project = Project::new("film");
    let video = &mut project.videos[0];
    video.platform = Some(Platform::Stories);
    let platforms = PlatformTable::default();
    let (_, end) = platforms
        .rules(Platform::Stories)
        .sticker_place
        .expect("a place");
    let end = i64::from(end) * i64::from(video.height) / 100;
    let measured = Measured {
        first_word: Some(0),
        unknown_speech_at: None,
        texts: vec![ShownText {
            id: ReviewText::Caption(CaptionId::new()),
            at: 0,
            left: 100,
            top: end - 100,
            right: 900,
            bottom: end - 20,
        }],
        loudness: None,
        ..Measured::default()
    };

    let findings = review(video, &measured, &platforms);
    let meme = platforms.free_place(video, (500, 500), 40);

    assert!(
        findings
            .iter()
            .any(|finding| { matches!(finding.problem, Problem::StickerPlaceTaken { .. }) })
    );
    let half = 500.0 * meme.scale_percent as f32 / 100.0 * 1080.0 / 1920.0;
    assert!(meme.center_y as f32 - half >= (end * 1000 / i64::from(video.height)) as f32);
}

// The check names music that is not heard and an end that is almost silent.
// GIVEN music 26 dB under the speech and last seconds 20 LU under the whole video
// WHEN the video is checked, then again with 18 dB and 8 LU
// THEN both are named the first time AND neither the second
#[test]
fn the_check_names_unheard_music_and_a_silent_end() {
    let project = Project::new("film");
    let problems = |db, lu| {
        let measured = Measured {
            first_word: Some(0),
            music_under_voice_db: Some(db),
            end_under_lu: Some(lu),
            ..Measured::default()
        };
        review(&project.videos[0], &measured, &PlatformTable::default())
            .into_iter()
            .map(|finding| finding.problem)
            .collect::<Vec<_>>()
    };

    assert_eq!(
        problems(26.0, 20.0),
        [Problem::UnheardMusic { db: 26.0 }, Problem::QuietEnd]
    );
    assert!(problems(18.0, 8.0).is_empty());
}

// Quiet sound is not named when no clip can be turned up.
// GIVEN a mix of -25 LUFS from one clip
// WHEN it is checked at 100 percent and at 200
// THEN only the first check names it
#[test]
fn quiet_sound_is_named_only_while_a_clip_can_be_louder() {
    let mut project = Project::new("film");
    let video = &mut project.videos[0];
    video.clips.push(Clip::new(MediaId::new(), 0, 60));
    let measured = Measured {
        first_word: Some(0),
        loudness: Some(-25.0),
        ..Measured::default()
    };
    let is_named = |video: &editor_core::Video| {
        review(video, &measured, &PlatformTable::default())
            .iter()
            .any(|finding| matches!(finding.problem, Problem::Quiet { .. }))
    };

    assert!(is_named(video));
    video.clips[0].volume_percent = 200;
    assert!(!is_named(video));
}

// A short piece of speech cut off on both sides is named.
// GIVEN clips of 2 s, 0.5 s and 2 s of one source with speech all along
// WHEN the short one is taken from elsewhere, then from where the first stops
// THEN it is named the first time and not the second
#[test]
fn a_scrap_of_speech_is_named() {
    let mut project = Project::new("film");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "talk.mp4".into(),
        file: "sources/talk.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: 60_000_000,
        width: 1080,
        height: 1920,
        has_audio: true,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    project.videos[0].clips = vec![
        Clip::new(media_id, 0, 60),
        Clip::new(media_id, 10_000_000, 15),
        Clip::new(media_id, 20_000_000, 60),
    ];
    let words = std::slice::from_ref(&(0..135));
    let scraps = |project: &Project| speech_scraps(project, &project.videos[0], words);

    let cut_off = scraps(&project);
    project.videos[0].clips[1].source_start = 2_000_000;

    assert_eq!(cut_off, [(60, project.videos[0].clips[1].clip_id)]);
    assert!(scraps(&project).is_empty());
}
