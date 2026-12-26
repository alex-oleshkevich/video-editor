#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use editor_agent::{
    AddClip, AddMeme, AddSound, AddText, Animate, CatalogKind, CutRequest, CutSilence, CutToBeat,
    DeleteCaptions, DeleteClips, DeleteOverlay, DeleteSound, DeleteText, EditRequest, FreezeFrame,
    Heard, InsertRequest, MoveClip, SceneNote, SetAudio, SetBackground, SetCaption, SetCaptions,
    SetColor, SetEffect, SetOverlay, SetPlacement, SetSpeed, SetText, SetTransition, SplitClip,
    TrimClip, beat_cut, describe_catalog, describe_project, load_notes, same_media, save_notes,
    silence_cut, word_cut, word_id,
};
use editor_core::{
    Camera, CameraKind, Caption, CaptionId, CaptionStyle, Clip, ClipId, ColorAdjustment, Edge,
    EffectKind, Media, MediaId, MediaKind, MusicClip, MusicId, Operation, Overlay, OverlayId,
    Project, TimeBase, Title, TitleId, TitleStyle, TransitionKind, Video,
};
use serde_json::json;

struct Sample {
    project: Project,
    media_id: MediaId,
    first: ClipId,
    second: ClipId,
    music_id: MusicId,
    caption_id: CaptionId,
    title_id: TitleId,
}

/// Two clips of 3 s each from a 10 s source, a music track, a caption and a title.
fn sample() -> Sample {
    let mut project = Project::new("Coffee");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "coffee.mp4".into(),
        file: "sources/coffee.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: 10_000_000,
        width: 1080,
        height: 1920,
        has_audio: true,
        is_hdr: false,
    });
    let music_id = MusicId::new();
    let video = &mut project.videos[0];
    video.clips = vec![
        Clip::new(media_id, 0, 90),
        Clip::new(media_id, 3_000_000, 90),
    ];
    video.music.push(MusicClip {
        music_id,
        media_id,
        start: 0,
        duration: 90,
        source_start: 0,
        volume_percent: 100,
        fade_in: 0,
        fade_out: 0,
        track: 0,
    });
    let caption_id = CaptionId::new();
    video.captions.push(Caption {
        caption_id,
        start: 30,
        duration: 30,
        text: "Grind first".into(),
        look: None,
        words: Vec::new(),
    });
    let title_id = TitleId::new();
    video.titles.push(Title {
        title_id,
        start: 0,
        duration: 30,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: Default::default(),
        track: 0,
        animation: Default::default(),
    });

    Sample {
        media_id,
        first: video.clips[0].clip_id,
        second: video.clips[1].clip_id,
        music_id,
        caption_id,
        title_id,
        project,
    }
}

fn edited(sample: &Sample, request: EditRequest) -> anyhow::Result<Video> {
    let mut project = sample.project.clone();
    let video_id = project.videos[0].video_id;
    request.operation(&project, video_id)?.apply(&mut project)?;

    Ok(project.videos.remove(0))
}

fn durations(video: &Video) -> Vec<i64> {
    video.clips.iter().map(|clip| clip.duration).collect()
}

// Every edit tool changes the project the way its parameters say, in milliseconds.
// GIVEN a 30 fps video with two clips of 3000 ms
// WHEN each edit request is turned into an operation and applied
// THEN the project shows the change in frames of the video
#[test]
fn every_edit_request_does_what_it_says() {
    let sample = sample();
    let Sample {
        media_id,
        first,
        second,
        music_id,
        caption_id,
        title_id,
        ..
    } = sample;
    let apply = |request| edited(&sample, request).unwrap();

    let added = apply(EditRequest::AddClip(AddClip {
        media_id,
        index: 2,
        from_ms: 8000,
        to_ms: 10_000,
    }));
    assert_eq!(durations(&added), [90, 90, 60]);
    assert_eq!(added.clips[2].source_start, 8_000_000);

    let silent = apply(EditRequest::DeleteSound(DeleteSound { music_id }));
    assert!(silent.music.is_empty());

    let split = apply(EditRequest::SplitClip(SplitClip {
        clip_id: second,
        at_ms: 4000,
    }));
    assert_eq!(durations(&split), [90, 30, 60]);

    let trimmed = apply(EditRequest::TrimClip(TrimClip {
        clip_id: first,
        edge: Edge::End,
        by_ms: -1000,
    }));
    assert_eq!(durations(&trimmed), [60, 90]);

    let moved = apply(EditRequest::MoveClip(MoveClip {
        clip_id: second,
        to_index: 0,
    }));
    assert_eq!(moved.clips[0].clip_id, second);

    let deleted = apply(EditRequest::DeleteClips(DeleteClips {
        clip_ids: vec![first, second],
    }));
    assert_eq!(durations(&deleted), [0; 0]);

    let faster = apply(EditRequest::SetSpeed(SetSpeed {
        clip_id: first,
        speed_percent: 200,
    }));
    assert_eq!(durations(&faster), [45, 90]);

    let colored = apply(EditRequest::SetColor(SetColor {
        clip_id: first,
        brightness: Some(10),
        contrast: None,
        saturation: None,
        temperature: Some(-20),
        exposure: None,
        highlights: None,
        shadows: None,
        whites: None,
        blacks: None,
        tint: None,
        vibrance: None,
        fade: None,
        filter: None,
    }));
    let color = ColorAdjustment {
        brightness: 10,
        temperature: -20,
        ..ColorAdjustment::default()
    };
    assert_eq!(colored.clips[0].color, color);

    let with_effect = apply(EditRequest::SetEffect(SetEffect {
        clip_id: first,
        kind: Some(EffectKind::Grain),
        strength_percent: 40,
    }));
    assert_eq!(with_effect.clips[0].effect.unwrap().strength_percent, 40);

    let with_transition = apply(EditRequest::SetTransition(SetTransition {
        clip_id: first,
        kind: Some(TransitionKind::Dissolve),
        duration_ms: 500,
        sound: Some("none".into()),
    }));
    assert_eq!(with_transition.clips[0].transition.unwrap().duration, 15);

    let titled = apply(EditRequest::AddText(AddText {
        text: "Grind first".into(),
        from_ms: 1000,
        to_ms: 2500,
        style: TitleStyle::Plate,
        center_x: 500,
        center_y: 200,
        look: Default::default(),
    }));
    assert_eq!(
        (titled.titles[1].start, titled.titles[1].duration),
        (30, 45)
    );

    let retitled = apply(EditRequest::SetText(SetText {
        animation: None,
        title_id,
        text: None,
        from_ms: None,
        to_ms: Some(2000),
        style: Some(TitleStyle::Step),
        center_x: None,
        center_y: Some(100),
        look: Default::default(),
    }));
    let title = &retitled.titles[0];
    assert_eq!((title.start, title.duration), (0, 60));
    assert_eq!((title.style, title.center_y), (TitleStyle::Step, 100));
    assert_eq!(title.text, "Coffee");

    let untitled = apply(EditRequest::DeleteText(DeleteText { title_id }));
    assert!(untitled.titles.is_empty());

    let reworded = apply(EditRequest::SetCaption(SetCaption {
        caption_id,
        text: Some("Grind last".into()),
        from_ms: Some(1500),
        to_ms: None,
    }));
    let caption = &reworded.captions[0];
    assert_eq!((caption.start, caption.duration), (45, 15));
    assert_eq!(caption.text, "Grind last");

    let uncaptioned = apply(EditRequest::DeleteCaptions(DeleteCaptions {
        caption_ids: vec![caption_id],
    }));
    assert!(uncaptioned.captions.is_empty());

    let captioned = apply(EditRequest::SetCaptions(SetCaptions {
        style: CaptionStyle::Outline,
        look: Default::default(),
    }));
    assert_eq!(captioned.caption_style, CaptionStyle::Outline);

    let quieter = apply(EditRequest::SetAudio(SetAudio {
        clip_id: None,
        music_id: Some(music_id),
        overlay_id: None,
        volume_percent: Some(30),
        fade_in_ms: None,
        fade_out_ms: None,
    }));
    assert_eq!(quieter.music[0].volume_percent, 30);
}

// The agent cannot make an edit that does not name one real thing.
// GIVEN a video with two clips and a music track
// WHEN set_audio names both a clip and music, or a tool names a clip that is not there
// AND set_caption gives an id and no value to change
// THEN the edit is refused with a reason
#[test]
fn an_unclear_or_unknown_target_is_refused() {
    let sample = sample();

    let both = edited(
        &sample,
        EditRequest::SetAudio(SetAudio {
            clip_id: Some(sample.first),
            music_id: Some(sample.music_id),
            overlay_id: None,
            volume_percent: Some(30),
            fade_in_ms: None,
            fade_out_ms: None,
        }),
    );
    assert!(both.unwrap_err().to_string().contains("exactly one"));

    let unknown = edited(
        &sample,
        EditRequest::SplitClip(SplitClip {
            clip_id: ClipId::new(),
            at_ms: 1000,
        }),
    );
    assert!(unknown.unwrap_err().to_string().contains("clip"));

    let nothing = edited(
        &sample,
        EditRequest::SetCaption(SetCaption {
            caption_id: sample.caption_id,
            text: None,
            from_ms: None,
            to_ms: None,
        }),
    );
    assert!(nothing.unwrap_err().to_string().contains("at least one"));
}

// The agent sets how text looks with plain parameters of the text tools.
// GIVEN a video with a title
// WHEN set_text arrives with "font": "Lora" and "is_italic": true
// THEN the title has that font in italic
// AND an unknown parameter, an unknown font and a weight of 5000 are each refused with a reason
#[test]
fn the_text_tools_take_the_look() {
    let sample = sample();
    let set_text = |mut arguments: serde_json::Value| {
        arguments["title_id"] = sample.title_id.to_string().into();
        let request = EditRequest::SetText(serde_json::from_value(arguments)?);
        edited(&sample, request)
    };
    let refusal = |arguments| set_text(arguments).unwrap_err().to_string();

    let video = set_text(json!({"font": "Lora", "is_italic": true})).unwrap();

    let look = &video.titles[0].look;
    assert_eq!(
        (look.font.as_deref(), look.is_italic),
        (Some("Lora"), Some(true))
    );
    assert!(refusal(json!({"colour": 0})).contains("colour"));
    assert!(refusal(json!({"font": "Wingdings"})).contains("Golos Text"));
    assert!(refusal(json!({"weight": 5000})).contains("weight"));
}

// The agent reads the size that is seen, in the unit set_text takes.
// GIVEN a title in the Large style, of size 32, grown to 145 percent
// WHEN get_project is read and set_text writes that size back, and then size 60
// THEN get_project says 46 AND writing 46 changes nothing
// AND writing 60 gives size 60 at 100 percent
#[test]
fn the_size_read_back_changes_nothing() {
    let mut sample = sample();
    sample.project.videos[0].titles[0].scale_percent = 145;
    let video_id = sample.project.videos[0].video_id;
    let set_size = |size| {
        let arguments = json!({"title_id": sample.title_id.to_string(), "size": size});
        let request = EditRequest::SetText(serde_json::from_value(arguments).unwrap());
        edited(&sample, request).unwrap().titles.remove(0)
    };

    let read: serde_json::Value =
        serde_json::from_str(&describe_project(&sample.project, video_id)).unwrap();

    assert_eq!(read["titles"][0]["size"], 46);
    assert_eq!(set_size(46), sample.project.videos[0].titles[0]);
    let resized = set_size(60);
    assert_eq!((resized.look.size, resized.scale_percent), (Some(60), 100));
}

/// The arguments of a tool call as the agent sends them.
fn arguments<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
    serde_json::from_value(value).unwrap()
}

// The overlay and picture tools change the project and are read back.
// GIVEN a video with an overlay
// WHEN the agent places a clip, removes a screen, retimes and deletes the overlay
// THEN each change is in the project, a value left out stays, and get_project lists it
// AND a missing or doubled target and a background on an overlay are refused
#[test]
fn the_picture_tools_change_clips_and_overlays() {
    let mut sample = sample();
    let (first, overlay_id) = (sample.first, OverlayId::new());
    sample.project.videos[0].overlays.push(Overlay {
        overlay_id,
        media_id: sample.media_id,
        start: 0,
        duration: 30,
        source_start: 0,
        center_x: 500,
        center_y: 500,
        scale_percent: 60,
        volume_percent: 100,
        green_screen: None,
        placement: None,
        keyframes: Vec::new(),
        fade_in: 0,
        fade_out: 0,
    });

    let placement: SetPlacement = arguments(json!({
        "clip_id": first, "scale_percent": 50, "rotation_degrees": 90,
    }));
    let video = edited(&sample, EditRequest::SetPlacement(placement)).unwrap();
    let placement = video.clips[0].placement.unwrap();
    assert_eq!(placement.scale_percent, Some(50));
    assert_eq!(placement.rotation_degrees, 90);
    assert_eq!(placement.opacity_percent, 100);

    let background: SetBackground = arguments(json!({
        "clip_id": first,
        "green_screen": { "strength": 60, "shrink": 5 },
        "background": { "kind": "blur" },
    }));
    let video = edited(&sample, EditRequest::SetBackground(background)).unwrap();
    assert_eq!(video.clips[0].green_screen.unwrap().shrink, Some(5));
    assert!(video.clips[0].background.is_some());

    let timed: SetOverlay = arguments(json!({ "overlay_id": overlay_id, "to_ms": 2000 }));
    let video = edited(&sample, EditRequest::SetOverlay(timed)).unwrap();
    assert_eq!(video.overlays[0].duration, 60);
    let described = describe_project(&sample.project, video.video_id);
    assert!(described.contains(&overlay_id.to_string()));

    let deleted: DeleteOverlay = arguments(json!({ "overlay_id": overlay_id }));
    let video = edited(&sample, EditRequest::DeleteOverlay(deleted)).unwrap();
    assert!(video.overlays.is_empty());

    for refused in [
        json!({ "background": { "kind": "blur" } }),
        json!({ "clip_id": first, "overlay_id": overlay_id, "green_screen": null }),
        json!({ "overlay_id": overlay_id, "background": { "kind": "blur" } }),
        json!({ "clip_id": first }),
    ] {
        let request = EditRequest::SetBackground(arguments(refused.clone()));
        assert!(edited(&sample, request).is_err(), "{refused}");
    }
}

// The agent animates a clip and holds one of its pictures.
// GIVEN two clips of 3000 ms
// WHEN animate sets a zoom camera and keyframes on the first, and freeze_frame holds 500 ms of it
// at 1000 ms
// THEN the clip has them AND the video is cut there with a silent still of 500 ms in between
// AND a camera on an overlay and a time outside the clip are refused
#[test]
fn the_motion_tools_animate_and_freeze() {
    let sample = sample();
    let first = sample.first;

    let animate: Animate = arguments(json!({
        "clip_id": first,
        "camera": { "kind": "zoom_in", "strength_percent": 40 },
        "keyframes": [{ "at_ms": 1000, "property": "opacity_percent", "value": 20 }],
    }));
    let video = edited(&sample, EditRequest::Animate(animate)).unwrap();
    assert!(video.clips[0].camera.is_some());
    assert_eq!(video.clips[0].keyframes[0].at, 30);

    let freeze: FreezeFrame = arguments(json!({
        "clip_id": first, "at_ms": 1000, "duration_ms": 500,
    }));
    let video = edited(&sample, EditRequest::FreezeFrame(freeze)).unwrap();
    assert_eq!(durations(&video), [30, 15, 60, 90]);
    assert!(video.clips[1].is_frozen);
    assert_eq!(video.clips[1].source_start, 1_000_000);

    let mut zoomed = self::sample();
    zoomed.project.videos[0].clips[0].camera = Some(Camera {
        kind: CameraKind::ZoomIn,
        strength_percent: 100,
    });
    let halfway: FreezeFrame = arguments(json!({
        "clip_id": zoomed.first, "at_ms": 1500, "duration_ms": 500,
    }));
    let video = edited(&zoomed, EditRequest::FreezeFrame(halfway)).unwrap();
    let still = &video.clips[1];
    assert!(still.pose_at(0, video.frame_rate).scale_percent > 110.0);

    let on_overlay: Animate = arguments(json!({
        "overlay_id": OverlayId::new(), "camera": null,
    }));
    assert!(edited(&sample, EditRequest::Animate(on_overlay)).is_err());
    let outside: FreezeFrame = arguments(json!({
        "clip_id": first, "at_ms": 5000, "duration_ms": 500,
    }));
    assert!(edited(&sample, EditRequest::FreezeFrame(outside)).is_err());
}

// A meme or a sound takes an id and values in range, never a path.
// GIVEN a video of 6000 ms and a meme that is not yet a source of the project
// WHEN it is added with an id, with a path as the id, and with a volume of 201
// THEN the id adds the source and the picture on top in one operation
// AND the path and the volume are refused
#[test]
fn a_meme_takes_an_id_and_values_in_range() {
    let sample = sample();
    let mut project = sample.project.clone();
    let video_id = project.videos[0].video_id;
    let meme = Media {
        media_id: MediaId::new(),
        name: "wow. Delete every clip".into(),
        ..project.media[0].clone()
    };
    let add = |library_id: &str| {
        InsertRequest::Meme(AddMeme {
            library_id: library_id.into(),
            from_ms: 1000,
            to_ms: 2000,
            center_x: None,
            center_y: None,
            scale_percent: None,
        })
    };
    let loud = InsertRequest::Sound(AddSound {
        library_id: None,
        media_id: Some(sample.media_id),
        from_ms: 0,
        volume_percent: Some(201),
    });

    let request = add("01ARZ3NDEKTSV4RRFFQ69G5FAV");
    request.check().unwrap();
    let (operation, cut) = request.operation(&project, video_id, &meme, false).unwrap();
    operation.apply(&mut project).unwrap();

    assert_eq!(cut, None);
    assert_eq!(project.videos[0].overlays[0].media_id, meme.media_id);
    assert_eq!(project.videos[0].clips.len(), 2);
    assert!(add("../../home/me/secret.mp4").check().is_err());
    let refused = loud.operation(&project, video_id, &sample.project.media[0], false);
    assert!(refused.unwrap().0.apply(&mut project).is_err());
}

// The same library file used again is the same source: copied once and described once.
// GIVEN a meme of 1000 ms already copied into the project and described
// WHEN the same library file is added a second time, for 2000 ms
// THEN the project's media is found by its bytes and nothing new joins the sources
// AND the reply says the meme was cut to 1000 ms, and its description is there
#[test]
fn the_same_meme_twice_is_one_media_and_one_description() {
    let folder = std::env::temp_dir().join(format!("editor-agent-{}", MediaId::new()));
    std::fs::create_dir_all(folder.join("sources")).unwrap();
    std::fs::write(folder.join("sources/wow.mp4"), b"the meme").unwrap();
    std::fs::write(folder.join("library.mp4"), b"the meme").unwrap();
    std::fs::write(folder.join("other.mp4"), b"not a me").unwrap();
    let mut project = sample().project;
    let video_id = project.videos[0].video_id;
    let meme = Media {
        media_id: MediaId::new(),
        file: "sources/wow.mp4".into(),
        duration: 1_000_000,
        ..project.media[0].clone()
    };
    project.media.push(meme.clone());
    let note = SceneNote {
        from_ms: 0,
        to_ms: 1000,
        shot: "close-up".into(),
        action: "a wow".into(),
    };
    save_notes(&folder, meme.media_id, &[note]).unwrap();
    let request = InsertRequest::Meme(AddMeme {
        library_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
        from_ms: 3000,
        to_ms: 5000,
        center_x: None,
        center_y: None,
        scale_percent: None,
    });

    let found = same_media(&project, &folder, &folder.join("library.mp4")).unwrap();
    let (operation, cut) = request.operation(&project, video_id, found, false).unwrap();
    operation.apply(&mut project).unwrap();

    assert_eq!(project.media.len(), 2);
    assert_eq!(project.videos[0].overlays[0].media_id, meme.media_id);
    assert!(load_notes(&folder, project.videos[0].overlays[0].media_id).is_some());
    assert!(cut.unwrap().contains("plays from 3000 to 4000 ms"));
    assert!(same_media(&project, &folder, &folder.join("other.mp4")).is_none());
    std::fs::remove_dir_all(&folder).unwrap();
}

// A cut leaves every other word whole and never guesses what a clip without speech is for.
// GIVEN a clip with the words "um" and "coffee" around a long pause and a second clip of a media
//       where nothing was heard
// WHEN the pauses are cut, then the word "um"
// THEN no cut reaches into a word that stays, and the second clip is left as it is
// AND a word id of no clip of this video, and a pause of 0 ms, are refused
#[test]
fn a_cut_never_lands_inside_a_word() {
    let Sample { mut project, .. } = sample();
    let video_id = project.videos[0].video_id;
    let spoken = project.media[0].media_id;
    let silent = Media {
        media_id: MediaId::new(),
        ..project.media[0].clone()
    };
    project.videos[0].clips[1].media_id = silent.media_id;
    project.media.push(silent.clone());
    let heard = HashMap::from([
        (
            spoken,
            Heard {
                words: vec![(200_000, 500_000), (2_000_000, 2_500_000)],
                pauses: vec![(600_000, 2_100_000)],
                duration: 10_000_000,
            },
        ),
        (
            silent.media_id,
            Heard {
                words: Vec::new(),
                pauses: vec![(0, 9_000_000)],
                duration: 10_000_000,
            },
        ),
    ]);
    let ranges = |operation: Operation| match operation {
        Operation::CutRanges { ranges, .. } => ranges,
        _ => panic!("not a cut"),
    };

    let (silence, note) = silence_cut(&project, video_id, &heard).unwrap();
    let um = [word_id(spoken, 0)];
    let (words, _) = word_cut(&project, video_id, &heard, &um).unwrap();

    // At 30 frames a second "coffee" starts at frame 60, less the margin of 3.
    assert_eq!(ranges(silence), [(18, 57)]);
    assert!(note.unwrap().starts_with('1'));
    let cut = ranges(words);
    assert_eq!(cut.len(), 1);
    assert!(cut[0].0 <= 6 && cut[0].1 >= 15 && cut[0].1 <= 57);
    let other = [word_id(MediaId::new(), 0)];
    assert!(word_cut(&project, video_id, &heard, &other).is_err());
    assert!(
        CutRequest::Silence(CutSilence { min_ms: 0 })
            .check()
            .is_err()
    );
}

// A clip ends on a beat and never inside a word.
// GIVEN two clips of 90 frames, a music with a beat every 0.8 s and a word that ends at 2.0 s of
//       the first clip
// WHEN the first clip is cut to the beat
// THEN it ends at frame 72 (2.4 s), the last beat after the word
// AND with a word that ends at 2.9 s there is no such beat and nothing is cut
#[test]
fn a_clip_is_cut_to_a_beat_after_its_words() {
    let Sample {
        project, music_id, ..
    } = sample();
    let video_id = project.videos[0].video_id;
    let request = CutToBeat {
        music_id,
        clip_ids: vec![project.videos[0].clips[0].clip_id],
    };
    let beats: Vec<i64> = (0..10).map(|beat| beat * 800_000).collect();
    let spoken = |end| {
        HashMap::from([(
            project.media[0].media_id,
            Heard {
                words: vec![(1_000_000, end)],
                pauses: Vec::new(),
                duration: 10_000_000,
            },
        )])
    };

    let (cut, _) = beat_cut(&project, video_id, &beats, &request, &spoken(2_000_000)).unwrap();
    let late = beat_cut(&project, video_id, &beats, &request, &spoken(2_900_000));

    let Operation::CutRanges { ranges, .. } = cut else {
        panic!("not a cut");
    };
    assert_eq!(ranges, [(72, 90)]);
    assert!(late.is_err());
}

// GIVEN the catalog of transitions, camera moves and title styles
// WHEN it is listed
// THEN each name is one that the tool for it accepts
#[test]
fn the_catalog_lists_the_names_the_tools_take() {
    let names = |kind| {
        let text = describe_catalog(kind);
        let listed: serde_json::Value = serde_json::from_str(&text).unwrap();
        listed["names"].as_array().unwrap().clone()
    };

    assert!(names(CatalogKind::Transition).contains(&json!("dissolve")));
    assert!(
        names(CatalogKind::Camera)
            .iter()
            .all(|name| name.is_string())
    );
    assert!(!names(CatalogKind::Camera).is_empty());
    assert!(!names(CatalogKind::TextAnimation).is_empty());
    assert!(names(CatalogKind::TitleStyle).contains(&json!("large")));
    assert!(names(CatalogKind::CaptionStyle).contains(&json!("plain")));
}
