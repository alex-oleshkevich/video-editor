#![allow(clippy::unwrap_used)]

use editor_core::{
    Author, Camera, CameraKind, Caption, CaptionId, CaptionStyle, CaptionWord, Clip,
    ClipBackground, ColorAdjustment, Edge, Editor, EffectId, EffectKind, EffectLayer, FrameRate,
    GeneratedVariant, GreenScreen, Item, Keyframe, Media, MediaId, MediaKind, MessageId, MusicClip,
    MusicId, Operation, OperationError, Overlay, OverlayId, Placement, Platform, Pose, Project,
    Property, SoundItem, Split, Sticker, StickerAppearance, StickerKind, StyleOverride, Target,
    TextAnimation, TextLook, TimeBase, Title, TitleId, TitleStyle, Track, TrackKind, Transition,
    TransitionKind, TransitionSound, Video, VideoId, VideoStyle, is_as_sent, place_result,
    sent_range, split_screen, swap_clip, value_at, version_ceiling,
};

const SOURCE_TICKS: i64 = 10_000_000;

// One undo restores the style while a manual grade survives a new style.
// GIVEN two clips, with a manual grade on the first clip
// WHEN Calm and then Film are applied
// THEN the first clip keeps its grade and the second clip takes Film
// AND one undo restores the Calm project exactly
#[test]
fn applying_a_style_keeps_a_manual_clip_grade_and_undoes_in_one_step() {
    let (mut editor, video_id) = project_with_clips(&[30, 30]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let color = ColorAdjustment {
        contrast: 25,
        ..ColorAdjustment::default()
    };
    editor
        .apply(Operation::SetClipColor {
            video_id,
            clip_id,
            color,
        })
        .unwrap();
    editor
        .apply(Operation::SetLook {
            video_id,
            style: Some(VideoStyle::Calm),
            range: None,
        })
        .unwrap();
    let second_clip_id = editor.project().videos[0].clips[1].clip_id;
    editor
        .apply(Operation::SetClipCamera {
            video_id,
            clip_id: second_clip_id,
            camera: None,
        })
        .unwrap();
    let calm = editor.project().clone();
    editor
        .apply(Operation::SetLook {
            video_id,
            style: Some(VideoStyle::Film),
            range: None,
        })
        .unwrap();

    let film = &editor.project().videos[0];
    assert_eq!(film.clips[0].color, color);
    assert_ne!(film.clips[1].color, calm.videos[0].clips[1].color);
    assert_eq!(film.clips[1].camera, None);
    editor.undo(video_id);
    assert_eq!(editor.project(), &calm);
}

// Taking the style off keeps what was set by hand, and a later style applies to the rest.
// GIVEN two clips under Calm, with a manual grade on the first clip
// WHEN the style is taken off and then Film is applied
// THEN taking it off leaves the grade, makes the second clip plain and resets the captions
// AND Film then gives the second clip its color
// AND one undo of taking it off returns the Calm project exactly
#[test]
fn taking_the_style_off_keeps_manual_changes_and_lets_a_later_style_apply() {
    let (mut editor, video_id) = project_with_clips(&[30, 30]);
    let style = |style| Operation::SetLook {
        video_id,
        style,
        range: None,
    };
    editor.apply(style(Some(VideoStyle::Calm))).unwrap();
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let color = ColorAdjustment {
        contrast: 25,
        ..ColorAdjustment::default()
    };
    editor
        .apply(Operation::SetClipColor {
            video_id,
            clip_id,
            color,
        })
        .unwrap();
    let calm = editor.project().clone();

    editor.apply(style(None)).unwrap();

    let plain = &editor.project().videos[0];
    assert_eq!(plain.style, None);
    assert_eq!(plain.clips[0].color, color);
    assert_eq!(plain.clips[1].color, ColorAdjustment::default());
    assert_eq!(plain.clips[0].transition, None);
    assert_eq!(plain.clips[1].camera, None);
    assert_eq!(plain.caption_style, Video::vertical("").caption_style);
    assert!(plain.caption_look.is_empty());
    editor.undo(video_id);
    assert_eq!(editor.project(), &calm);

    editor.apply(style(None)).unwrap();
    editor.apply(style(Some(VideoStyle::Film))).unwrap();
    let film = &editor.project().videos[0];
    assert_eq!(film.clips[0].color, color);
    assert_ne!(film.clips[1].color, ColorAdjustment::default());
}

// A style on a range changes only what is inside it.
// GIVEN two clips of 30 frames each
// WHEN Film is applied to the range from frame 20 to frame 45
// THEN the clips are 20, 10, 15 and 15 frames long
// AND the two inside have the color of Film and a transition between them
// AND the clips outside, the cuts at the edges and the style of the video stay as they were
// AND one undo returns the project
#[test]
fn a_style_on_a_range_over_a_cut_changes_only_what_is_inside() {
    let (mut editor, video_id) = project_with_clips(&[30, 30]);
    let before = editor.project().clone();

    editor
        .apply(Operation::SetLook {
            video_id,
            style: Some(VideoStyle::Film),
            range: Some((20, 45)),
        })
        .unwrap();

    assert_eq!(durations(&editor), [20, 10, 15, 15]);
    let video = &editor.project().videos[0];
    let graded: Vec<bool> = video
        .clips
        .iter()
        .map(|clip| clip.color != ColorAdjustment::default())
        .collect();
    assert_eq!(graded, [false, true, true, false]);
    let transitions: Vec<bool> = video
        .clips
        .iter()
        .map(|clip| clip.transition.is_some())
        .collect();
    assert_eq!(transitions, [false, true, false, false]);
    assert_eq!(video.style, None);
    editor.undo(video_id);
    assert_eq!(editor.project(), &before);
}

// An effect layer keeps its animation and respects the track lock.
// GIVEN a 20-frame effect over the cut between two clips
// WHEN the effect is read halfway through and then deleted on the locked track
// THEN the strength is halfway between its keys and the delete is refused
#[test]
fn effect_strength_changes_across_a_cut_and_the_effect_track_can_be_locked() {
    let (mut editor, video_id) = project_with_clips(&[30, 30]);
    let effect_id = EffectId::new();
    let key = |at, value| Keyframe {
        at,
        property: Property::EffectStrengthPercent,
        value,
    };
    editor
        .apply(Operation::AddEffectLayer {
            video_id,
            layer: EffectLayer {
                effect_id,
                start: 20,
                duration: 20,
                kind: Some(EffectKind::Grain),
                strength_percent: 100,
                filter: None,
                color: ColorAdjustment::default(),
                keyframes: vec![key(0, 0), key(20, 100)],
            },
        })
        .unwrap();
    assert_eq!(editor.project().videos[0].effects[0].strength_at(30), 50);

    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Effects,
            index: 0,
            track: Track {
                is_locked: true,
                ..Track::default()
            },
        })
        .unwrap();
    assert!(matches!(
        editor.apply(Operation::DeleteEffectLayer {
            video_id,
            effect_id
        }),
        Err(OperationError::LockedTrack(TrackKind::Effects, 0))
    ));
}

// A cut keeps every effect on its pictures, and a locked effects track refuses it.
// GIVEN two clips of 9 seconds and effects at 10-12 s, 4-6 s and 3-4 s
// WHEN 2-5 s is cut out
// THEN the first effect moves to 7-9 s
// AND the second covers 2-3 s with its keyframes on the same pictures, and the third is gone
// AND one undo restores the project
// AND with the effects track locked the cut is refused and changes nothing
#[test]
fn a_cut_keeps_effects_on_their_pictures() {
    let (mut editor, video_id) = project_with_clips(&[270, 270]);
    let key = |at, value| Keyframe {
        at,
        property: Property::EffectStrengthPercent,
        value,
    };
    let layer = |start, duration, keyframes| EffectLayer {
        effect_id: EffectId::new(),
        start,
        duration,
        kind: Some(EffectKind::Grain),
        strength_percent: 100,
        filter: None,
        color: ColorAdjustment::default(),
        keyframes,
    };
    for layer in [
        layer(300, 60, Vec::new()),
        layer(120, 60, vec![key(0, 0), key(45, 100)]),
        layer(90, 30, Vec::new()),
    ] {
        editor
            .apply(Operation::AddEffectLayer { video_id, layer })
            .unwrap();
    }
    let before = editor.project().clone();
    let cut = Operation::CutRanges {
        video_id,
        ranges: vec![(60, 150)],
    };

    editor.apply(cut.clone()).unwrap();

    let effects = &editor.project().videos[0].effects;
    let spans: Vec<(i64, i64)> = effects
        .iter()
        .map(|layer| (layer.start, layer.duration))
        .collect();
    assert_eq!(spans, [(60, 30), (210, 60)]);
    assert_eq!(effects[0].keyframes, [key(0, 0), key(15, 100)]);
    editor.undo(video_id);
    assert_eq!(editor.project(), &before);

    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Effects,
            index: 0,
            track: Track {
                is_locked: true,
                ..Track::default()
            },
        })
        .unwrap();
    let locked = editor.project().clone();
    assert!(matches!(
        editor.apply(cut),
        Err(OperationError::LockedTrack(TrackKind::Effects, 0))
    ));
    assert_eq!(editor.project(), &locked);
}

// An effect stays on its pictures when clips are edited, and a locked effects track refuses that.
// GIVEN clips of 30, 60 and 30 frames, an effect with two keys on the second clip and one on them all
// WHEN the first clip is deleted, moved to the end, loses 10 frames of its head or plays twice as fast
// THEN the first effect is on the same frames of the second clip with its keys
// AND the other one still covers the whole video, not more
// AND one undo restores the project
// AND with the effects track locked each edit is refused and changes nothing
#[test]
fn clip_edits_keep_effects_on_their_pictures() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 30]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let key = |at, value| Keyframe {
        at,
        property: Property::EffectStrengthPercent,
        value,
    };
    let keys = vec![key(0, 0), key(50, 100)];
    for (start, duration, keyframes) in [(0, 120, Vec::new()), (40, 50, keys.clone())] {
        let layer = EffectLayer {
            effect_id: EffectId::new(),
            start,
            duration,
            kind: Some(EffectKind::Grain),
            strength_percent: 100,
            filter: None,
            color: ColorAdjustment::default(),
            keyframes,
        };
        editor
            .apply(Operation::AddEffectLayer { video_id, layer })
            .unwrap();
    }
    let before = editor.project().clone();
    let edits = [
        (Operation::DeleteClip { video_id, clip_id }, 10, 90),
        (
            Operation::MoveClip {
                video_id,
                clip_id,
                to_index: 2,
            },
            10,
            120,
        ),
        (
            Operation::TrimClip {
                video_id,
                clip_id,
                edge: Edge::Start,
                by: 10,
            },
            30,
            110,
        ),
        (
            Operation::SetClipSpeed {
                video_id,
                clip_id,
                speed_percent: 200,
            },
            25,
            105,
        ),
    ];

    for (edit, start, end) in &edits {
        editor.apply(edit.clone()).unwrap();
        let video = &editor.project().videos[0];
        assert_eq!(video.duration(), *end);
        let [all, one] = &video.effects[..] else {
            panic!("two effects after {edit:?}");
        };
        assert_eq!((all.start, all.duration), (0, *end), "{edit:?}");
        assert_eq!((one.start, one.duration), (*start, 50), "{edit:?}");
        assert_eq!(one.keyframes, keys, "{edit:?}");
        editor.undo(video_id);
        assert_eq!(editor.project(), &before);
    }

    let track = Track {
        is_locked: true,
        ..Track::default()
    };
    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Effects,
            index: 0,
            track,
        })
        .unwrap();
    let locked = editor.project().clone();
    for (edit, ..) in edits {
        assert_eq!(
            editor.apply(edit),
            Err(OperationError::LockedTrack(TrackKind::Effects, 0))
        );
        assert_eq!(editor.project(), &locked);
    }
}

// Keys at a clip border, keys outside the effect and an effect of one frame survive clip edits.
// GIVEN clips of 30, 30 and 30 frames, an effect over the first two with keys at -10, 30 and 70
// AND an effect of one frame at the start
// WHEN the first clip is moved to the end, then a clip is added there, then the first plays faster
// THEN the key at 30 stays on the first picture of the second clip
// AND the added clip changes neither effect
// AND the one-frame effect is still one frame
#[test]
fn effect_keys_at_a_border_and_short_effects_survive() {
    let (mut editor, video_id) = project_with_clips(&[30, 30, 30]);
    let first = editor.project().videos[0].clips[0].clone();
    let key = |at| Keyframe {
        at,
        property: Property::EffectStrengthPercent,
        value: 50,
    };
    for (duration, keyframes) in [(60, vec![key(-10), key(30), key(70)]), (1, Vec::new())] {
        let layer = EffectLayer {
            effect_id: EffectId::new(),
            start: 0,
            duration,
            kind: Some(EffectKind::Grain),
            strength_percent: 100,
            filter: None,
            color: ColorAdjustment::default(),
            keyframes,
        };
        editor
            .apply(Operation::AddEffectLayer { video_id, layer })
            .unwrap();
    }
    let before = editor.project().videos[0].effects.clone();

    editor
        .apply(Operation::MoveClip {
            video_id,
            clip_id: first.clip_id,
            to_index: 2,
        })
        .unwrap();
    let effects = &editor.project().videos[0].effects;
    assert_eq!((effects[0].start, effects[0].duration), (0, 90));
    assert_eq!(effects[0].keyframes, [key(-10), key(0), key(100)]);
    assert_eq!((effects[1].start, effects[1].duration), (60, 1));
    editor.undo(video_id);

    editor
        .apply(Operation::InsertClip {
            video_id,
            index: 3,
            clip: Clip::new(first.media_id, 0, 30),
        })
        .unwrap();
    assert_eq!(editor.project().videos[0].effects, before);

    editor
        .apply(Operation::SetClipSpeed {
            video_id,
            clip_id: first.clip_id,
            speed_percent: 200,
        })
        .unwrap();
    let effects = &editor.project().videos[0].effects;
    assert_eq!((effects[1].start, effects[1].duration), (0, 1));
}

// Titles and silent overlays get shorter by what is cut under them, and what is heard does not.
// GIVEN two clips of 9 seconds, a title and an overlay with sound at 0-10 s, and a silent overlay at
//       4-10 s with keys at its start and 4 s later
// WHEN 2-5 s is cut out
// THEN the title is 7 s long and the overlay with sound still 10 s
// AND the silent overlay plays at 2-7 s from the second of its source it had at the end of the cut
// AND its keys are on the same pictures of it, and one undo restores the project
#[test]
fn a_cut_shortens_titles_and_silent_overlays() {
    let (mut editor, video_id) = project_with_clips(&[270, 270]);
    let media_id = editor.project().media[0].media_id;
    let key = |at| Keyframe {
        at,
        property: Property::ScalePercent,
        value: 50,
    };
    let title = Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 300,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: TextAnimation::default(),
    };
    let heard = Overlay {
        volume_percent: 100,
        ..Overlay::new(media_id, 0, 300, false)
    };
    let silent = Overlay {
        volume_percent: 0,
        keyframes: vec![key(0), key(120)],
        ..Overlay::new(media_id, 120, 180, false)
    };
    for operation in [
        Operation::AddTitle { video_id, title },
        Operation::AddOverlay {
            video_id,
            overlay: heard,
        },
        Operation::AddOverlay {
            video_id,
            overlay: silent,
        },
    ] {
        editor.apply(operation).unwrap();
    }
    let before = editor.project().clone();

    editor
        .apply(Operation::CutRanges {
            video_id,
            ranges: vec![(60, 150)],
        })
        .unwrap();

    let video = &editor.project().videos[0];
    assert_eq!((video.titles[0].start, video.titles[0].duration), (0, 210));
    let [heard, silent] = &video.overlays[..] else {
        panic!("two overlays");
    };
    assert_eq!((heard.start, heard.duration), (0, 300));
    assert_eq!((silent.start, silent.duration), (60, 150));
    assert_eq!(silent.source_start, 1_000_000);
    assert_eq!(silent.keyframes, [key(-30), key(90)]);
    editor.undo(video_id);
    assert_eq!(editor.project(), &before);
}

// Splitting at the edges of a range leaves pieces that cover exactly the range.
// GIVEN two clips of 30 frames each
// WHEN the video is split at the edges of the range from frame 20 to frame 45
// THEN the clips are 20, 10, 15 and 15 frames long
// AND one undo returns the project
#[test]
fn splitting_at_the_edges_of_a_range_over_a_cut_covers_exactly_the_range() {
    let (mut editor, video_id) = project_with_clips(&[30, 30]);
    let before = editor.project().clone();

    let operation = before.videos[0].split_at_edges(20, 45).unwrap();
    editor.apply(operation).unwrap();

    assert_eq!(durations(&editor), [20, 10, 15, 15]);
    editor.undo(video_id);
    assert_eq!(editor.project(), &before);
}

// Both edges of a range can cut the same clip.
// GIVEN one clip of 90 frames
// WHEN the video is split at the edges of the range from frame 30 to frame 50
// THEN the clips are 30, 20 and 40 frames long
// AND one undo returns the project
#[test]
fn splitting_at_two_edges_inside_one_clip_gives_three_pieces() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let before = editor.project().clone();

    let operation = before.videos[0].split_at_edges(30, 50).unwrap();
    editor.apply(operation).unwrap();

    assert_eq!(durations(&editor), [30, 20, 40]);
    editor.undo(video_id);
    assert_eq!(editor.project(), &before);
}

fn project_with_clips(durations: &[i64]) -> (Editor, VideoId) {
    let mut project = Project::new("Кофе");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "coffee.mp4".into(),
        file: "sources/coffee.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: SOURCE_TICKS,
        width: 1080,
        height: 1920,
        has_audio: true,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    project.videos[0].clips = durations
        .iter()
        .map(|duration| Clip::new(media_id, 1_000_000, *duration))
        .collect();
    let video_id = project.videos[0].video_id;

    (Editor::new(project), video_id)
}

fn durations(editor: &Editor) -> Vec<i64> {
    let clips = &editor.project().videos[0].clips;
    clips.iter().map(|clip| clip.duration).collect()
}

fn add_caption(editor: &mut Editor, video_id: VideoId, start: i64) {
    let caption = Caption {
        caption_id: CaptionId::new(),
        start,
        duration: 10,
        text: "Мелем прямо перед варкой".into(),
        look: None,
        style: None,
        words: Vec::new(),
        anchor_music_id: None,
    };
    editor
        .apply(Operation::AddCaption { video_id, caption })
        .unwrap();
}

#[test]
fn split_keeps_the_picture_continuous() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;

    editor
        .apply(Operation::SplitClip {
            video_id,
            clip_id,
            at: 30,
        })
        .unwrap();

    let clips = &editor.project().videos[0].clips;
    assert_eq!(durations(&editor), [30, 60]);
    assert_eq!(clips[1].source_start, 2_000_000);
}

#[test]
fn trim_stops_at_the_end_of_the_source() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let trim = |by| Operation::TrimClip {
        video_id,
        clip_id,
        edge: Edge::End,
        by,
    };

    assert_eq!(
        editor.apply(trim(181)),
        Err(OperationError::OutOfRange("trim"))
    );
    editor.apply(trim(180)).unwrap();

    assert_eq!(durations(&editor), [270]);
}

#[test]
fn trim_of_the_start_moves_the_source_position() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;

    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id,
            edge: Edge::Start,
            by: 15,
        })
        .unwrap();

    assert_eq!(durations(&editor), [75]);
    assert_eq!(editor.project().videos[0].clips[0].source_start, 1_500_000);
}

#[test]
fn captions_follow_their_clip_and_go_away_with_it() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    add_caption(&mut editor, video_id, 5);
    add_caption(&mut editor, video_id, 40);
    add_caption(&mut editor, video_id, 100);
    let clip_id = editor.project().videos[0].clips[1].clip_id;

    editor
        .apply(Operation::DeleteClip { video_id, clip_id })
        .unwrap();

    let captions = &editor.project().videos[0].captions;
    let starts: Vec<i64> = captions.iter().map(|caption| caption.start).collect();
    assert_eq!(starts, [5, 40]);
}

/// A 60 frame voiceover from the start with its caption at frame 5, and speech of the third clip at
/// frame 100.
fn narrated_clips() -> (Editor, VideoId, MusicClip) {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    let (other, _) = project_with_two_pieces_of_music();
    let music = MusicClip {
        media_id: editor.project().media[0].media_id,
        is_voice: true,
        ..other.project().videos[0].music[0].clone()
    };
    add_caption(&mut editor, video_id, 5);
    add_caption(&mut editor, video_id, 100);
    let mut project = Project::clone(editor.project());
    project.videos[0].captions[0].anchor_music_id = Some(music.music_id);
    project.videos[0].music.push(music.clone());

    (Editor::new(project), video_id, music)
}

fn caption_starts(editor: &Editor) -> Vec<i64> {
    let captions = &editor.project().videos[0].captions;
    captions.iter().map(|caption| caption.start).collect()
}

// A caption made for a voiceover stays with it, and a caption of clip speech goes with its clip.
// GIVEN a voiceover caption at frame 5 and a speech caption at frame 100 on the third clip
// WHEN the third clip is moved to the start, or a copy of the first one, of 30 frames, is put there,
// or the first one is deleted
// THEN the voiceover caption is at frame 5 each time
// AND the speech caption is at frame 10, 130 or 70
#[test]
fn an_edit_of_the_clips_leaves_voiceover_captions_with_their_sound() {
    let (editor, ..) = narrated_clips();
    let video = &editor.project().videos[0];
    let (first, third) = (video.clips[0].clip_id, video.clips[2].clip_id);
    let (paste, _) = video.paste(&video.copy(&[Item::Clip(first)]), 0);

    for (operation, speech) in [
        (video.move_clips(&[third], 0), 10),
        (paste, 130),
        (video.remove(&[Item::Clip(first)]), 70),
    ] {
        let mut editor = editor.clone();
        editor.apply(operation).unwrap();

        assert_eq!(caption_starts(&editor), [5, speech]);
    }
}

// Where a clip brings its speech under a voiceover, the phrase of the voiceover is shown.
// GIVEN a voiceover caption on frames 5 to 15 and a speech caption 10 frames long at the start of
// the third clip
// WHEN the third clip is moved to the start
// THEN the speech caption is shown at frame 2 and the voiceover caption at frame 7
#[test]
fn a_voiceover_caption_is_shown_over_the_speech_of_a_clip() {
    let (mut editor, video_id, music) = narrated_clips();
    add_caption(&mut editor, video_id, 90);
    let third = editor.project().videos[0].clips[2].clip_id;

    let moved = editor.project().videos[0].move_clips(&[third], 0);
    editor.apply(moved).unwrap();

    let sound_at = |frame| {
        let shown = editor.project().videos[0].caption_at(frame);
        shown.unwrap().anchor_music_id
    };
    assert_eq!(sound_at(2), None);
    assert_eq!(sound_at(7), Some(music.music_id));
}

// What is saved with a generated clip has the captions of its picture only.
// GIVEN a voiceover caption at frame 5 and a speech caption at frame 15, both on the first clip
// WHEN a result made from that clip is remembered
// THEN the speech caption alone is saved with it
#[test]
fn a_remembered_result_saves_no_voiceover_captions() {
    let (mut editor, video_id, _) = narrated_clips();
    add_caption(&mut editor, video_id, 15);
    let first = editor.project().videos[0].clips[0].clone();

    remember_result(&mut editor, video_id, &first, 20);

    let saved = &editor.project().videos[0].generated_variants[0]
        .layers
        .captions;
    let starts: Vec<i64> = saved.iter().map(|caption| caption.start).collect();
    assert_eq!(starts, [15]);
}

// The caption of a deleted voiceover is on the picture, so it comes back with the original.
// GIVEN a caption on frames 5 to 15 of the first clip, whose voiceover was deleted
// WHEN the clip takes a result of 12 frames, or of 3, and then the original again
// THEN the captions are as before, and that one names no sound
#[test]
fn going_back_restores_the_caption_of_a_deleted_voiceover() {
    let (editor, video_id, music) = narrated_clips();
    let music_id = music.music_id;
    let original = editor.project().videos[0].clips[0].clone();
    let mut before = editor.project().videos[0].captions.clone();
    before[0].anchor_music_id = None;

    // Whole in microseconds: a file even a tick shorter than its clip makes the clip look trimmed.
    for frames in [12, 3] {
        let mut editor = editor.clone();
        editor
            .apply(Operation::DeleteMusic { video_id, music_id })
            .unwrap();
        let shorter = remember_result(&mut editor, video_id, &original, frames);

        for new in [shorter, original.clone()] {
            let operations = swap_clip(editor.project(), video_id, original.clip_id, new).unwrap();
            editor.apply(Operation::Batch { operations }).unwrap();
        }

        assert_eq!(editor.project().videos[0].captions, before, "{frames}");
    }
}

// Captions follow their sound when it is moved, and only then.
// GIVEN a voiceover at frame 0 with a caption at frame 5
// WHEN it is moved to frame 20, then loses 10 frames of its head, then is deleted
// THEN the caption is at frame 25 after each step
// AND the first clip, deleted now, takes the caption with it
#[test]
fn a_moved_voiceover_takes_its_captions_along() {
    let (mut editor, video_id, music) = narrated_clips();
    let music_id = music.music_id;
    let update = |start, duration, source_start| Operation::UpdateMusic {
        video_id,
        music: MusicClip {
            start,
            duration,
            source_start,
            ..music.clone()
        },
    };

    for operation in [
        update(20, 60, 0),
        update(30, 50, 333_333),
        Operation::DeleteMusic { video_id, music_id },
    ] {
        editor.apply(operation).unwrap();
        assert_eq!(caption_starts(&editor), [25, 100]);
    }

    let clip_id = editor.project().videos[0].clips[0].clip_id;
    editor
        .apply(Operation::DeleteClip { video_id, clip_id })
        .unwrap();
    assert_eq!(caption_starts(&editor), [70]);
}

// A copied caption belongs to the copy of its sound, or to none.
// GIVEN a voiceover with a caption
// WHEN the caption is pasted at frame 120 with its sound, and without it
// THEN the first copy names the new sound and the second names none
#[test]
fn a_copied_caption_names_the_copy_of_its_sound() {
    let (editor, _, music) = narrated_clips();
    let video = editor.project().videos[0].clone();
    let caption = Item::Caption(video.captions[0].caption_id);

    for (items, count) in [
        (vec![caption, Item::Music(music.music_id)], 2),
        (vec![caption], 1),
    ] {
        let mut editor = editor.clone();
        let (paste, _) = video.paste(&video.copy(&items), 120);
        editor.apply(paste).unwrap();

        let after = &editor.project().videos[0];
        let new_sound = after.music.get(1).map(|music| music.music_id);
        assert_eq!(after.music.len(), count);
        assert_eq!(after.captions[2].anchor_music_id, new_sound);
    }
}

// A shorter version of a clip gives back a voiceover that its cut covered, with the caption.
// GIVEN a voiceover of 20 frames at frame 60 with a caption at frame 65, over the second clip
// WHEN that clip, of frames 30 to 90, is swapped for one of 20 frames
// THEN the caption is still at frame 65
// AND the speech caption of the third clip moves from frame 100 to 60
#[test]
fn a_shorter_swapped_clip_keeps_a_covered_voiceover_caption() {
    let (mut editor, video_id, music) = narrated_clips();
    let music = MusicClip {
        start: 60,
        duration: 20,
        ..music
    };
    editor
        .apply(Operation::UpdateMusic { video_id, music })
        .unwrap();
    let old = editor.project().videos[0].clips[1].clone();
    let new = Clip {
        duration: 20,
        ..old.clone()
    };

    let operations = swap_clip(editor.project(), video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    assert_eq!(caption_starts(&editor), [60, 65]);
}

// A caption that gets a new time takes its new place in the list.
// GIVEN captions at frames 5 and 40
// WHEN the first one is moved to frame 60
// THEN the list starts with frame 40 and then has frame 60
#[test]
fn a_moved_caption_keeps_the_list_in_order() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    add_caption(&mut editor, video_id, 5);
    add_caption(&mut editor, video_id, 40);
    let mut caption = editor.project().videos[0].captions[0].clone();
    caption.start = 60;

    editor
        .apply(Operation::UpdateCaption { video_id, caption })
        .unwrap();

    let captions = &editor.project().videos[0].captions;
    let starts: Vec<i64> = captions.iter().map(|caption| caption.start).collect();
    assert_eq!(starts, [40, 60]);
}

#[test]
fn double_speed_halves_the_clip() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;

    editor
        .apply(Operation::SetClipSpeed {
            video_id,
            clip_id,
            speed_percent: 200,
        })
        .unwrap();

    assert_eq!(durations(&editor), [45]);
}

#[test]
fn a_drag_is_one_undo_step() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let trim = |by| Operation::TrimClip {
        video_id,
        clip_id,
        edge: Edge::End,
        by,
    };

    editor.apply(trim(-1)).unwrap();
    editor.replace_last(trim(-20)).unwrap();
    editor.replace_last(trim(-40)).unwrap();
    assert_eq!(durations(&editor), [50]);

    editor.undo(video_id);
    assert_eq!(durations(&editor), [90]);
    assert!(!editor.can_undo(video_id));

    editor.redo(video_id);
    assert_eq!(durations(&editor), [50]);
}

#[test]
fn a_project_survives_saving_and_loading() {
    let (editor, _) = project_with_clips(&[30, 60]);

    let json = serde_json::to_string(editor.project().as_ref()).unwrap();
    let loaded: Project = serde_json::from_str(&json).unwrap();

    assert_eq!(&loaded, editor.project().as_ref());
}

#[test]
fn a_drag_that_starts_without_a_change_keeps_the_step_before_it() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let volume = |volume_percent| Operation::SetClipVolume {
        video_id,
        clip_id,
        volume_percent,
    };
    let split = Operation::SplitClip {
        video_id,
        clip_id,
        at: 30,
    };
    editor.apply(split).unwrap();

    editor.apply(volume(100)).unwrap();
    editor.replace_last(volume(50)).unwrap();
    editor.replace_last(volume(60)).unwrap();
    editor.undo(video_id);

    assert_eq!(editor.project().videos[0].clips.len(), 2);
    assert_eq!(editor.project().videos[0].clips[0].volume_percent, 100);
}

fn dissolve(duration: i64) -> Option<Transition> {
    Some(Transition {
        kind: TransitionKind::Dissolve,
        duration,
        sound: Some(TransitionSound::Silent),
    })
}

// A transition lies over the cut and never changes the length of the video.
// GIVEN clips of 90, 20 and 60 frames
// WHEN the first two get transitions of 12 and 40 frames
// THEN they lie half on each side of their cuts, the second one no longer than the shorter clip
#[test]
fn transitions_lie_over_the_cuts() {
    let (mut editor, video_id) = project_with_clips(&[90, 20, 60]);
    let clips = editor.project().videos[0].clips.clone();

    for (clip, duration) in clips.iter().zip([12, 40]) {
        editor
            .apply(Operation::SetClipTransition {
                video_id,
                clip_id: clip.clip_id,
                transition: dissolve(duration),
            })
            .unwrap();
    }

    let video = &editor.project().videos[0];
    let spans: Vec<(i64, i64)> = video
        .placed_transitions()
        .map(|placed| (placed.start, placed.duration))
        .collect();
    assert_eq!(spans, [(84, 12), (100, 20)]);
    assert_eq!(video.duration(), 170);
}

#[test]
fn a_split_leaves_the_transition_at_the_old_cut() {
    let (mut editor, video_id) = project_with_clips(&[90, 60]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let transition = dissolve(12);

    editor
        .apply(Operation::SetClipTransition {
            video_id,
            clip_id,
            transition,
        })
        .unwrap();
    editor
        .apply(Operation::SplitClip {
            video_id,
            clip_id,
            at: 30,
        })
        .unwrap();

    let clips = &editor.project().videos[0].clips;
    assert_eq!(clips[0].transition, None);
    assert_eq!(clips[1].transition, transition);
}

// Every video has its own history.
// GIVEN two videos of one project, each with one edit
// WHEN the edit of the first video is undone
// THEN the second video keeps its edit, and can still undo it
#[test]
fn undo_changes_only_its_own_video() {
    let (mut editor, first_id) = project_with_clips(&[90]);
    let mut second = editor.project().videos[0].clone();
    second.video_id = VideoId::new();
    let second_id = second.video_id;
    editor
        .apply(Operation::AddVideo {
            after: None,
            video: Box::new(second),
        })
        .unwrap();
    let clip_id = editor.project().videos[0].clips[0].clip_id;

    for video_id in [first_id, second_id] {
        editor
            .apply(Operation::DeleteClip { video_id, clip_id })
            .unwrap();
    }
    editor.undo(first_id);

    let clips = |editor: &Editor, video_id| editor.project().video(video_id).unwrap().clips.len();
    assert_eq!(clips(&editor, first_id), 1);
    assert_eq!(clips(&editor, second_id), 0);
    assert!(!editor.can_undo(first_id));
    assert!(editor.can_undo(second_id));
}

// One message of the agent is one step of the history.
// GIVEN a video of two clips
// WHEN the agent makes two edits for one message, the person makes one, and the agent one more
// THEN there are three steps, and undoing the first one takes back both edits of the agent
#[test]
fn the_edits_of_one_agent_message_are_undone_together() {
    let (mut editor, video_id) = project_with_clips(&[90, 60]);
    let clip_ids: Vec<_> = editor.project().videos[0]
        .clips
        .iter()
        .map(|clip| clip.clip_id)
        .collect();
    let agent = Author::Agent(MessageId::new());
    let trim = |clip_id, by| Operation::TrimClip {
        video_id,
        clip_id,
        edge: Edge::End,
        by,
    };

    editor.apply_as(agent, trim(clip_ids[0], -30)).unwrap();
    editor.apply_as(agent, trim(clip_ids[1], -30)).unwrap();
    editor.apply(trim(clip_ids[0], -10)).unwrap();
    editor.apply_as(agent, trim(clip_ids[1], -10)).unwrap();
    assert_eq!(durations(&editor), [50, 20]);
    assert_eq!(editor.entries(video_id).len(), 3);

    editor.go_to(video_id, 1);
    assert_eq!(durations(&editor), [60, 30]);
    editor.undo(video_id);
    assert_eq!(durations(&editor), [90, 60]);
}

fn rename(video_id: VideoId, name: &str) -> Operation {
    Operation::RenameVideo {
        video_id,
        name: name.into(),
    }
}

// The big-edit rule counts from the version before the reply.
// GIVEN the person grows a video from zero to 40 and then 100 frames
// WHEN a reply returns to its own cut, to start, or to the earlier 40-frame step
// THEN its baseline follows only the earlier versions still in effect
// AND undoing the return uses the 100-frame baseline again
#[test]
fn the_length_before_a_reply_follows_the_history_in_effect() {
    let (mut editor, video_id) = project_with_clips(&[]);
    let clip = Clip::new(editor.project().media[0].media_id, 0, 40);
    let clip_id = clip.clip_id;
    let message_id = MessageId::new();
    let author = Author::Agent(message_id);
    let trim = |by| Operation::TrimClip {
        video_id,
        clip_id,
        edge: Edge::End,
        by,
    };
    editor
        .apply(Operation::InsertClip {
            video_id,
            index: 0,
            clip,
        })
        .unwrap();
    let earlier = editor.entries(video_id)[0].step_id;
    editor.apply(trim(60)).unwrap();

    for (target, length) in [(0, 0), (earlier, 40)] {
        for by in [Author::Person, author] {
            let mut editor = editor.clone();
            editor.return_to(author, video_id, target).unwrap();
            assert_eq!(editor.length_before_reply(video_id, message_id), length);
            editor.undo_as(by, video_id).unwrap();
            assert_eq!(editor.length_before_reply(video_id, message_id), 100);
        }
    }

    editor.apply_as(author, trim(-19)).unwrap();
    let cut = editor.entries(video_id)[2].step_id;
    editor.undo_as(author, video_id).unwrap();
    editor.return_to(author, video_id, cut).unwrap();
    assert_eq!(durations(&editor), [81]);
    assert_eq!(editor.length_before_reply(video_id, message_id), 100);

    editor.apply(trim(-10)).unwrap();
    editor.apply_as(author, rename(video_id, "After")).unwrap();
    assert_eq!(editor.length_before_reply(video_id, message_id), 100);
}

// A full history does not lower the baseline of the big-edit rule.
// GIVEN 100 steps, where the oldest one cuts the video from 100 frames to 40
// WHEN a reply returns to start, which pushes that step out
// THEN its baseline is the 100 frames it returned to, also after its next edit
#[test]
fn a_return_in_a_full_history_keeps_the_length_it_returned_to() {
    let (mut editor, video_id) = project_with_clips(&[100]);
    let clip_id = editor.project().video(video_id).unwrap().clips[0].clip_id;
    let message_id = MessageId::new();
    let author = Author::Agent(message_id);
    let trim = |by| Operation::TrimClip {
        video_id,
        clip_id,
        edge: Edge::End,
        by,
    };
    editor.apply(trim(-60)).unwrap();
    for number in 1..100 {
        editor
            .apply(rename(video_id, &format!("Take {number}")))
            .unwrap();
    }

    editor.return_to(author, video_id, 0).unwrap();
    assert_eq!(editor.entries(video_id).len(), 100);
    assert_eq!(editor.length_before_reply(video_id, message_id), 100);

    editor.apply_as(author, trim(-10)).unwrap();
    assert_eq!(editor.length_before_reply(video_id, message_id), 100);
}

// Undos of several replies in a row are kept one by one.
// GIVEN replies name the video X and then Y, and the person takes back the name Z
// WHEN a third reply undoes Y, and a fourth undoes X and names the video W
// THEN Ctrl+Z goes back through X and Y, and not through Z before them
#[test]
fn undos_of_two_replies_come_back_one_by_one() {
    let (mut editor, video_id) = project_with_clips(&[30]);
    let [first, second, third, fourth] = std::array::from_fn(|_| Author::Agent(MessageId::new()));
    let name = |editor: &Editor| editor.project().video(video_id).unwrap().name.clone();
    editor.apply_as(first, rename(video_id, "X")).unwrap();
    editor.apply_as(second, rename(video_id, "Y")).unwrap();
    editor.apply(rename(video_id, "Z")).unwrap();
    editor.undo(video_id);

    editor.undo_as(third, video_id).unwrap();
    editor.undo_as(fourth, video_id).unwrap();
    editor.apply_as(fourth, rename(video_id, "W")).unwrap();

    let mut names = Vec::new();
    for _ in 0..3 {
        editor.undo(video_id);
        names.push(name(&editor));
    }
    assert_eq!(names, ["X", "Y", "Z"]);
}

// GIVEN the person names the video X, and a reply names it Y
// WHEN another reply undoes Y, the person undoes X, redoes it and undoes it again, and a third
// reply names the video W
// THEN Ctrl+Z goes back through the first name, X and Y
#[test]
fn undos_of_a_reply_and_of_the_person_come_back_one_by_one() {
    let (mut editor, video_id) = project_with_clips(&[30]);
    let [first, second, third] = std::array::from_fn(|_| Author::Agent(MessageId::new()));
    let name = |editor: &Editor| editor.project().video(video_id).unwrap().name.clone();
    let original = name(&editor);
    editor.apply(rename(video_id, "X")).unwrap();
    editor.apply_as(first, rename(video_id, "Y")).unwrap();

    editor.undo_as(second, video_id).unwrap();
    editor.undo(video_id);
    editor.redo(video_id);
    editor.undo(video_id);
    editor.apply_as(third, rename(video_id, "W")).unwrap();

    let mut names = Vec::new();
    for _ in 0..3 {
        editor.undo(video_id);
        names.push(name(&editor));
    }
    assert_eq!(names, [original.as_str(), "X", "Y"]);
}

// A reply that undoes and edits in a loop cannot push out the history.
// GIVEN another reply's edit
// WHEN a reply takes everything back and edits again, over and over
// THEN it is refused before it holds more than ten steps, also when the person undoes in between
// AND it can still undo
#[test]
fn a_reply_that_undoes_and_edits_in_a_loop_is_refused() {
    let (mut editor, video_id) = project_with_clips(&[30]);
    let author = Author::Agent(MessageId::new());
    editor
        .apply_as(Author::Agent(MessageId::new()), rename(video_id, "Before"))
        .unwrap();
    let steps_of = |editor: &Editor| {
        let steps = editor.entries(video_id).iter();
        steps.filter(|entry| entry.author == author).count()
    };
    let mut refused = None;

    for number in 0..50 {
        if steps_of(&editor) == 9 {
            let mut editor = editor.clone();
            editor.undo_as(author, video_id).unwrap();
            editor.undo(video_id);
            let edit = rename(video_id, "After the person");
            let result = editor.apply_as(author, edit);
            assert_eq!(result, Err(OperationError::TooManyReturns));
        }
        while editor.can_undo(video_id) {
            editor.undo_as(author, video_id).unwrap();
        }
        let edit = rename(video_id, &format!("Take {number}"));
        if let Err(error) = editor.apply_as(author, edit) {
            refused = Some(error);
            break;
        }
    }

    assert_eq!(refused, Some(OperationError::TooManyReturns));
    assert_eq!(steps_of(&editor), 10);
    editor.redo(video_id);
    editor.undo_as(author, video_id).unwrap();
}

// A video the reply made has no earlier length.
// GIVEN a reply edits an existing video
// WHEN the reply adds a second video
// THEN the second video's baseline is its empty timeline
#[test]
fn a_video_added_in_the_reply_starts_at_zero_frames() {
    let (mut editor, video_id) = project_with_clips(&[100]);
    let message_id = MessageId::new();
    let author = Author::Agent(message_id);
    let video = Video::vertical("Second");
    let added = video.video_id;

    editor.apply_as(author, rename(video_id, "First")).unwrap();
    editor
        .apply_as(
            author,
            Operation::AddVideo {
                video: Box::new(video),
                after: None,
            },
        )
        .unwrap();

    assert_eq!(editor.length_before_reply(added, message_id), 0);
    assert_eq!(editor.length_before_reply(video_id, message_id), 100);
}

// A return and a later edit keep the newer versions.
// GIVEN three versions named A, B and C, with C undone
// WHEN the person returns to A
// THEN one undo gives B and redo gives A
// AND editing A to D keeps the steps for A, B and C
#[test]
fn a_return_keeps_newer_steps_and_undo_restores_the_previous_video() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    for name in ["A", "B", "C"] {
        editor.apply(rename(video_id, name)).unwrap();
    }
    let original_steps = editor.entries(video_id).to_vec();
    editor.undo(video_id);

    editor
        .return_to(Author::Person, video_id, original_steps[0].step_id)
        .unwrap();
    assert_eq!(editor.project().videos[0].name, "A");
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].name, "B");
    editor.redo(video_id);
    assert_eq!(editor.project().videos[0].name, "A");
    editor.apply(rename(video_id, "D")).unwrap();
    assert_eq!(editor.entries(video_id).len(), 6);
    for (kept, original) in editor.entries(video_id).iter().zip(original_steps) {
        assert_eq!(kept.step_id, original.step_id);
    }
}

// An agent edit keeps the person's undone steps.
// GIVEN the person named a video A and undid B, a name set by the person or the agent
// WHEN the agent names the video C in the same reply
// THEN B is still available and undoing C gives A
#[test]
fn an_agent_edit_keeps_the_steps_the_person_undid() {
    let agent = Author::Agent(MessageId::new());
    for author in [Author::Person, agent] {
        let (mut editor, video_id) = project_with_clips(&[90]);
        editor.apply(rename(video_id, "A")).unwrap();
        editor.apply_as(author, rename(video_id, "B")).unwrap();
        let step_id = editor.entries(video_id)[1].step_id;
        editor.undo(video_id);

        editor.apply_as(agent, rename(video_id, "C")).unwrap();
        assert_eq!(editor.video_at_step(video_id, step_id).unwrap().name, "B");
        editor.undo(video_id);
        assert_eq!(editor.project().videos[0].name, "A");
    }
}

// A paid file is not an edit that drops newer versions.
// GIVEN the person undid two versions of a video
// WHEN a generated clip arrives on the timeline
// THEN both newer versions remain and undoing the arrival restores the open video
#[test]
fn a_persons_arrival_keeps_the_steps_the_person_undid() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let before = editor.project().videos[0].clone();
    for name in ["A", "B"] {
        editor.apply(rename(video_id, name)).unwrap();
    }
    editor.undo(video_id);
    editor.undo(video_id);

    let clip = Clip::new(before.clips[0].media_id, 0, 30);
    editor
        .apply_arrival(
            Author::Person,
            Operation::InsertClip {
                video_id,
                index: 1,
                clip,
            },
        )
        .unwrap();

    assert_eq!(durations(&editor), [90, 30]);
    assert_eq!(editor.video_at_step(video_id, 1).unwrap().name, "A");
    assert_eq!(editor.video_at_step(video_id, 2).unwrap().name, "B");
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0], before);
}

// A paid file does not bring back an edit its reply had taken back.
// GIVEN a reply named a video A and undid it
// WHEN the clip it paid for arrives
// THEN one undo gives the video before the arrival
#[test]
fn an_agents_arrival_drops_the_edit_the_reply_undid() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let before = editor.project().videos[0].clone();
    let agent = Author::Agent(MessageId::new());
    editor.apply_as(agent, rename(video_id, "A")).unwrap();
    editor.undo_as(agent, video_id).unwrap();

    let clip = Clip::new(before.clips[0].media_id, 0, 30);
    let arrival = Operation::InsertClip {
        video_id,
        index: 1,
        clip,
    };
    editor.apply_arrival(agent, arrival).unwrap();
    assert_eq!(durations(&editor), [90, 30]);

    editor.undo(video_id);
    assert_eq!(editor.project().videos[0], before);
}

// An agent can undo an earlier reply and edit in one step.
// GIVEN the first reply named a video B
// WHEN the second reply undoes B and names the video C
// THEN B and C are separate steps by their respective replies
// AND one undo gives B and start still gives the original video
#[test]
fn an_agent_undo_and_edit_form_one_step_for_the_reply() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let original = editor.project().videos[0].clone();
    let first = Author::Agent(MessageId::new());
    let second = Author::Agent(MessageId::new());
    editor.apply_as(first, rename(video_id, "B")).unwrap();
    editor.undo_as(second, video_id).unwrap();
    editor.apply_as(second, rename(video_id, "C")).unwrap();

    let entries = editor.entries(video_id);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].author, first);
    assert_eq!(entries[1].author, second);
    assert_eq!(editor.project().videos[0].name, "C");
    assert_eq!(editor.video_at_step(video_id, 0), Some(&original));
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].name, "B");
}

// Opening the edit of a render keeps undone steps.
// GIVEN a render of A and a video named B after the person undoes C
// WHEN the person opens the edit of the render
// THEN the video is A, C is still available, and one undo gives B
#[test]
fn undoing_a_render_restore_gives_the_video_that_was_open() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    editor.apply(rename(video_id, "A")).unwrap();
    let rendered = editor.project().videos[0].clone();
    editor.apply(rename(video_id, "B")).unwrap();
    editor.apply(rename(video_id, "C")).unwrap();
    let step_id = editor.entries(video_id)[2].step_id;
    editor.undo(video_id);

    editor.restore_video(rendered).unwrap();
    assert_eq!(editor.project().videos[0].name, "A");
    assert_eq!(editor.video_at_step(video_id, step_id).unwrap().name, "C");
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].name, "B");
}

// Opening a render checks a lock at the end of the history too.
// GIVEN a vertical render, then a square format and a main track lock that were undone together
// WHEN the person opens the vertical render
// THEN the lock refuses the return and the square step is still available to redo
#[test]
fn a_render_restore_respects_a_lock_in_the_redo_state() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let rendered = editor.project().videos[0].clone();
    editor
        .apply(Operation::Batch {
            operations: vec![
                Operation::SetVideoFormat {
                    video_id,
                    width: 1080,
                    height: 1080,
                    platform: None,
                },
                Operation::SetTrack {
                    video_id,
                    kind: TrackKind::Main,
                    index: 0,
                    track: Track {
                        is_locked: true,
                        ..Track::default()
                    },
                },
            ],
        })
        .unwrap();
    editor.undo(video_id);

    assert_eq!(
        editor.restore_video(rendered),
        Err(OperationError::LockedTrack(TrackKind::Main, 0))
    );
    editor.redo(video_id);
    assert_eq!(editor.project().videos[0].height, 1080);
}

// An agent undo after the person's undo keeps both undo boundaries.
// GIVEN a first reply named the video X and the person named it P, then undid P
// WHEN a second reply undoes X and names the video Y
// THEN one undo gives X, P is still reachable and the two undo steps have different authors
#[test]
fn an_agent_undo_after_a_persons_undo_does_not_restore_the_persons_edit() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let first = Author::Agent(MessageId::new());
    let second = Author::Agent(MessageId::new());
    editor.apply_as(first, rename(video_id, "X")).unwrap();
    editor.apply(rename(video_id, "P")).unwrap();
    let person_step_id = editor.entries(video_id)[1].step_id;

    editor.undo(video_id);
    editor.undo_as(second, video_id).unwrap();
    editor.apply_as(second, rename(video_id, "Y")).unwrap();

    let authors: Vec<_> = editor
        .entries(video_id)
        .iter()
        .map(|step| step.author)
        .collect();
    assert_eq!(authors, [first, Author::Person, Author::Person, second]);
    assert_eq!(
        editor.video_at_step(video_id, person_step_id).unwrap().name,
        "P"
    );
    editor.undo_as(second, video_id).unwrap();
    assert_eq!(editor.project().videos[0].name, "X");
}

// Two replies that undo edits keep separate steps in history.
// GIVEN two replies named the video X then Y
// WHEN a third reply undoes Y and a fourth undoes X and names the video Z
// THEN the return to X belongs to the third reply and undoing the fourth gives X
#[test]
fn two_agents_undoing_in_a_row_keep_their_own_steps() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let [first, second, third, fourth] = std::array::from_fn(|_| Author::Agent(MessageId::new()));
    editor.apply_as(first, rename(video_id, "X")).unwrap();
    editor.apply_as(second, rename(video_id, "Y")).unwrap();

    editor.undo_as(third, video_id).unwrap();
    editor.undo_as(fourth, video_id).unwrap();
    editor.apply_as(fourth, rename(video_id, "Z")).unwrap();

    let entries = editor.entries(video_id);
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[2].author, third);
    assert_eq!(entries[3].author, fourth);
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].name, "X");
}

// A return follows the selected step when two versions have equal states.
// GIVEN the person named a video A then B, the agent named it A again, and the person named it C
// WHEN the person returns to the first A, then to the agent's A after another edit
// THEN the first return leaves only the first A in effect and the second brings B and the agent's A back
#[test]
fn a_return_follows_the_selected_step_even_when_states_match() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    editor.apply(rename(video_id, "A")).unwrap();
    editor.apply(rename(video_id, "B")).unwrap();
    let message_id = MessageId::new();
    let agent = Author::Agent(message_id);
    editor.apply_as(agent, rename(video_id, "A")).unwrap();
    editor.apply(rename(video_id, "C")).unwrap();

    editor.return_to(Author::Person, video_id, 1).unwrap();
    assert!(editor.is_in_effect(video_id, 0));
    assert!(!editor.is_in_effect(video_id, 2));
    assert_eq!(editor.reply_steps(video_id, message_id).unwrap().applied, 0);
    editor.apply(rename(video_id, "D")).unwrap();
    editor.return_to(Author::Person, video_id, 3).unwrap();
    let in_effect: Vec<_> = (0..7)
        .map(|index| editor.is_in_effect(video_id, index))
        .collect();
    assert_eq!(in_effect, [true, true, true, false, false, false, true]);
    assert_eq!(editor.reply_steps(video_id, message_id).unwrap().applied, 1);
}

// Chat Undo takes a reply out of effect even if the video already looks the same.
// GIVEN the person named the video A, a reply named it B, and the person named it A again
// WHEN the person returns to the step before the reply
// THEN the reply is undone and all three earlier steps are kept
// AND one Ctrl+Z puts the reply back in effect, with the video still named A
#[test]
fn undoing_a_reply_still_records_a_return_when_the_video_matches() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let message_id = MessageId::new();
    editor.apply(rename(video_id, "A")).unwrap();
    editor
        .apply_as(Author::Agent(message_id), rename(video_id, "B"))
        .unwrap();
    editor.apply(rename(video_id, "A")).unwrap();
    let before: Vec<_> = editor
        .entries(video_id)
        .iter()
        .map(|step| step.step_id)
        .collect();

    let steps = editor.reply_steps(video_id, message_id).unwrap();
    editor
        .return_to(Author::Person, video_id, steps.before)
        .unwrap();

    assert_eq!(editor.reply_steps(video_id, message_id).unwrap().applied, 0);
    assert_eq!(editor.entries(video_id).len(), 4);
    assert!(
        editor.entries(video_id)[..3]
            .iter()
            .map(|step| step.step_id)
            .eq(before)
    );
    editor.undo(video_id);
    assert_eq!(editor.applied(video_id), 3);
    assert_eq!(editor.reply_steps(video_id, message_id).unwrap().applied, 1);
    assert_eq!(editor.project().videos[0].name, "A");
}

// A return has no earlier steps in effect once its target drops out of history.
// GIVEN 100 saved names for a video
// WHEN the person returns to the first name and the 100-step limit drops that step
// THEN only the return is in effect
#[test]
fn a_return_to_a_dropped_step_has_no_earlier_steps_in_effect() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    for name in 1..=100 {
        editor.apply(rename(video_id, &name.to_string())).unwrap();
    }
    editor.return_to(Author::Person, video_id, 1).unwrap();
    assert!(editor.video_at_step(video_id, 1).is_none());
    assert_eq!(editor.project().videos[0].name, "1");
    assert!((0..99).all(|index| !editor.is_in_effect(video_id, index)));
    assert!(editor.is_in_effect(video_id, 99));
}

// A return within an agent reply keeps the reply's number and its undo boundary.
// GIVEN names A and B before a reply
// WHEN one reply names the video C, returns to A, then names it D
// THEN the reply is one step, A is in effect, B is out of effect, and one undo gives B
#[test]
fn an_agent_return_and_later_edit_keep_the_reply_step() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    editor.apply(rename(video_id, "A")).unwrap();
    editor.apply(rename(video_id, "B")).unwrap();
    let agent = Author::Agent(MessageId::new());
    editor.apply_as(agent, rename(video_id, "C")).unwrap();
    let reply_id = editor.entries(video_id)[2].step_id;

    editor.return_to(agent, video_id, 1).unwrap();
    editor.apply_as(agent, rename(video_id, "D")).unwrap();
    let entries = editor.entries(video_id);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[2].step_id, reply_id);
    assert_eq!(editor.project().videos[0].name, "D");
    assert!(editor.is_in_effect(video_id, 0));
    assert!(!editor.is_in_effect(video_id, 1));
    assert!(editor.is_in_effect(video_id, 2));
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].name, "B");
}

// A locked track refuses a return from the agent.
// GIVEN a relocked caption track with Marker style or a relocked main track with a 1080 × 1080 format
// WHEN the agent tries to return to the earlier version, then the person does
// THEN the agent is refused and the person gets the earlier version
#[test]
fn an_agent_cannot_return_to_a_different_style_or_format_on_a_locked_track() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let cases = [
        (
            TrackKind::Captions,
            Operation::SetCaptionStyle {
                video_id,
                style: CaptionStyle::Marker,
                look: Default::default(),
            },
        ),
        (
            TrackKind::Main,
            Operation::SetVideoFormat {
                video_id,
                width: 1080,
                height: 1080,
                platform: None,
            },
        ),
    ];
    for (kind, edit) in cases {
        let lock = |is_locked| Operation::SetTrack {
            video_id,
            kind,
            index: 0,
            track: Track {
                is_locked,
                ..Track::default()
            },
        };
        let index = editor.entries(video_id).len();
        editor.apply(lock(true)).unwrap();
        let earlier = editor.project().videos[0].clone();
        editor.apply(lock(false)).unwrap();
        editor.apply(edit).unwrap();
        editor.apply(lock(true)).unwrap();
        let edited = editor.project().videos[0].clone();

        let step_id = editor.entries(video_id)[index].step_id;
        let result = editor.return_to(Author::Agent(MessageId::new()), video_id, step_id);
        assert!(matches!(result, Err(OperationError::LockedTrack(track, 0)) if track == kind));
        assert_eq!(editor.project().videos[0], edited);
        editor.return_to(Author::Person, video_id, step_id).unwrap();
        assert_eq!(editor.project().videos[0], earlier);
    }
}

fn sample_title(track: u32) -> Title {
    Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 30,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track,
        animation: TextAnimation::default(),
    }
}

// A lock covers every field of its track.
// GIVEN a video with one track locked and a saved version that differs in one field
// WHEN the agent restores that version
// THEN the lock refuses the edit if that field belongs to its track
#[test]
fn a_restore_checks_each_field_of_a_locked_track() {
    type Change = fn(&mut Video);
    let cases: &[(&str, TrackKind, u32, Change)] = &[
        ("track", TrackKind::Main, 0, |v| {
            v.tracks.main.is_muted = true
        }),
        ("frame_rate", TrackKind::Main, 0, |v| {
            v.frame_rate = FrameRate::SIXTY
        }),
        ("clips", TrackKind::Main, 0, |v| v.clips[0].duration -= 1),
        ("width", TrackKind::Main, 0, |v| v.width = 720),
        ("height", TrackKind::Main, 0, |v| v.height = 1280),
        ("platform", TrackKind::Main, 0, |v| {
            v.platform = Some(Platform::Stories)
        }),
        ("style", TrackKind::Main, 0, |v| {
            v.style = Some(VideoStyle::Calm)
        }),
        ("style_overrides", TrackKind::Main, 0, |v| {
            v.style_overrides.insert(
                v.clips[0].clip_id,
                StyleOverride {
                    color: true,
                    ..StyleOverride::default()
                },
            );
        }),
        ("caption_style", TrackKind::Captions, 0, |v| {
            v.caption_style = CaptionStyle::Marker
        }),
        ("caption_look", TrackKind::Captions, 0, |v| {
            v.caption_look.weight = Some(700)
        }),
        ("words_per_line", TrackKind::Captions, 0, |v| {
            v.words_per_line = Some(4)
        }),
        ("caption_center_y", TrackKind::Captions, 0, |v| {
            v.caption_center_y = Some(500)
        }),
        ("caption_key_look", TrackKind::Captions, 0, |v| {
            v.caption_key_look.weight = Some(700)
        }),
        ("progress_bar", TrackKind::Text, 0, |v| {
            v.progress_bar = Some(v.default_progress_bar())
        }),
        ("captions", TrackKind::Captions, 0, |v| v.captions.clear()),
        ("overlays", TrackKind::Overlays, 0, |v| v.overlays.clear()),
        ("effects", TrackKind::Effects, 0, |v| v.effects.clear()),
        ("titles", TrackKind::Text, 1, |v| v.titles.clear()),
        ("music", TrackKind::Music, 1, |v| v.music.clear()),
    ];
    let (mut editor, video_id) = project_with_clips(&[90]);
    add_caption(&mut editor, video_id, 0);
    let mut project = Project::clone(editor.project());
    let media_id = project.media[0].media_id;
    let video = &mut project.videos[0];
    video.overlays.push(Overlay::new(media_id, 0, 30, false));
    video.titles.push(sample_title(1));
    video.effects.push(EffectLayer {
        effect_id: EffectId::new(),
        start: 0,
        duration: 30,
        kind: Some(EffectKind::Grain),
        strength_percent: 100,
        filter: None,
        color: ColorAdjustment::default(),
        keyframes: Vec::new(),
    });
    video.music.push(MusicClip {
        music_id: MusicId::new(),
        media_id,
        start: 0,
        duration: 30,
        source_start: 0,
        volume_percent: 100,
        fade_in: 0,
        fade_out: 0,
        track: 1,
        is_ducked: false,
        is_voice: false,
        is_denoised: false,
        anchor_clip_id: None,
        keyframes: Vec::new(),
    });

    let restore = |kind, index, change: Change| {
        let mut editor = Editor::new(project.clone());
        editor
            .apply(Operation::SetTrack {
                video_id,
                kind,
                index,
                track: Track {
                    is_locked: true,
                    ..Track::default()
                },
            })
            .unwrap();
        let mut target = editor.project().videos[0].clone();
        change(&mut target);

        editor.apply_as(
            Author::Agent(MessageId::new()),
            Operation::RestoreVideo {
                video: Box::new(target),
            },
        )
    };
    for &(field, kind, index, change) in cases {
        assert_eq!(
            restore(kind, index, change),
            Err(OperationError::LockedTrack(kind, index)),
            "{field}"
        );
        let unrelated = if kind == TrackKind::Effects {
            TrackKind::Main
        } else {
            TrackKind::Effects
        };
        if field != "frame_rate" {
            assert_eq!(restore(unrelated, 0, change), Ok(()), "{field}");
        }
        if field == "progress_bar" {
            assert_eq!(restore(TrackKind::Text, 1, change), Ok(()), "{field}");
        }
    }
}

// An agent cannot undo a return that put a locked track back in the video.
// GIVEN the person set a square format and locked the main track in one step, then undid it
// WHEN the agent returns to the locked square format and tries to undo that return
// THEN undo refuses to change the locked main track
#[test]
fn an_agent_cannot_undo_a_return_that_restored_a_locked_track() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    editor
        .apply(Operation::Batch {
            operations: vec![
                Operation::SetVideoFormat {
                    video_id,
                    width: 1080,
                    height: 1080,
                    platform: None,
                },
                Operation::SetTrack {
                    video_id,
                    kind: TrackKind::Main,
                    index: 0,
                    track: Track {
                        is_locked: true,
                        ..Track::default()
                    },
                },
            ],
        })
        .unwrap();
    editor.undo(video_id);
    let agent = Author::Agent(MessageId::new());
    editor.return_to(agent, video_id, 1).unwrap();
    let result = editor.undo_as(agent, video_id);
    assert_eq!(
        (result, editor.project().videos[0].height),
        (Err(OperationError::LockedTrack(TrackKind::Main, 0)), 1080)
    );
}

// Files added in one go are one step.
// GIVEN a video of one 90-frame clip, then a second and a third clip added as two steps
// WHEN the third step is joined to the second
// THEN one undo leaves only the first clip
// AND one redo brings both added clips back
#[test]
fn joined_steps_are_undone_and_redone_together() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let media_id = editor.project().media[0].media_id;
    let insert = |index, duration| Operation::InsertClip {
        video_id,
        index,
        clip: Clip::new(media_id, 0, duration),
    };

    editor.apply(insert(1, 60)).unwrap();
    editor.apply(insert(2, 30)).unwrap();
    let first = editor.entries(video_id)[0].step_id;
    let second = editor.entries(video_id)[1].step_id;
    editor.join_last_step(video_id);
    assert_eq!(editor.entries(video_id)[0].step_id, first);
    editor.undo(video_id);
    assert_eq!(durations(&editor), [90]);
    assert!(!editor.can_undo(video_id));

    editor.redo(video_id);
    assert_eq!(durations(&editor), [90, 60, 30]);
    editor.apply(rename(video_id, "Joined clips")).unwrap();
    assert!(editor.entries(video_id)[1].step_id > second);
}

// An overlay stays on the picture it was put on.
// GIVEN clips of 90 and 60 frames, and an overlay of 30 frames at frame 100, on the second clip
// WHEN the second clip is moved to the front
// THEN the overlay starts at frame 10
// AND when that clip loses its first 20 frames, the overlay starts at 0 with 20 frames left
// AND its source moves on by the 10 frames it lost
#[test]
fn an_overlay_follows_its_clip() {
    let (mut editor, video_id) = project_with_clips(&[90, 60]);
    let media_id = editor.project().media[0].media_id;
    let clip_id = editor.project().videos[0].clips[1].clip_id;
    let overlay = Overlay {
        overlay_id: OverlayId::new(),
        media_id,
        start: 100,
        duration: 30,
        source_start: 0,
        center_x: 500,
        center_y: 500,
        scale_percent: 60,
        volume_percent: 100,
        green_screen: Some(GreenScreen::new(50)),
        placement: None,
        keyframes: Vec::new(),
        fade_in: 0,
        fade_out: 0,
        is_denoised: false,
        is_cut_out: false,
        sticker: None,
    };
    editor
        .apply(Operation::AddOverlay { video_id, overlay })
        .unwrap();

    editor
        .apply(Operation::MoveClip {
            video_id,
            clip_id,
            to_index: 0,
        })
        .unwrap();
    assert_eq!(editor.project().videos[0].overlays[0].start, 10);

    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id,
            edge: Edge::Start,
            by: 20,
        })
        .unwrap();
    let overlay = &editor.project().videos[0].overlays[0];
    assert_eq!((overlay.start, overlay.duration), (0, 20));
    assert_eq!(overlay.source_start, 333_333);
}

// An overlay keeps its center and size in its own fields.
// GIVEN an overlay at the middle, 60 percent
// WHEN its placement is set with a center, a rotation and no size
// THEN the overlay moves, keeps its size, and its placement holds only the rotation
// AND a size over the limit is refused and changes nothing
// AND a clip keeps every value in its placement, and the default takes the placement away
#[test]
fn a_placement_is_set_on_a_clip_and_an_overlay() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let media_id = editor.project().media[0].media_id;
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let overlay_id = OverlayId::new();
    let overlay = Overlay {
        overlay_id,
        media_id,
        start: 0,
        duration: 30,
        source_start: 0,
        center_x: 500,
        center_y: 500,
        scale_percent: 60,
        volume_percent: 100,
        green_screen: None,
        is_cut_out: false,
        placement: None,
        keyframes: Vec::new(),
        fade_in: 0,
        fade_out: 0,
        is_denoised: false,
        sticker: None,
    };
    editor
        .apply(Operation::AddOverlay { video_id, overlay })
        .unwrap();
    let set = |target, placement| Operation::SetPlacement {
        video_id,
        target,
        placement,
    };
    let moved = Placement {
        center_x: Some(200),
        rotation_degrees: 90,
        ..Placement::default()
    };

    editor
        .apply(set(Target::OverlayId(overlay_id), moved))
        .unwrap();
    let overlay = editor.project().videos[0].overlays[0].clone();
    assert_eq!(
        (overlay.center_x, overlay.center_y, overlay.scale_percent),
        (200, 500, 60)
    );
    let rest = Placement {
        center_x: None,
        ..moved
    };
    assert_eq!(overlay.placement, Some(rest));

    let too_big = Placement {
        scale_percent: Some(401),
        ..Placement::default()
    };
    for target in [Target::OverlayId(overlay_id), Target::ClipId(clip_id)] {
        assert_eq!(
            editor.apply(set(target, too_big)),
            Err(OperationError::OutOfRange("size"))
        );
    }
    assert_eq!(editor.project().videos[0].overlays[0], overlay);

    editor.apply(set(Target::ClipId(clip_id), moved)).unwrap();
    assert_eq!(editor.project().videos[0].clips[0].placement, Some(moved));
    editor
        .apply(set(Target::ClipId(clip_id), Placement::default()))
        .unwrap();
    assert_eq!(editor.project().videos[0].clips[0].placement, None);
}

// Only a photo can lie behind a clip, and the screen removal is capped.
#[test]
fn a_background_and_a_green_screen_are_checked() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let media_id = editor.project().media[0].media_id;
    let clip_id = editor.project().videos[0].clips[0].clip_id;

    assert_eq!(
        editor.apply(Operation::SetClipBackground {
            video_id,
            clip_id,
            background: Some(ClipBackground::Image { media_id }),
        }),
        Err(OperationError::WrongMediaKind)
    );
    let green_screen = Some(GreenScreen {
        shrink: Some(101),
        ..GreenScreen::new(50)
    });
    assert_eq!(
        editor.apply(Operation::SetGreenScreen {
            video_id,
            target: Target::ClipId(clip_id),
            green_screen,
        }),
        Err(OperationError::OutOfRange("green screen edge"))
    );
}

// GIVEN a video of one clip
// WHEN its person is cut out, undone, and asked again on a locked track
// THEN the clip says it is cut out, undo takes that back, and the locked track refuses
#[test]
fn a_cut_out_is_one_step_and_a_locked_track_refuses_it() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let cut_out = Operation::SetCutOut {
        video_id,
        target: Target::ClipId(clip_id),
        is_cut_out: true,
    };
    let is_cut_out = |editor: &Editor| editor.project().videos[0].clips[0].is_cut_out;

    editor.apply(cut_out.clone()).unwrap();
    assert!(is_cut_out(&editor));
    editor.undo(video_id);
    assert!(!is_cut_out(&editor));

    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Main,
            index: 0,
            track: Track {
                is_locked: true,
                ..Track::default()
            },
        })
        .unwrap();
    assert_eq!(
        editor.apply(cut_out),
        Err(OperationError::LockedTrack(TrackKind::Main, 0))
    );
}

// A drag whose first step is refused must not replace the step before it.
// GIVEN a history with one split
// WHEN a drag begins with a refused move and goes on with a good one
// THEN the split is still there, and the drag is a step of its own
#[test]
fn a_refused_first_drag_step_keeps_the_step_before() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    editor
        .apply(Operation::SplitClip {
            video_id,
            clip_id,
            at: 30,
        })
        .unwrap();
    let trim = |by| Operation::TrimClip {
        video_id,
        clip_id,
        edge: Edge::End,
        by,
    };

    assert!(editor.apply(trim(-30)).is_err());
    editor.replace_last(trim(-10)).unwrap();
    editor.replace_last(trim(-12)).unwrap();

    assert_eq!(editor.entries(video_id).len(), 2);
    assert_eq!(durations(&editor), [18, 60]);
}

// A new version of a clip keeps what was written over the old one.
// GIVEN a caption on the second of three clips
// WHEN that clip is swapped for another of the same length
// THEN the caption is where it was, and one undo brings the old clip back
#[test]
fn a_swapped_clip_keeps_its_caption() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    add_caption(&mut editor, video_id, 40);
    let before = editor.project().clone();
    let old = before.videos[0].clips[1].clone();
    let new = Clip {
        source_start: 0,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new.clone()).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    assert_eq!(editor.project().videos[0].clips[1], new);
    assert_eq!(
        editor.project().videos[0].captions,
        before.videos[0].captions
    );
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// A new version of a clip keeps the effect layer that lies on it.
// GIVEN an effect layer on frames 40 to 60, wholly on the second of three clips
// WHEN that clip is swapped for another of the same length
// THEN the layer is where it was, and one undo gives the project back
#[test]
fn a_swapped_clip_keeps_its_effect_layer() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    let layer = EffectLayer {
        effect_id: EffectId::new(),
        start: 40,
        duration: 20,
        kind: Some(EffectKind::Blur),
        strength_percent: 50,
        filter: None,
        color: ColorAdjustment::default(),
        keyframes: Vec::new(),
    };
    editor
        .apply(Operation::AddEffectLayer { video_id, layer })
        .unwrap();
    let before = editor.project().clone();
    let old = before.videos[0].clips[1].clone();
    let new = Clip {
        source_start: 0,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    assert_eq!(editor.project().videos[0].effects, before.videos[0].effects);
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// A new version of a clip keeps its detached sound, and the voice is not heard twice.
// GIVEN the second of three clips with its sound detached to a music track
// WHEN that clip is swapped for one that is not muted
// THEN the sound is where it was and the new clip is muted
// AND one undo gives the project back
#[test]
fn a_swapped_clip_keeps_its_detached_sound_and_stays_muted() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    let old = editor.project().videos[0].clips[1].clone();
    editor
        .apply(Operation::DetachSound {
            video_id,
            clip_id: old.clip_id,
            music_id: MusicId::new(),
        })
        .unwrap();
    let before = editor.project().clone();
    let new = Clip {
        source_start: 0,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    assert_eq!(editor.project().videos[0].music, before.videos[0].music);
    assert!(editor.project().videos[0].clips[1].is_muted);
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// A detached sound has no speed, so its clip keeps the normal one.
// GIVEN a clip of 30 frames with its sound detached
// WHEN its speed is set to 200 percent
// THEN the edit is refused and the project is unchanged
#[test]
fn a_clip_with_a_detached_sound_refuses_another_speed() {
    let (mut editor, video_id) = project_with_clips(&[30]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    editor
        .apply(Operation::DetachSound {
            video_id,
            clip_id,
            music_id: MusicId::new(),
        })
        .unwrap();
    let before = editor.project().clone();

    let faster = editor.apply(Operation::SetClipSpeed {
        video_id,
        clip_id,
        speed_percent: 200,
    });

    assert_eq!(faster, Err(OperationError::DetachedSound));
    assert_eq!(*editor.project(), before);
}

// A fade is never longer than its clip.
// GIVEN a clip of 90 frames that fades in and out over 40 frames
// WHEN its end is trimmed to 30 frames
// THEN both fades are 30 frames
// AND at 300 percent speed the clip and both fades are 10 frames
#[test]
fn a_shorter_clip_has_shorter_fades() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    editor
        .apply(Operation::SetFade {
            video_id,
            item: SoundItem::ClipId(clip_id),
            fade_in: 40,
            fade_out: 40,
        })
        .unwrap();
    let fades = |editor: &Editor| {
        let clip = &editor.project().videos[0].clips[0];
        (clip.duration, clip.fade_in, clip.fade_out)
    };

    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id,
            edge: Edge::End,
            by: -60,
        })
        .unwrap();
    assert_eq!(fades(&editor), (30, 30, 30));
    editor
        .apply(Operation::SetClipSpeed {
            video_id,
            clip_id,
            speed_percent: 300,
        })
        .unwrap();
    assert_eq!(fades(&editor), (10, 10, 10));
}

// The detached sound is cut with its clip also after the clip got another source.
// GIVEN the second of three clips with its sound detached, and another sound that travels with it
// WHEN its source is swapped for a file with another time base and it is split at frame 15
// THEN the detached sound is split at the same moment, each half at its place in its own file
// AND the other sound stays whole
#[test]
fn a_split_after_a_source_swap_cuts_the_detached_sound() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    let clip_id = editor.project().videos[0].clips[1].clip_id;
    let voice_id = MusicId::new();
    editor
        .apply(Operation::DetachSound {
            video_id,
            clip_id,
            music_id: voice_id,
        })
        .unwrap();
    let recorded = editor.project().media[0].clone();
    let take = Media {
        media_id: MediaId::new(),
        time_base: TimeBase {
            numerator: 1,
            denominator: 1000,
        },
        duration: 10_000,
        ..recorded.clone()
    };
    let effect = Media {
        media_id: MediaId::new(),
        kind: MediaKind::Audio,
        ..recorded
    };
    let music = MusicClip {
        music_id: MusicId::new(),
        media_id: effect.media_id,
        start: 35,
        duration: 40,
        source_start: 0,
        track: 1,
        ..editor.project().videos[0].music[0].clone()
    };
    for operation in [
        Operation::AddMedia {
            media: take.clone(),
        },
        Operation::AddMedia { media: effect },
        Operation::AddMusic {
            video_id,
            music: music.clone(),
        },
        Operation::ReplaceClipSource {
            video_id,
            clip_id,
            media_id: take.media_id,
            source_start: 0,
        },
        Operation::SplitClip {
            video_id,
            clip_id,
            at: 15,
        },
    ] {
        editor.apply(operation).unwrap();
    }

    let video = &editor.project().videos[0];
    let spans: Vec<_> = video
        .music
        .iter()
        .map(|music| (music.start, music.duration, music.source_start))
        .collect();
    assert_eq!(
        spans,
        [(30, 15, 1_000_000), (35, 40, 0), (45, 45, 1_500_000)]
    );
    assert_eq!(video.music[2].anchor_clip_id, Some(video.clips[2].clip_id));
}

// A shorter new version of the last clip takes what lay up to the end of the video.
// GIVEN a caption, a title and an effect layer that end with the last of three clips
// WHEN that clip is swapped for one that is 5 frames shorter
// THEN the swap applies and each of them ends with the video
// AND one undo gives the project back
#[test]
fn a_shorter_swapped_clip_shortens_what_lay_up_to_the_end() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    add_caption(&mut editor, video_id, 170);
    let title = Title {
        title_id: TitleId::new(),
        start: 150,
        duration: 30,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: TextAnimation::default(),
    };
    let layer = EffectLayer {
        effect_id: EffectId::new(),
        start: 150,
        duration: 30,
        kind: Some(EffectKind::Blur),
        strength_percent: 50,
        filter: None,
        color: ColorAdjustment::default(),
        keyframes: Vec::new(),
    };
    for operation in [
        Operation::AddTitle { video_id, title },
        Operation::AddEffectLayer { video_id, layer },
    ] {
        editor.apply(operation).unwrap();
    }
    let before = editor.project().clone();
    let old = before.videos[0].clips[2].clone();
    let new = Clip {
        duration: 85,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let video = &editor.project().videos[0];
    let caption = &video.captions[0];
    let title = &video.titles[0];
    let layer = &video.effects[0];
    assert_eq!((caption.start, caption.duration), (170, 5));
    assert_eq!((title.start, title.duration), (150, 25));
    assert_eq!((layer.start, layer.duration), (150, 25));
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// What lies on a later clip moves with it when a shorter version takes the place of a clip.
// GIVEN a caption at frame 100 and a title at frame 120, both on the third of three clips
// WHEN the second clip is swapped for one that is 5 frames shorter
// THEN they start at frames 95 and 115, on the same pictures of the third clip
// AND one undo gives the project back
#[test]
fn what_is_on_a_later_clip_moves_with_it_when_a_swap_shortens() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    add_caption(&mut editor, video_id, 100);
    let title = Title {
        title_id: TitleId::new(),
        start: 120,
        duration: 30,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: TextAnimation::default(),
    };
    editor
        .apply(Operation::AddTitle { video_id, title })
        .unwrap();
    let before = editor.project().clone();
    let old = before.videos[0].clips[1].clone();
    let new = Clip {
        duration: 55,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let video = &editor.project().videos[0];
    assert_eq!(video.captions[0].start, 95);
    assert_eq!(video.titles[0].start, 115);
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// A new version of the same length leaves the background music as it was.
// GIVEN two clips of 90 frames, and music from 0 to 60 and from 60 to 180 on one track
// WHEN the first clip is swapped for another of the same length
// THEN both pieces are as before, and one undo gives the project back
#[test]
fn a_swapped_clip_keeps_the_background_music() {
    let (mut editor, video_id) = project_with_two_pieces_of_music();
    let before = editor.project().clone();
    let old = before.videos[0].clips[0].clone();
    let new = Clip {
        source_start: 0,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    assert_eq!(editor.project().videos[0].music, before.videos[0].music);
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// With a shorter new version the background music ends with the video.
// GIVEN two clips of 90 frames, and music from 0 to 60 and from 60 to 180 on one track
// WHEN the first clip is swapped for one that is 5 frames shorter
// THEN the music runs from 0 to 60 and from 60 to 175
// AND one undo gives the project back
#[test]
fn a_shorter_swapped_clip_keeps_the_background_music_to_the_end() {
    let (mut editor, video_id) = project_with_two_pieces_of_music();
    let before = editor.project().clone();
    let old = before.videos[0].clips[0].clone();
    let new = Clip {
        duration: 85,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let spans: Vec<_> = editor.project().videos[0]
        .music
        .iter()
        .map(|music| (music.start, music.duration))
        .collect();
    assert_eq!(spans, [(0, 60), (60, 115)]);
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

fn project_with_two_pieces_of_music() -> (Editor, VideoId) {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let media_id = editor.project().media[0].media_id;
    for (start, duration) in [(0, 60), (60, 120)] {
        let music = MusicClip {
            music_id: MusicId::new(),
            media_id,
            start,
            duration,
            source_start: 0,
            volume_percent: 80,
            fade_in: 0,
            fade_out: 0,
            track: 0,
            is_ducked: false,
            is_voice: false,
            is_denoised: false,
            keyframes: Vec::new(),
            anchor_clip_id: None,
        };
        editor
            .apply(Operation::AddMusic { video_id, music })
            .unwrap();
    }

    (editor, video_id)
}

// What runs over the cut gives way to the picture of the next clip.
// GIVEN two clips of 90 frames, a caption from 80 to 90 and another from 90 to 100
// WHEN the first clip is swapped for one that is 5 frames shorter
// THEN the first caption runs from 80 to 85 and the second starts at 85
#[test]
fn a_shorter_swapped_clip_ends_its_caption_at_its_new_end() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    add_caption(&mut editor, video_id, 80);
    add_caption(&mut editor, video_id, 90);
    let before = editor.project().clone();
    let old = before.videos[0].clips[0].clone();
    let new = Clip {
        duration: 85,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let spans: Vec<_> = editor.project().videos[0]
        .captions
        .iter()
        .map(|caption| (caption.start, caption.duration))
        .collect();
    assert_eq!(spans, [(80, 5), (85, 10)]);
}

// What lay on the lost end of a shorter clip moves back to its new end, words and all.
// GIVEN two clips of 90 frames, a title from 85 to 100 and a caption from 60 to 105 with words
//       at frames 60 and 90
// WHEN the first clip is swapped for one of 75 frames
// THEN the title runs from 75 to 85 and the caption from 60 to 90, its second word at offset 15
// AND one undo gives the project back
#[test]
fn a_shorter_swapped_clip_pulls_back_what_lay_on_its_lost_end() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let word = |start, text: &str| CaptionWord {
        start,
        duration: 10,
        text: text.into(),
        is_key: false,
    };
    let caption = Caption {
        caption_id: CaptionId::new(),
        start: 60,
        duration: 45,
        text: "Fresh coffee".into(),
        look: None,
        style: None,
        words: vec![word(0, "Fresh"), word(30, "coffee")],
        anchor_music_id: None,
    };
    let title = Title {
        title_id: TitleId::new(),
        start: 85,
        duration: 15,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: TextAnimation::default(),
    };
    for operation in [
        Operation::AddCaption { video_id, caption },
        Operation::AddTitle { video_id, title },
    ] {
        editor.apply(operation).unwrap();
    }
    let before = editor.project().clone();
    let old = before.videos[0].clips[0].clone();
    let new = Clip {
        duration: 75,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let video = &editor.project().videos[0];
    let (title, caption) = (&video.titles[0], &video.captions[0]);
    assert_eq!((title.start, title.duration), (75, 10));
    assert_eq!((caption.start, caption.duration), (60, 30));
    assert_eq!(caption.words[1].start, 15);
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// What lay above a picture of a swapped clip stays above it.
// GIVEN a picture on the second of three clips, and above it one over the whole video
// WHEN that clip is swapped for another of the same length
// THEN both are placed and stacked as before, and one undo gives the project back
#[test]
fn a_swapped_clip_keeps_what_lay_above_its_picture_on_top() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    let media_id = editor.project().media[0].media_id;
    for (start, duration) in [(40, 20), (0, 180)] {
        let overlay = Overlay::new(media_id, start, duration, false);
        editor
            .apply(Operation::AddOverlay { video_id, overlay })
            .unwrap();
    }
    let before = editor.project().clone();
    let old = before.videos[0].clips[1].clone();
    let new = Clip {
        source_start: 0,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    assert_eq!(
        editor.project().videos[0].overlays,
        before.videos[0].overlays
    );
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// A locked track is no reason to refuse a new version of the same length: nothing on it moves.
// GIVEN a caption, a title, an overlay and an effect layer on a clip, each on a locked track
// WHEN the clip is swapped for another of the same length
// THEN the swap applies, all four are as before, and one undo gives the project back
#[test]
fn a_swap_of_the_same_length_passes_locked_tracks() {
    let (mut editor, video_id) = project_with_clips(&[30, 60, 90]);
    let media_id = editor.project().media[0].media_id;
    add_caption(&mut editor, video_id, 40);
    let title = Title {
        title_id: TitleId::new(),
        start: 40,
        duration: 20,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: TextAnimation::default(),
    };
    let layer = EffectLayer {
        effect_id: EffectId::new(),
        start: 40,
        duration: 20,
        kind: Some(EffectKind::Blur),
        strength_percent: 50,
        filter: None,
        color: ColorAdjustment::default(),
        keyframes: Vec::new(),
    };
    let overlay = Overlay::new(media_id, 40, 20, false);
    let locked = Track {
        is_locked: true,
        ..Track::default()
    };
    let locks = [
        TrackKind::Captions,
        TrackKind::Text,
        TrackKind::Overlays,
        TrackKind::Effects,
    ]
    .map(|kind| Operation::SetTrack {
        video_id,
        kind,
        index: 0,
        track: locked.clone(),
    });
    for operation in [
        Operation::AddTitle { video_id, title },
        Operation::AddOverlay { video_id, overlay },
        Operation::AddEffectLayer { video_id, layer },
    ]
    .into_iter()
    .chain(locks)
    {
        editor.apply(operation).unwrap();
    }
    let before = editor.project().clone();
    let old = before.videos[0].clips[1].clone();
    let new = Clip {
        source_start: 0,
        ..old.clone()
    };

    let operations = swap_clip(&before, video_id, old.clip_id, new.clone()).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let (video, was) = (&editor.project().videos[0], &before.videos[0]);
    assert_eq!(video.clips[1], new);
    assert_eq!(video.captions, was.captions);
    assert_eq!(video.titles, was.titles);
    assert_eq!(video.overlays, was.overlays);
    assert_eq!(video.effects, was.effects);
    editor.undo(video_id);
    assert_eq!(*editor.project(), before);
}

// Keyframes keep their place on the picture through split, trim and speed.
// GIVEN a clip of 90 frames that grows from 50 to 150 percent between frames 0 and 60
// WHEN it is split at frame 30, the second half loses 10 frames of its head, and plays twice as fast
// THEN each step shows at each picture the size it had before
#[test]
fn keyframes_follow_split_trim_and_speed() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let size = |at, value| Keyframe {
        at,
        property: Property::ScalePercent,
        value,
    };
    editor
        .apply(Operation::SetKeyframes {
            video_id,
            target: Target::ClipId(clip_id),
            keyframes: vec![size(0, 50), size(60, 150)],
        })
        .unwrap();
    let shown = |editor: &Editor, at| {
        let clip = editor.project().videos[0].clips.last().unwrap();
        value_at(&clip.keyframes, Property::ScalePercent, at, 100.0)
    };
    let before = shown(&editor, 46);

    editor
        .apply(Operation::SplitClip {
            video_id,
            clip_id,
            at: 30,
        })
        .unwrap();
    let second = editor.project().videos[0].clips[1].clip_id;
    assert_eq!(shown(&editor, 16), before);

    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id: second,
            edge: Edge::Start,
            by: 10,
        })
        .unwrap();
    assert_eq!(shown(&editor, 6), before);

    editor
        .apply(Operation::SetClipSpeed {
            video_id,
            clip_id: second,
            speed_percent: 200,
        })
        .unwrap();
    assert_eq!(shown(&editor, 3), before);
}

// Keyframes and fades are capped.
#[test]
fn keyframes_and_fades_are_checked() {
    let (mut editor, video_id) = project_with_clips(&[30]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;

    let too_big = Keyframe {
        at: 0,
        property: Property::OpacityPercent,
        value: 101,
    };
    assert_eq!(
        editor.apply(Operation::SetKeyframes {
            video_id,
            target: Target::ClipId(clip_id),
            keyframes: vec![too_big],
        }),
        Err(OperationError::OutOfRange("keyframe value"))
    );
    assert_eq!(
        editor.apply(Operation::SetFade {
            video_id,
            item: SoundItem::ClipId(clip_id),
            fade_in: 31,
            fade_out: 0,
        }),
        Err(OperationError::OutOfRange("fade length"))
    );
}

// New music goes to the lowest track with room, and onto a new one when there is none.
// GIVEN a video of 300 frames with music at frames 0 to 90 on the first track
// WHEN a free track is asked for frames 90 to 190 and for frames 30 to 130
// THEN the first is track 0 and the second is track 1
// AND deleting track 0 takes its music and moves the music above down
#[test]
fn new_music_takes_the_first_free_track() {
    let (mut editor, video_id) = project_with_clips(&[300]);
    let media_id = editor.project().media[0].media_id;
    let piece = |start, track| MusicClip {
        music_id: MusicId::new(),
        media_id,
        start,
        duration: 90,
        source_start: 0,
        volume_percent: 80,
        fade_in: 0,
        fade_out: 0,
        track,
        is_ducked: false,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    };
    let add = |editor: &mut Editor, music| {
        editor
            .apply(Operation::AddMusic { video_id, music })
            .unwrap();
    };
    add(&mut editor, piece(0, 0));
    let video = &editor.project().videos[0];
    assert_eq!(video.free_track(TrackKind::Music, 0, (90, 100), &[]), 0);
    assert_eq!(video.free_track(TrackKind::Music, 0, (30, 100), &[]), 1);

    add(&mut editor, piece(30, 1));
    editor
        .apply(Operation::DeleteTrack {
            video_id,
            kind: TrackKind::Music,
            index: 0,
        })
        .unwrap();

    let music = &editor.project().videos[0].music;
    assert_eq!(music.len(), 1);
    assert_eq!((music[0].start, music[0].track), (30, 0));
}

// A locked track is named for the edits of what is on it, and only for those.
// GIVEN a video of one clip whose main track is locked
// WHEN its clip is split, and when a caption is added
// THEN the split is stopped by the main track AND the caption is not stopped
// AND one undo takes the lock off again
#[test]
fn a_locked_track_stops_the_edits_of_what_is_on_it() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let lock = Track {
        is_locked: true,
        ..Track::default()
    };
    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Main,
            index: 0,
            track: lock,
        })
        .unwrap();

    let split = Operation::SplitClip {
        video_id,
        clip_id,
        at: 45,
    };
    let caption = Operation::DeleteCaption {
        video_id,
        caption_id: CaptionId::new(),
    };
    let video = &editor.project().videos[0];
    assert_eq!(split.locked_track(video), Some((TrackKind::Main, 0)));
    assert_eq!(caption.locked_track(video), None);

    editor.undo(video_id);
    assert_eq!(split.locked_track(&editor.project().videos[0]), None);
}

// A clip shows the source frame of its exact time.
// GIVEN the usual frame rates, source time bases and speeds
// WHEN the source position of a timeline frame is asked for
// THEN it is within half a tick of the exact fraction
#[test]
fn a_source_position_is_the_nearest_tick() {
    let rates = [
        (24000, 1001),
        (24, 1),
        (25, 1),
        (30000, 1001),
        (30, 1),
        (60, 1),
    ];
    for (numerator, denominator) in rates {
        let rate = FrameRate {
            numerator,
            denominator,
        };
        for tick in [90_000, 30_000, 15_360, 1_000] {
            let time_base = TimeBase {
                numerator: 1,
                denominator: tick,
            };
            for speed_percent in [50, 100, 150, 200] {
                let mut clip = Clip::new(MediaId::new(), 0, 1);
                clip.speed_percent = speed_percent;
                for frame in (0..2_000).chain([1_000_000]) {
                    let found = clip.source_ticks_at(frame, rate, time_base);

                    let parts = i128::from(numerator) * 100;
                    let exact = i128::from(frame)
                        * i128::from(denominator)
                        * i128::from(speed_percent)
                        * i128::from(tick);
                    let off = (i128::from(found) * parts - exact).abs();
                    assert!(
                        2 * off <= parts,
                        "{numerator}/{denominator} 1/{tick} {speed_percent}% {frame}: {found}"
                    );
                }
            }
        }
    }
}

// Deleting several things at once is one step, and one undo brings all of them back.
// GIVEN a video of three clips with a caption over the second
// WHEN the second clip and the caption are removed as one group, then undone
// THEN two clips stay and no caption AND after one undo the video is as before
#[test]
fn a_group_is_removed_as_one_step() {
    let (mut editor, video_id) = project_with_clips(&[30, 30, 30]);
    add_caption(&mut editor, video_id, 40);
    let before = editor.project().videos[0].clone();
    let items = [
        Item::Clip(before.clips[1].clip_id),
        Item::Caption(before.captions[0].caption_id),
    ];

    editor.apply(before.remove(&items)).unwrap();

    assert_eq!(durations(&editor), [30, 30]);
    assert!(editor.project().videos[0].captions.is_empty());
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0], before);
}

// A paste with clips puts everything from the nearest cut, with new ids.
// GIVEN a video of two 30 frame clips with a caption at frame 5
// WHEN the first clip and the caption are copied and pasted at frame 58
// THEN a third clip comes after the second AND a second caption starts at frame 65
// AND none of them has the id of its original
#[test]
fn a_paste_goes_to_the_playhead() {
    let (mut editor, video_id) = project_with_clips(&[30, 30]);
    add_caption(&mut editor, video_id, 5);
    let video = editor.project().videos[0].clone();
    let copied = video.copy(&[
        Item::Clip(video.clips[0].clip_id),
        Item::Caption(video.captions[0].caption_id),
    ]);

    let (operation, added) = video.paste(&copied, 58);
    editor.apply(operation).unwrap();

    let after = &editor.project().videos[0];
    assert_eq!(after.captions[1].start, 65);
    assert_eq!(added.len(), 2);
    assert_ne!(after.clips[2].clip_id, video.clips[0].clip_id);
    assert_ne!(after.captions[1].caption_id, video.captions[0].caption_id);
    assert_eq!(durations(&editor), [30, 30, 30]);
}

// Titles pasted near the end start early enough to keep their lengths and spacing.
// GIVEN a 450 frame video with 90 frame titles at frames 48 and 228
// WHEN both are copied and pasted at frame 400
// THEN the new titles start at frames 180 and 360 AND each still lasts 90 frames
// AND one undo removes both
#[test]
fn a_paste_near_the_end_keeps_the_group_together() {
    let (mut editor, video_id) = project_with_clips(&[150, 150, 150]);
    for start in [48, 228] {
        let title = Title {
            title_id: TitleId::new(),
            start,
            duration: 90,
            text: "Помол".into(),
            style: TitleStyle::Large,
            center_x: 500,
            center_y: 500,
            scale_percent: 100,
            look: TextLook::default(),
            track: 0,
            animation: TextAnimation::default(),
        };
        editor
            .apply(Operation::AddTitle { video_id, title })
            .unwrap();
    }
    let before = editor.project().videos[0].clone();
    let items: Vec<Item> = before
        .titles
        .iter()
        .map(|title| Item::Title(title.title_id))
        .collect();

    let (operation, _) = before.paste(&before.copy(&items), 400);
    editor.apply(operation).unwrap();

    let pasted: Vec<(i64, i64)> = editor.project().videos[0].titles[2..]
        .iter()
        .map(|title| (title.start, title.duration))
        .collect();
    assert_eq!(pasted, [(180, 90), (360, 90)]);
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0], before);
}

// A paste never covers what is already on the track.
// GIVEN a 300 frame video with 90 frames of music and a title over the same frames
// WHEN both are copied and pasted at frame 30
// THEN each copy is on track 1 AND the first ones stay on track 0
#[test]
fn a_paste_over_the_same_frames_goes_to_a_free_track() {
    let (mut editor, video_id) = project_with_clips(&[300]);
    let music = MusicClip {
        music_id: MusicId::new(),
        media_id: editor.project().media[0].media_id,
        start: 0,
        duration: 90,
        source_start: 0,
        volume_percent: 80,
        fade_in: 0,
        fade_out: 0,
        track: 0,
        is_ducked: false,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    };
    let title = Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 90,
        text: "Помол".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: TextAnimation::default(),
    };
    let items = [Item::Music(music.music_id), Item::Title(title.title_id)];
    editor
        .apply(Operation::AddMusic { video_id, music })
        .unwrap();
    editor
        .apply(Operation::AddTitle { video_id, title })
        .unwrap();

    let video = &editor.project().videos[0];
    let (paste, _) = video.paste(&video.copy(&items), 30);
    editor.apply(paste).unwrap();

    let video = &editor.project().videos[0];
    let music: Vec<(i64, u32)> = video
        .music
        .iter()
        .map(|one| (one.start, one.track))
        .collect();
    let titles: Vec<(i64, u32)> = video
        .titles
        .iter()
        .map(|one| (one.start, one.track))
        .collect();
    assert_eq!(music, [(0, 0), (30, 1)]);
    assert_eq!(titles, [(0, 0), (30, 1)]);
}

// Clips moved together keep their order.
// GIVEN clips of 10, 20, 30 and 40 frames
// WHEN the first and the third are moved to the end of the others
// THEN the order is 20, 40, 10, 30
#[test]
fn moved_clips_keep_their_order() {
    let (mut editor, _) = project_with_clips(&[10, 20, 30, 40]);
    let video = editor.project().videos[0].clone();
    let moved = [video.clips[0].clip_id, video.clips[2].clip_id];

    editor.apply(video.move_clips(&moved, 2)).unwrap();

    assert_eq!(durations(&editor), [20, 40, 10, 30]);
}

// A split does not make a later frame show the picture before it.
// GIVEN a 1/1000 source and a clip cut at any frame
// WHEN a frame of the second half is asked for
// THEN its position with the slack reaches that of the uncut clip and at most two ticks past it
#[test]
fn a_split_keeps_every_picture() {
    let time_base = TimeBase {
        numerator: 1,
        denominator: 1_000,
    };
    for (numerator, denominator) in [(24000, 1001), (30000, 1001), (30, 1), (60, 1)] {
        let rate = FrameRate {
            numerator,
            denominator,
        };
        let whole = Clip::new(MediaId::new(), 0, 1);
        for at in 1..120 {
            let mut second = whole.clone();
            second.source_start = whole.source_ticks_at(at, rate, time_base);
            for frame in 0..120 {
                let cut = second.source_ticks_at(frame, rate, time_base) + time_base.slack();
                let uncut = whole.source_ticks_at(at + frame, rate, time_base);
                assert!((0..=2).contains(&(cut - uncut)), "{rate:?} {at} {frame}");
            }
        }
    }
}

// A new video takes its frame from its first video.
// GIVEN an empty project and a 6145x8192 video source
// WHEN the video goes on the timeline
// THEN the frame is 6144x8192
// AND undo gives 1080x1920 back
#[test]
fn the_first_video_sets_the_frame() {
    let mut editor = Editor::new(Project::new("lt-frame"));
    let video_id = editor.project().videos[0].video_id;
    let media_id = MediaId::new();
    let media = Media {
        media_id,
        kind: MediaKind::Video,
        name: "wide.mp4".into(),
        file: "sources/wide.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: SOURCE_TICKS,
        width: 6145,
        height: 8192,
        has_audio: true,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    };
    editor.apply(Operation::AddMedia { media }).unwrap();

    editor
        .apply(Operation::InsertClip {
            video_id,
            index: 0,
            clip: Clip::new(media_id, 0, 30),
        })
        .unwrap();

    let frame = |editor: &Editor| {
        (
            editor.project().videos[0].width,
            editor.project().videos[0].height,
        )
    };
    assert_eq!(frame(&editor), (6144, 8192));

    editor.undo(video_id);
    assert_eq!(frame(&editor), (1080, 1920));
}

// A cut takes picture and words out, and what was put on the picture stays on it.
// GIVEN two clips of 90 frames, a caption "one two three" over the first, a title on text track 1
//       and a sound of 60 frames on sound track 1 in the second
// WHEN frames 30 to 60 are cut
// THEN the first clip is two clips of 30 frames with the source going on past the cut
// AND the caption reads "one three", and the title and the sound move 30 frames earlier
// AND one undo brings the project back
#[test]
fn a_cut_keeps_words_and_items_on_their_picture() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let media_id = editor.project().media[0].media_id;
    let words = [("one", 0), ("two", 35), ("three", 65)].map(|(text, start)| CaptionWord {
        start,
        duration: 20,
        text: text.into(),
        is_key: false,
    });
    for operation in [
        Operation::AddCaption {
            video_id,
            caption: Caption {
                caption_id: CaptionId::new(),
                start: 0,
                duration: 90,
                text: "one two three".into(),
                look: None,
                style: None,
                words: words.to_vec(),
                anchor_music_id: None,
            },
        },
        Operation::AddTrack {
            video_id,
            kind: TrackKind::Music,
        },
        Operation::AddMusic {
            video_id,
            music: MusicClip {
                music_id: MusicId::new(),
                media_id,
                start: 100,
                duration: 60,
                source_start: 0,
                volume_percent: 100,
                fade_in: 0,
                fade_out: 0,
                track: 1,
                is_ducked: false,
                is_voice: false,
                is_denoised: false,
                keyframes: Vec::new(),
                anchor_clip_id: None,
            },
        },
    ] {
        editor.apply(operation).unwrap();
    }
    let before = editor.project().clone();

    editor
        .apply(Operation::CutRanges {
            video_id,
            ranges: vec![(30, 60)],
        })
        .unwrap();

    let video = &editor.project().videos[0];
    assert_eq!(durations(&editor), [30, 30, 90]);
    assert_eq!(video.clips[1].source_start, 3_000_000);
    assert_eq!(video.captions[0].text, "one three");
    assert_eq!(video.captions[0].duration, 60);
    assert_eq!(video.captions[0].words[1].start, 35);
    assert_eq!((video.music[0].start, video.music[0].duration), (70, 60));
    editor.undo(video_id);
    assert_eq!(editor.project(), &before);
}

// Music that ended with the video ends with it again after the video got shorter.
// GIVEN two clips of 90 frames and music over both of them with a fade out
// WHEN the second clip is deleted
// THEN the music ends with the first clip and keeps its fade, and undo gives its length back
#[test]
fn music_that_ended_with_the_video_still_does() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let music = MusicClip {
        music_id: MusicId::new(),
        media_id: editor.project().media[0].media_id,
        start: 0,
        duration: 180,
        source_start: 0,
        volume_percent: 100,
        fade_in: 0,
        fade_out: 15,
        track: 0,
        is_ducked: false,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    };
    editor
        .apply(Operation::AddMusic { video_id, music })
        .unwrap();
    let clip_id = editor.project().videos[0].clips[1].clip_id;

    editor
        .apply(Operation::DeleteClip { video_id, clip_id })
        .unwrap();

    let shortened = &editor.project().videos[0].music[0];
    assert_eq!((shortened.duration, shortened.fade_out), (90, 15));
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].music[0].duration, 180);
}

// Music heard before the video got shorter is still heard.
// GIVEN clips of 400, 50 and 70 frames and music from frame 460
// WHEN the first clip is deleted, or set to 1.6x
// THEN the music moves back by what the video lost, and one undo returns it
// AND deleting the last clip leaves the music where it is
#[test]
fn music_left_past_the_end_moves_back() {
    let (mut editor, video_id) = project_with_clips(&[400, 50, 70]);
    let music = MusicClip {
        music_id: MusicId::new(),
        media_id: editor.project().media[0].media_id,
        start: 460,
        duration: 40,
        source_start: 0,
        volume_percent: 100,
        fade_in: 0,
        fade_out: 0,
        track: 0,
        is_ducked: false,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    };
    editor
        .apply(Operation::AddMusic { video_id, music })
        .unwrap();
    let before = editor.project().clone();
    let clip_id = before.videos[0].clips[0].clip_id;

    let shorter = [
        (Operation::DeleteClip { video_id, clip_id }, 60),
        (
            Operation::SetClipSpeed {
                video_id,
                clip_id,
                speed_percent: 160,
            },
            310,
        ),
    ];
    for (operation, start) in shorter {
        editor.apply(operation).unwrap();
        assert_eq!(editor.project().videos[0].music[0].start, start);
        editor.undo(video_id);
        assert_eq!(editor.project(), &before);
    }

    for clip in before.videos[0].clips.iter().rev() {
        let clip_id = clip.clip_id;
        editor
            .apply(Operation::DeleteClip { video_id, clip_id })
            .unwrap();
    }
    assert_eq!(editor.project().videos[0].music[0].start, 390);
}

// A locked track refuses the agent and the person alike.
// GIVEN a video of one clip with a caption on a locked captions track
// WHEN the agent cuts frames 0 to 30, or the person deletes the caption
// THEN both are refused and the project does not change
// AND a paid file still joins the media
#[test]
fn a_locked_track_refuses_both_authors() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    add_caption(&mut editor, video_id, 40);
    let caption_id = editor.project().videos[0].captions[0].caption_id;
    let lock = Track {
        is_locked: true,
        ..Track::default()
    };
    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Captions,
            index: 0,
            track: lock,
        })
        .unwrap();
    let before = editor.project().clone();

    let cut = Operation::CutRanges {
        video_id,
        ranges: vec![(0, 30)],
    };
    let refused = Err(OperationError::LockedTrack(TrackKind::Captions, 0));
    assert_eq!(
        editor.apply_as(Author::Agent(MessageId::new()), cut),
        refused
    );
    let delete = Operation::DeleteCaption {
        video_id,
        caption_id,
    };
    assert_eq!(editor.apply(delete), refused);
    assert_eq!(editor.project(), &before);

    let media = Media {
        media_id: MediaId::new(),
        ..before.media[0].clone()
    };
    assert_eq!(editor.apply(Operation::AddMedia { media }), Ok(()));
}

// Stretching beyond the timeline limit is refused atomically.
// GIVEN a five-hour clip at 30 fps
// WHEN it is slowed to ten percent
// THEN the project stays unchanged and the edit reports a timeline error
#[test]
fn slowing_a_long_clip_cannot_make_it_unreadable() {
    let (editor, video_id) = project_with_clips(&[5 * 60 * 60 * 30]);
    let mut project = Project::clone(editor.project());
    project.media[0].duration = (5 * 60 * 60 + 1) * 1_000_000;
    let mut editor = Editor::new(project);
    let before = editor.project().clone();
    let clip_id = before.videos[0].clips[0].clip_id;
    let error = editor
        .apply(Operation::SetClipSpeed {
            video_id,
            clip_id,
            speed_percent: 10,
        })
        .unwrap_err();
    assert!(error.to_string().contains("timeline"));
    assert_eq!(editor.project(), &before);
}

// Main-track changes cannot change a locked caption.
// GIVEN two thirty-frame clips and a locked caption starting at frame ten
// WHEN either author deletes, moves, trims, or slows the first clip
// THEN changes to the caption are refused and the project stays unchanged
// AND slowing the second clip is accepted
#[test]
fn clip_edits_refuse_indirect_changes_to_a_locked_track() {
    let (mut editor, video_id) = project_with_clips(&[30, 30]);
    add_caption(&mut editor, video_id, 10);
    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Captions,
            index: 0,
            track: Track {
                is_locked: true,
                ..Track::default()
            },
        })
        .unwrap();
    let before = editor.project().clone();
    let clip_id = before.videos[0].clips[0].clip_id;
    let edits = [
        Operation::DeleteClip { video_id, clip_id },
        Operation::MoveClip {
            video_id,
            clip_id,
            to_index: 1,
        },
        Operation::TrimClip {
            video_id,
            clip_id,
            edge: Edge::Start,
            by: 15,
        },
        Operation::SetClipSpeed {
            video_id,
            clip_id,
            speed_percent: 50,
        },
    ];
    for author in [Author::Person, Author::Agent(MessageId::new())] {
        for edit in &edits {
            assert_eq!(
                editor.apply_as(author, edit.clone()),
                Err(OperationError::LockedTrack(TrackKind::Captions, 0))
            );
            assert_eq!(editor.project(), &before);
        }
    }
    editor
        .apply(Operation::SetClipSpeed {
            video_id,
            clip_id: before.videos[0].clips[1].clip_id,
            speed_percent: 50,
        })
        .unwrap();
    assert_eq!(
        editor.project().videos[0].captions,
        before.videos[0].captions
    );
}

// The agent may take back only its own step.
// GIVEN a step of the person after a step of the agent
// WHEN the last applied step is asked about
// THEN it is the person's, and the agent's again once the person undoes theirs
#[test]
fn only_an_agent_step_is_the_agents_to_undo() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let split = |at| Operation::SplitClip {
        video_id,
        clip_id,
        at,
    };
    assert!(!editor.last_step_is_agents(video_id));

    editor
        .apply_as(Author::Agent(MessageId::new()), split(60))
        .unwrap();
    assert!(editor.last_step_is_agents(video_id));

    editor.apply(split(30)).unwrap();
    assert!(!editor.last_step_is_agents(video_id));

    editor.undo(video_id);
    assert!(editor.last_step_is_agents(video_id));
}

// Undoing a reply takes all of it, and says what else goes.
// GIVEN a reply of the agent with a step of the person in the middle of it
// WHEN the history is asked before and after a return to the step before the reply
// THEN both steps of the reply and the one of the person are counted, applied and then undone
#[test]
fn a_reply_is_counted_whole_around_a_step_of_the_person() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    editor.apply(rename(video_id, "Before the reply")).unwrap();
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let split = |at| Operation::SplitClip {
        video_id,
        clip_id,
        at,
    };
    let message_id = MessageId::new();
    let reply = Author::Agent(message_id);
    editor.apply_as(reply, split(60)).unwrap();
    editor.apply(split(40)).unwrap();
    editor.apply_as(reply, split(20)).unwrap();

    let steps = editor.reply_steps(video_id, message_id).unwrap();
    assert_eq!((steps.applied, steps.undone, steps.by_person), (2, 0, 1));
    assert_eq!(steps.before, editor.entries(video_id)[0].step_id);

    editor
        .return_to(Author::Person, video_id, steps.before)
        .unwrap();
    let steps = editor.reply_steps(video_id, message_id).unwrap();
    assert_eq!((steps.applied, steps.undone, steps.by_person), (0, 2, 1));
    assert_eq!(editor.project().videos[0].clips.len(), 1);
}

// Undo under a reply never shows an edit the reply had taken back.
// GIVEN an earlier reply and a later reply that adds a title, undoes it and returns to start
// WHEN the person uses Undo on the later reply
// THEN one return gives the earlier reply with the title still undone
#[test]
fn one_chat_undo_takes_back_an_edit_hidden_by_the_same_reply() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    editor
        .apply_as(
            Author::Agent(MessageId::new()),
            rename(video_id, "Earlier reply"),
        )
        .unwrap();
    let earlier = editor.entries(video_id)[0].step_id;
    let message_id = MessageId::new();
    let author = Author::Agent(message_id);
    editor
        .apply_as(
            author,
            Operation::AddTitle {
                video_id,
                title: sample_title(0),
            },
        )
        .unwrap();
    editor.undo_as(author, video_id).unwrap();
    editor.return_to(author, video_id, 0).unwrap();

    let steps = editor.reply_steps(video_id, message_id).unwrap();
    assert_eq!(
        (
            steps.before,
            steps.applied,
            steps.undone,
            steps.by_person,
            steps.by_agent
        ),
        (earlier, 1, 1, 0, 0)
    );
    editor
        .return_to(Author::Person, video_id, steps.before)
        .unwrap();

    assert_eq!(editor.project().videos[0].name, "Earlier reply");
    assert!(editor.project().videos[0].titles.is_empty());
    assert_eq!(editor.reply_steps(video_id, message_id).unwrap().applied, 0);
}

// Undoing a reply keeps later edits available and is itself undoable.
// GIVEN a reply named the video A, then the person named it B and C
// WHEN the person returns to the start using the reply's undo target
// THEN the reply and both later edits count as undone, B and C stay reachable, and undo gives C
#[test]
fn undoing_a_reply_keeps_the_two_later_edits() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let message_id = MessageId::new();
    editor
        .apply_as(Author::Agent(message_id), rename(video_id, "A"))
        .unwrap();
    editor.apply(rename(video_id, "B")).unwrap();
    editor.apply(rename(video_id, "C")).unwrap();
    let steps = editor.reply_steps(video_id, message_id).unwrap();
    assert_eq!((steps.applied, steps.by_person), (1, 2));

    editor
        .return_to(Author::Person, video_id, steps.before)
        .unwrap();
    let steps = editor.reply_steps(video_id, message_id).unwrap();
    assert_eq!((steps.applied, steps.undone, steps.by_person), (0, 1, 2));
    assert_eq!(editor.video_at_step(video_id, 2).unwrap().name, "B");
    assert_eq!(editor.video_at_step(video_id, 3).unwrap().name, "C");
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].name, "C");
    assert_eq!(editor.reply_steps(video_id, message_id).unwrap().applied, 1);
}

// The Undo button names only the edits it takes out.
// GIVEN a reply named the video A and the person then named it B
// WHEN the same reply returns to the start
// THEN no edit of the person goes with an undo of the reply
#[test]
fn an_edit_the_reply_returned_past_is_not_counted_with_its_undo() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let message_id = MessageId::new();
    let agent = Author::Agent(message_id);
    editor.apply_as(agent, rename(video_id, "A")).unwrap();
    editor.apply(rename(video_id, "B")).unwrap();
    editor.return_to(agent, video_id, 0).unwrap();

    let steps = editor.reply_steps(video_id, message_id).unwrap();
    assert_eq!((steps.before, steps.applied, steps.by_person), (0, 1, 0));
}

// A later return does not attach an unrelated edit to an already undone reply.
// GIVEN a reply was undone by itself and the person then named the video B
// WHEN the person returns to the start again
// THEN the reply is undone by itself, with no other edits counted
#[test]
fn an_unrelated_return_does_not_count_edits_with_an_earlier_reply() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let message_id = MessageId::new();
    editor
        .apply_as(Author::Agent(message_id), rename(video_id, "A"))
        .unwrap();
    editor.return_to(Author::Person, video_id, 0).unwrap();
    editor.apply(rename(video_id, "B")).unwrap();
    editor.return_to(Author::Person, video_id, 0).unwrap();

    let steps = editor.reply_steps(video_id, message_id).unwrap();
    assert_eq!(
        (steps.applied, steps.undone, steps.by_person, steps.by_agent),
        (0, 1, 0, 0)
    );
}

// A reply that only returns to an earlier step can be undone from chat.
// GIVEN a first reply named the video A and the person named it B
// WHEN another reply returns to A
// THEN the new reply has one applied step, counted as a later agent edit for the first reply
// AND returning to the new reply's undo target brings back B
#[test]
fn a_reply_that_only_returns_can_be_undone() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let first = MessageId::new();
    let second = MessageId::new();
    editor
        .apply_as(Author::Agent(first), rename(video_id, "A"))
        .unwrap();
    editor.apply(rename(video_id, "B")).unwrap();
    let entries = editor.entries(video_id);
    let (earlier, latest) = (entries[0].step_id, entries[1].step_id);

    editor
        .return_to(Author::Agent(second), video_id, earlier)
        .unwrap();
    let steps = editor.reply_steps(video_id, second).unwrap();
    assert_eq!((steps.applied, steps.before), (1, latest));
    let first_steps = editor.reply_steps(video_id, first).unwrap();
    assert_eq!((first_steps.by_agent, first_steps.by_person), (1, 0));
    editor
        .return_to(Author::Person, video_id, steps.before)
        .unwrap();
    assert_eq!(editor.project().videos[0].name, "B");
}

// A result that arrives late does not undo what the person did meanwhile, and a lock is named.
// GIVEN a clip with a caption, as it was when its new version was asked for
// WHEN the person trims or deletes it, or locks its track or the captions
// THEN it is not as sent after an edit of it, and an edit of another clip leaves it free
// AND a swap for a shorter clip is refused with the locked track
#[test]
fn a_late_result_replaces_only_an_untouched_clip() {
    let (mut editor, video_id) = project_with_clips(&[30, 60]);
    add_caption(&mut editor, video_id, 40);
    let sent = editor.project().videos[0].clips[1].clone();
    let changed = |change: fn(&mut Video)| {
        let mut project = Project::clone(editor.project());
        change(&mut project.videos[0]);
        project
    };
    let as_sent = |change| is_as_sent(&changed(change), video_id, &sent);
    let refusal = |change| {
        let shorter = Clip::new(sent.media_id, 0, 5);
        swap_clip(&changed(change), video_id, sent.clip_id, shorter).unwrap_err()
    };

    assert!(is_as_sent(editor.project(), video_id, &sent));
    assert!(as_sent(|video| video.clips[0].duration = 10));
    assert!(!as_sent(|video| video.clips[1].duration = 50));
    assert!(!as_sent(|video| drop(video.clips.pop())));
    assert!(matches!(
        refusal(|video| video.tracks.main.is_locked = true),
        OperationError::LockedTrack(TrackKind::Main, 0)
    ));
    assert!(matches!(
        refusal(|video| video.tracks.captions.is_locked = true),
        OperationError::LockedTrack(TrackKind::Captions, 0)
    ));
}

// Detached sound stays where it was and travels with its clip.
// GIVEN two clips of 90 frames
// WHEN the sound of the second is detached, the clip moves first, its head is trimmed by 30
// frames and then it is deleted
// THEN the clip is muted AND the sound is at frame 90 from the same moment of the source
// AND it is at frame 0 after the move AND it loses the same 30 frames as the clip
// AND it goes with the clip and one undo brings both back
#[test]
fn detached_sound_travels_with_its_clip() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let clip_id = editor.project().videos[0].clips[1].clip_id;
    let music_id = MusicId::new();
    let sound = |editor: &Editor| {
        let music = &editor.project().videos[0].music;
        music
            .first()
            .map(|music| (music.start, music.duration, music.source_start))
    };

    editor
        .apply(Operation::DetachSound {
            video_id,
            clip_id,
            music_id,
        })
        .unwrap();
    assert!(editor.project().videos[0].clips[1].is_muted);
    assert_eq!(sound(&editor), Some((90, 90, 1_000_000)));

    editor
        .apply(Operation::MoveClip {
            video_id,
            clip_id,
            to_index: 0,
        })
        .unwrap();
    assert_eq!(sound(&editor), Some((0, 90, 1_000_000)));

    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id,
            edge: Edge::Start,
            by: 30,
        })
        .unwrap();
    assert_eq!(sound(&editor), Some((0, 60, 2_000_000)));

    editor
        .apply(Operation::DeleteClip { video_id, clip_id })
        .unwrap();
    assert_eq!(sound(&editor), None);
    editor.undo(video_id);
    assert_eq!(sound(&editor), Some((0, 60, 2_000_000)));
}

// A copy of a clip sounds like the original.
// GIVEN two clips of 90 frames, the sound of the first detached, quieter and faded
// WHEN the clip is duplicated, and when it is copied and pasted at the end
// THEN each copy is muted and has a sound of its own at the same place against it, with the same
// volume and fade
// AND one undo takes a copy and its sound back
#[test]
fn a_copied_clip_takes_its_detached_sound() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    editor
        .apply(Operation::DetachSound {
            video_id,
            clip_id,
            music_id: MusicId::new(),
        })
        .unwrap();
    let sound = MusicClip {
        volume_percent: 40,
        fade_in: 15,
        ..editor.project().videos[0].music[0].clone()
    };
    editor
        .apply(Operation::UpdateMusic {
            video_id,
            music: sound,
        })
        .unwrap();
    let sounds = |editor: &Editor| {
        let video = &editor.project().videos[0];
        let mut sounds: Vec<_> = video
            .music
            .iter()
            .map(|music| {
                let clip = video.placed_clip(music.anchor_clip_id.unwrap()).unwrap();
                assert!(clip.clip.is_muted);
                (music.start, clip.start, music.volume_percent, music.fade_in)
            })
            .collect();
        sounds.sort_unstable();
        sounds
    };
    let (duplicate, _) = editor.project().videos[0]
        .duplicate(&[Item::Clip(clip_id)])
        .unwrap();

    editor.apply(duplicate).unwrap();
    assert_eq!(sounds(&editor), [(0, 0, 40, 15), (90, 90, 40, 15)]);
    editor.undo(video_id);
    assert_eq!(sounds(&editor), [(0, 0, 40, 15)]);

    let video = &editor.project().videos[0];
    let (paste, _) = video.paste(&video.copy(&[Item::Clip(clip_id)]), 180);
    editor.apply(paste).unwrap();
    assert_eq!(sounds(&editor), [(0, 0, 40, 15), (180, 180, 40, 15)]);
}

// Detaching from a silent main track does not let the sound be heard.
// GIVEN a muted main track
// WHEN a clip's sound is detached
// THEN its new track is muted too, and one undo takes both back
#[test]
fn detached_sound_of_a_muted_track_stays_silent() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let is_muted = |editor: &Editor| {
        editor.project().videos[0]
            .tracks
            .get(TrackKind::Music, 0)
            .is_muted
    };
    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Main,
            index: 0,
            track: Track {
                is_muted: true,
                ..Track::default()
            },
        })
        .unwrap();

    editor
        .apply(Operation::DetachSound {
            video_id,
            clip_id,
            music_id: MusicId::new(),
        })
        .unwrap();
    assert!(is_muted(&editor));

    editor.undo(video_id);
    assert!(!is_muted(&editor));
}

// A locked sound track holds the sound and so the clip it travels with.
// GIVEN detached sound on a track that is then locked
// WHEN its clip is deleted
// THEN the change is refused and nothing moves
#[test]
fn a_locked_track_holds_a_sound_and_its_clip() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let clip_id = editor.project().videos[0].clips[1].clip_id;
    editor
        .apply(Operation::DetachSound {
            video_id,
            clip_id,
            music_id: MusicId::new(),
        })
        .unwrap();
    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Music,
            index: 0,
            track: Track {
                is_locked: true,
                ..Track::default()
            },
        })
        .unwrap();
    let before = editor.project().clone();

    let refused = editor.apply(Operation::DeleteClip { video_id, clip_id });

    assert!(matches!(refused, Err(OperationError::LockedTrack(..))));
    assert_eq!(editor.project(), &before);
}

// A cut inside a fade does not make the volume jump.
// GIVEN a clip of 90 frames and its detached sound with a fade in of 30 frames and one out of 40
// WHEN the clip is split at frame 60 and then at frame 10
// THEN the fade in ends at the first cut, the fade out starts at the last one, and the middle
// piece has none, for the clip and for the sound
#[test]
fn a_cut_inside_a_fade_does_not_make_the_volume_jump() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let split = |at| Operation::SplitClip {
        video_id,
        clip_id,
        at,
    };
    let steps = [
        Operation::SetFade {
            video_id,
            item: SoundItem::ClipId(clip_id),
            fade_in: 30,
            fade_out: 40,
        },
        Operation::DetachSound {
            video_id,
            clip_id,
            music_id: MusicId::new(),
        },
        split(60),
        split(10),
    ];
    for step in steps {
        editor.apply(step).unwrap();
    }

    let video = &editor.project().videos[0];
    let clips = video.clips.iter();
    let clip_fades: Vec<_> = clips.map(|clip| (clip.fade_in, clip.fade_out)).collect();
    let mut sounds: Vec<_> = video.music.iter().collect();
    sounds.sort_by_key(|sound| sound.start);
    let sounds = sounds.into_iter();
    let sound_fades: Vec<_> = sounds
        .map(|sound| (sound.fade_in, sound.fade_out))
        .collect();
    assert_eq!(clip_fades, [(10, 0), (0, 0), (0, 30)]);
    assert_eq!(sound_fades, clip_fades);
}

// A cut through a sound on a locked track is refused.
// GIVEN detached sound on a track that is then locked
// WHEN its clip is split
// THEN the split is refused and nothing changes
#[test]
fn a_split_through_a_sound_on_a_locked_track_is_refused() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    editor
        .apply(Operation::DetachSound {
            video_id,
            clip_id,
            music_id: MusicId::new(),
        })
        .unwrap();
    editor
        .apply(Operation::SetTrack {
            video_id,
            kind: TrackKind::Music,
            index: 0,
            track: Track {
                is_locked: true,
                ..Track::default()
            },
        })
        .unwrap();
    let before = editor.project().clone();

    let refused = editor.apply(Operation::SplitClip {
        video_id,
        clip_id,
        at: 30,
    });

    assert_eq!(
        refused,
        Err(OperationError::LockedTrack(TrackKind::Music, 0))
    );
    assert_eq!(editor.project(), &before);
}

// GIVEN two clips on the main track
// WHEN they are put on one screen
// THEN each takes its half under what was on top, the longer one's rest plays alone, and one undo
// restores all of it
#[test]
fn two_clips_share_one_screen_in_one_step() {
    for lengths in [[90, 60], [60, 90]] {
        let (mut editor, video_id) = project_with_clips(&lengths);
        let media_id = editor.project().videos[0].clips[0].media_id;
        let sticker = Overlay::new(media_id, 0, 30, false);
        let sticker_id = sticker.overlay_id;
        editor
            .apply(Operation::AddOverlay {
                video_id,
                overlay: sticker,
            })
            .unwrap();
        let before = editor.project().clone();
        let clips = &editor.project().videos[0].clips;
        let picked = [clips[1].clip_id, clips[0].clip_id];

        let split = split_screen(editor.project(), video_id, picked, Split::Stacked).unwrap();
        editor.apply(split).unwrap();

        let video = &editor.project().videos[0];
        assert_eq!(durations(&editor), [60, 30]);
        let below = video.clips[0].placement.unwrap();
        assert_eq!((below.center_x, below.center_y), (Some(500), Some(250)));
        assert_eq!(video.clips[1].placement, None);
        let [half, top] = &video.overlays[..] else {
            panic!("expected the half and the sticker");
        };
        assert_eq!((half.start, half.duration), (0, 60));
        assert_eq!((half.center_x, half.center_y), (500, 750));
        assert_eq!(top.overlay_id, sticker_id);
        editor.undo(video_id);
        assert_eq!(editor.project(), &before);
    }
}

// A cut leaves each part of a clip in its place of the camera's move.
// GIVEN a clip with each kind of camera move, the shake both even and on beats
// WHEN it is split twice
// THEN every frame is posed as before the cuts
#[test]
fn split_does_not_restart_the_camera_move() {
    let kinds = [
        CameraKind::ZoomIn,
        CameraKind::ZoomOut,
        CameraKind::Pan,
        CameraKind::Shake,
    ];
    let cameras = kinds
        .map(|kind| Camera::new(kind, 80))
        .into_iter()
        .chain([Camera {
            shakes: vec![5, 40, 70],
            ..Camera::new(CameraKind::Shake, 80)
        }]);
    for camera in cameras {
        let (mut editor, video_id) = project_with_clips(&[90]);
        let clip_id = editor.project().videos[0].clips[0].clip_id;
        editor
            .apply(Operation::SetClipCamera {
                video_id,
                clip_id,
                camera: Some(camera.clone()),
            })
            .unwrap();
        let poses = |editor: &Editor| -> Vec<Pose> {
            let video = &editor.project().videos[0];
            video
                .clips
                .iter()
                .flat_map(|clip| (0..clip.duration).map(|at| clip.pose_at(at, video.frame_rate)))
                .collect()
        };
        let whole = poses(&editor);

        for at in [30, 25] {
            let last = editor.project().videos[0].clips.last().unwrap().clip_id;
            editor
                .apply(Operation::SplitClip {
                    video_id,
                    clip_id: last,
                    at,
                })
                .unwrap();
        }

        assert_eq!(poses(&editor), whole, "{camera:?}");
    }
}

// A removed file is listed again as soon as a video uses it.
// GIVEN a video with one clip, deleted, and its file then removed from the project
// WHEN the delete is undone
// THEN the file is listed again
// AND it was not listed before the undo
#[test]
fn undo_brings_a_removed_file_back() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    let media_id = editor.project().media[0].media_id;
    editor
        .apply(Operation::DeleteClip { video_id, clip_id })
        .unwrap();
    editor
        .apply(Operation::SetMediaRemoved {
            media_id,
            is_removed: true,
        })
        .unwrap();
    assert_eq!(editor.project().listed_media().count(), 0);

    editor.undo(video_id);

    assert_eq!(editor.project().listed_media().count(), 1);
}

// A lone video that carries the project's name is renamed with the project.
// GIVEN a project with its one video of the same name, split once
// WHEN the project is renamed "Sea" and the split is undone
// THEN the project and the video are named "Sea"
#[test]
fn a_lone_video_takes_the_new_project_name() {
    let (mut editor, video_id) = project_with_clips(&[30]);
    let clip_id = editor.project().videos[0].clips[0].clip_id;
    editor
        .apply(Operation::SplitClip {
            video_id,
            clip_id,
            at: 10,
        })
        .unwrap();

    editor.rename_project("Sea".to_owned());
    editor.undo(video_id);

    assert_eq!(editor.project().name, "Sea");
    assert_eq!(editor.project().videos[0].name, "Sea");
}

// A sticker is drawn from its own fields and only ever sits on the sticker canvas.
// GIVEN a project with a video and the sticker canvas
// WHEN a sticker is put on the canvas, on the video, and the canvas is used as a clip
// THEN only the first is taken
#[test]
fn a_sticker_sits_only_on_the_canvas() {
    let (mut editor, video_id) = project_with_clips(&[30]);
    let film_id = editor.project().videos[0].clips[0].media_id;
    let canvas = Media::sticker_canvas();
    let canvas_id = canvas.media_id;
    editor.apply(Operation::AddMedia { media: canvas }).unwrap();
    let sticker = |media_id| Overlay {
        sticker: Some(Sticker {
            kind: StickerKind::Check,
            color: StickerKind::Check.color(),
            thickness: 6,
            has_shadow: true,
            appearance: StickerAppearance::Drawn,
            appear_frames: 15,
        }),
        ..Overlay::new(media_id, 0, 30, false)
    };

    editor
        .apply(Operation::AddOverlay {
            video_id,
            overlay: sticker(canvas_id),
        })
        .unwrap();
    let on_film = editor.apply(Operation::AddOverlay {
        video_id,
        overlay: sticker(film_id),
    });
    let as_clip = editor.apply(Operation::InsertClip {
        video_id,
        index: 0,
        clip: Clip::new(canvas_id, 0, 30),
    });

    assert_eq!(on_film, Err(OperationError::WrongMediaKind));
    assert_eq!(as_clip, Err(OperationError::WrongMediaKind));
}

// GIVEN a caption with sound times
// WHEN a word is typed into it and erased again in one run of typing
// THEN its words and their times are the ones from before
#[test]
fn a_caption_typed_and_erased_again_keeps_its_words() {
    let (mut editor, video_id) = project_with_clips(&[90]);
    let word = |start, text: &str| CaptionWord {
        start,
        duration: 5,
        text: text.into(),
        is_key: false,
    };
    let spoken = vec![word(0, "grind"), word(5, "fresh")];
    let caption = Caption {
        caption_id: CaptionId::new(),
        start: 5,
        duration: 10,
        text: "grind fresh".into(),
        look: None,
        style: None,
        words: spoken.clone(),
        anchor_music_id: None,
    };
    editor
        .apply(Operation::AddCaption { video_id, caption })
        .unwrap();
    // As the text field does it: the caption of this moment with the new text.
    let typed = |editor: &Editor, text: &str| Operation::UpdateCaption {
        video_id,
        caption: Caption {
            text: text.into(),
            ..editor.project().videos[0].captions[0].clone()
        },
    };

    editor.apply(typed(&editor, "grind it fresh")).unwrap();
    editor.replace_last(typed(&editor, "grind fresh")).unwrap();

    assert_eq!(editor.project().videos[0].captions[0].words, spoken);
}

// A copy that ends while a text is typed keeps what it added.
// GIVEN a caption with one edit of its text
// WHEN an overlay is added and the typing goes on
// THEN the overlay stays
// AND one undo takes back the later text and keeps the overlay
#[test]
fn an_overlay_added_while_text_is_typed_stays() {
    let (mut editor, video_id) = project_with_clips(&[30]);
    add_caption(&mut editor, video_id, 5);
    let typed = |editor: &Editor, text: &str| Operation::UpdateCaption {
        video_id,
        caption: Caption {
            text: text.into(),
            ..editor.project().videos[0].captions[0].clone()
        },
    };
    editor.apply(typed(&editor, "gr")).unwrap();
    let media_id = editor.project().media[0].media_id;
    let overlay = Overlay::new(media_id, 0, 10, false);
    editor
        .apply(Operation::AddOverlay { video_id, overlay })
        .unwrap();

    editor.replace_last(typed(&editor, "grind")).unwrap();

    assert_eq!(editor.project().videos[0].overlays.len(), 1);
    editor.undo(video_id);
    let video = &editor.project().videos[0];
    assert_eq!(
        (video.captions[0].text.as_str(), video.overlays.len()),
        ("gr", 1)
    );
}

// Muted speech never leaves the computer with the range.
// GIVEN a clip
// WHEN it or the main track is muted
// THEN the range a model gets is not heard, and the copy of it is not muted
#[test]
fn a_muted_range_goes_to_a_model_without_its_sound() {
    let (editor, video_id) = project_with_clips(&[30, 30]);
    let mut project = Project::clone(editor.project());
    let is_heard = |project: &Project| {
        let clip = &project.videos[0].clips[1];
        sent_range(project, video_id, clip).unwrap().is_heard
    };
    assert!(is_heard(&project));

    project.videos[0].clips[1].is_muted = true;
    assert!(!is_heard(&project));
    let range = sent_range(&project, video_id, &project.videos[0].clips[1]).unwrap();
    assert_eq!(range.project.videos[0].clips.len(), 1);
    assert!(!range.project.videos[0].clips[0].is_muted);

    project.videos[0].clips[1].is_muted = false;
    project.videos[0].tracks.main.is_muted = true;
    assert!(!is_heard(&project));
}

// A part of muted footage stays muted, however the range is asked for.
// GIVEN two clips of one media, the second one muted and later in the source
// WHEN a part of it, or a range over both, goes to a model
// THEN it is not heard
// AND a range that only the first clip shows is heard
#[test]
fn a_range_over_muted_footage_is_not_heard() {
    let (editor, video_id) = project_with_clips(&[30, 30]);
    let mut project = Project::clone(editor.project());
    let media_id = project.videos[0].clips[0].media_id;
    project.videos[0].clips[1].source_start = 5_000_000;
    project.videos[0].clips[1].is_muted = true;
    let is_heard = |start, frames| {
        let range = Clip::new(media_id, start, frames);
        sent_range(&project, video_id, &range).unwrap().is_heard
    };

    assert!(!is_heard(5_200_000, 10));
    assert!(!is_heard(1_000_000, 150));
    assert!(is_heard(1_000_000, 30));
}

// A project opens on the video the person had last, or on the first when that one is gone.
// GIVEN a project with a second video
// WHEN the second video is asked for
// THEN the second video is shown
// AND for a video that the project no longer has, the first one is shown
#[test]
fn the_last_video_is_opened_and_the_first_when_it_is_gone() {
    let (mut editor, first_id) = project_with_clips(&[30]);
    let video = Video::vertical("Second".to_owned());
    let second_id = video.video_id;
    editor
        .apply(Operation::AddVideo {
            video: Box::new(video),
            after: None,
        })
        .unwrap();
    let opened = editor.project().video_or_first(Some(second_id));
    assert_eq!(opened.video_id, second_id);

    let opened = editor.project().video_or_first(Some(VideoId::new()));
    assert_eq!(opened.video_id, first_id);
}

// Going back to the original brings back what the shorter version cut.
// GIVEN two clips of 90 frames with music under both, a caption with words, a title that runs
//       over the cut and one that lies wholly in the lost part
// WHEN the first clip takes a result of 75 frames and then the original again
// THEN clips, captions, titles and music are as before
#[test]
fn going_back_to_the_original_restores_what_the_shorter_version_cut() {
    let (mut editor, video_id, original, shorter) = project_with_a_shorter_variant();
    let before = editor.project().videos[0].clone();

    for new in [shorter, original.clone()] {
        let operations = swap_clip(editor.project(), video_id, original.clip_id, new).unwrap();
        editor.apply(Operation::Batch { operations }).unwrap();
    }

    let video = &editor.project().videos[0];
    assert_eq!(video.clips, before.clips);
    assert_eq!(video.captions, before.captions);
    assert_eq!(video.titles, before.titles);
    assert_eq!(video.music, before.music);
}

// What the person changed after the swap stays theirs.
// GIVEN the shorter result on the clip, and a new text for the title that was cut
// WHEN the clip takes the original again
// THEN that title keeps the new text and the caption is as before
#[test]
fn going_back_keeps_a_hand_edit_made_after_the_swap() {
    let (mut editor, video_id, original, shorter) = project_with_a_shorter_variant();
    let before = editor.project().videos[0].clone();
    let operations = swap_clip(editor.project(), video_id, original.clip_id, shorter).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();
    let title = Title {
        text: "Tea".into(),
        ..editor.project().videos[0].titles[0].clone()
    };
    editor
        .apply(Operation::UpdateTitle { video_id, title })
        .unwrap();

    let operations = swap_clip(
        editor.project(),
        video_id,
        original.clip_id,
        original.clone(),
    )
    .unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let video = &editor.project().videos[0];
    assert_eq!(video.titles[0].text, "Tea");
    assert_eq!(video.captions, before.captions);
}

// A caption that the cut moved comes back with its words where they were.
// GIVEN a caption from frame 85 to 105 with a word at frame 90, over the end of the first clip
// WHEN the clip takes a result of 75 frames and then the original again
// THEN the caption and its word are as before
#[test]
fn going_back_puts_the_words_of_a_moved_caption_where_they_were() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let original = editor.project().videos[0].clips[0].clone();
    let caption = Caption {
        caption_id: CaptionId::new(),
        start: 85,
        duration: 20,
        text: "coffee".into(),
        look: None,
        style: None,
        words: vec![CaptionWord {
            start: 5,
            duration: 10,
            text: "coffee".into(),
            is_key: false,
        }],
        anchor_music_id: None,
    };
    editor
        .apply(Operation::AddCaption { video_id, caption })
        .unwrap();
    let shorter = remember_result(&mut editor, video_id, &original, 75);
    let before = editor.project().videos[0].captions.clone();

    for new in [shorter, original.clone()] {
        let operations = swap_clip(editor.project(), video_id, original.clip_id, new).unwrap();
        editor.apply(Operation::Batch { operations }).unwrap();
    }

    assert_eq!(editor.project().videos[0].captions, before);
}

// A clip cut since the swap keeps its length, so no footage shows twice.
// GIVEN the shorter result on the first clip, split at frame 30
// WHEN the first piece takes the original again
// THEN the clips keep their lengths and the captions and titles stay as they are
#[test]
fn going_back_after_a_split_keeps_the_length_of_the_piece() {
    let (mut editor, video_id, original, shorter) = project_with_a_shorter_variant();
    let operations = swap_clip(editor.project(), video_id, original.clip_id, shorter).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();
    editor
        .apply(Operation::SplitClip {
            video_id,
            clip_id: original.clip_id,
            at: 30,
        })
        .unwrap();
    let before = editor.project().videos[0].clone();

    let operations = swap_clip(
        editor.project(),
        video_id,
        original.clip_id,
        original.clone(),
    )
    .unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let video = &editor.project().videos[0];
    assert_eq!(durations(&editor), [30, 45, 90]);
    assert_eq!(video.captions, before.captions);
    assert_eq!(video.titles, before.titles);
}

// A head trimmed off a result stays trimmed when the clip takes the original again.
// GIVEN the shorter result on the first clip, with 15 frames trimmed off its start
// WHEN the clip takes the original again
// THEN it shows the original from 15 frames later, and keeps its 60 frames
#[test]
fn going_back_after_a_head_trim_starts_as_much_later() {
    let (mut editor, video_id, original, shorter) = project_with_a_shorter_variant();
    let operations = swap_clip(editor.project(), video_id, original.clip_id, shorter).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();
    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id: original.clip_id,
            edge: Edge::Start,
            by: 15,
        })
        .unwrap();

    let operations = swap_clip(
        editor.project(),
        video_id,
        original.clip_id,
        original.clone(),
    )
    .unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let clip = &editor.project().videos[0].clips[0];
    assert_eq!(
        (clip.source_start, clip.duration),
        (original.source_start + 500_000, 60)
    );
}

// Extending a trimmed result leaves it as it is, with a plain cut before the new part.
// GIVEN the shorter result on the first clip, with 15 frames trimmed off its start
// WHEN the clip is put in its own place without fade and transition, as an extension does
// THEN it is exactly that clip
#[test]
fn an_extension_does_not_trim_a_trimmed_result_again() {
    let (mut editor, video_id, original, shorter) = project_with_a_shorter_variant();
    let operations = swap_clip(editor.project(), video_id, original.clip_id, shorter).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();
    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id: original.clip_id,
            edge: Edge::Start,
            by: 15,
        })
        .unwrap();
    let clip = Clip {
        fade_out: 0,
        transition: None,
        ..editor.project().videos[0].clips[0].clone()
    };

    let operations =
        place_result(editor.project(), video_id, original.clip_id, clip.clone()).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    assert_eq!(editor.project().videos[0].clips[0], clip);
}

// Music that stays does not change its track for a sound that only passes by.
// GIVEN two clips of 90 frames, and music from 0 to 60 and from 60 to 180 on one track
// WHEN the first clip is swapped for one of 45 frames
// THEN both pieces stay on that track, the second ending with the video
#[test]
fn a_much_shorter_swapped_clip_keeps_music_on_its_track() {
    let (mut editor, video_id) = project_with_two_pieces_of_music();
    let old = editor.project().videos[0].clips[0].clone();
    let new = Clip {
        duration: 45,
        ..old.clone()
    };

    let operations = swap_clip(editor.project(), video_id, old.clip_id, new).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let places: Vec<_> = editor.project().videos[0]
        .music
        .iter()
        .map(|music| (music.start, music.duration, music.track))
        .collect();
    assert_eq!(places, [(0, 60, 0), (60, 75, 0)]);
}

// What comes back goes under what lay above it.
// GIVEN an overlay in the lost part, one above it at the start, and one added after the swap
// WHEN the clip takes the original again
// THEN they lie in that order
#[test]
fn going_back_puts_an_overlay_back_under_what_lay_above_it() {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let media_id = editor.project().media[0].media_id;
    let original = editor.project().videos[0].clips[0].clone();
    let [under, above, added] = [(76, 8), (0, 60), (0, 30)]
        .map(|(start, duration)| Overlay::new(media_id, start, duration, false));
    for overlay in [under.clone(), above.clone()] {
        editor
            .apply(Operation::AddOverlay { video_id, overlay })
            .unwrap();
    }
    let shorter = remember_result(&mut editor, video_id, &original, 75);
    let operations = swap_clip(editor.project(), video_id, original.clip_id, shorter).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();
    editor
        .apply(Operation::AddOverlay {
            video_id,
            overlay: added.clone(),
        })
        .unwrap();

    let operations = swap_clip(
        editor.project(),
        video_id,
        original.clip_id,
        original.clone(),
    )
    .unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();

    let order: Vec<_> = editor.project().videos[0]
        .overlays
        .iter()
        .map(|overlay| overlay.overlay_id)
        .collect();
    assert_eq!(
        order,
        [under.overlay_id, above.overlay_id, added.overlay_id]
    );
}

// Another result may be as long as the original, unless the person trimmed the clip.
// GIVEN a clip of 90 frames that shows the whole of a result of 75
// WHEN the length another result may take is asked for, before and after a trim of 5 frames
// THEN it is 90 frames, then the 70 the clip has
#[test]
fn another_result_may_be_as_long_as_the_original() {
    let (mut editor, video_id, original, shorter) = project_with_a_shorter_variant();
    let operations = swap_clip(editor.project(), video_id, original.clip_id, shorter).unwrap();
    editor.apply(Operation::Batch { operations }).unwrap();
    let ceiling = |editor: &Editor| {
        let clip = &editor.project().videos[0].clips[0];
        version_ceiling(editor.project(), video_id, clip)
    };
    assert_eq!(ceiling(&editor), 90);

    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id: original.clip_id,
            edge: Edge::End,
            by: -5,
        })
        .unwrap();

    assert_eq!(ceiling(&editor), 70);
}

/// Remembers a result of the clip as long as its file, and gives the clip made from it.
fn remember_result(editor: &mut Editor, video_id: VideoId, original: &Clip, frames: i64) -> Clip {
    let result = Media {
        media_id: MediaId::new(),
        duration: TimeBase::MICROS.ticks_of_frames(frames, FrameRate::THIRTY, 100),
        ..editor.project().media[0].clone()
    };
    let variant = GeneratedVariant {
        media_id: result.media_id,
        original: original.clone(),
        is_extension: false,
        layers: Default::default(),
    };
    let shorter = Clip {
        media_id: result.media_id,
        source_start: 0,
        duration: frames,
        ..original.clone()
    };
    for operation in [
        Operation::AddMedia { media: result },
        Operation::RememberVariant {
            video_id,
            variant: Box::new(variant),
        },
    ] {
        editor.apply(operation).unwrap();
    }

    shorter
}

/// Returns the clip that was sent and the shorter clip made from its result.
fn project_with_a_shorter_variant() -> (Editor, VideoId, Clip, Clip) {
    let (mut editor, video_id) = project_with_clips(&[90, 90]);
    let recorded = editor.project().media[0].clone();
    let original = editor.project().videos[0].clips[0].clone();
    let word = |start, text: &str| CaptionWord {
        start,
        duration: 10,
        text: text.into(),
        is_key: false,
    };
    let caption = Caption {
        caption_id: CaptionId::new(),
        start: 60,
        duration: 45,
        text: "Fresh coffee".into(),
        look: None,
        style: None,
        words: vec![word(0, "Fresh"), word(30, "coffee")],
        anchor_music_id: None,
    };
    let title = |start, duration| Title {
        title_id: TitleId::new(),
        start,
        duration,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: TextAnimation::default(),
    };
    let music = MusicClip {
        music_id: MusicId::new(),
        media_id: recorded.media_id,
        start: 0,
        duration: 180,
        source_start: 0,
        volume_percent: 80,
        fade_in: 0,
        fade_out: 0,
        track: 0,
        is_ducked: false,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    };
    for operation in [
        Operation::AddCaption { video_id, caption },
        Operation::AddTitle {
            video_id,
            title: title(85, 15),
        },
        Operation::AddTitle {
            video_id,
            title: title(76, 8),
        },
        Operation::AddMusic { video_id, music },
    ] {
        editor.apply(operation).unwrap();
    }
    let shorter = remember_result(&mut editor, video_id, &original, 75);

    (editor, video_id, original, shorter)
}
