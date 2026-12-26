#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use editor_core::{
    Caption, CaptionId, ColorAdjustment, Project, SaveQueue, StorageError, TextLook, Title,
    TitleId, TitleStyle, Track, Tracks, Transition, folder_inside, load_project, media_path,
    save_project,
};

fn temporary_folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    folder
}

#[test]
fn a_saved_project_loads_back() {
    let folder = temporary_folder("saved");
    let project = Project::new("Кофе");

    save_project(&folder, &project).unwrap();

    assert_eq!(load_project(&folder).unwrap(), project);
    fs::remove_dir_all(folder).unwrap();
}

// A waiting save is never lost.
// GIVEN two saves of one project that wait, and a folder that is not there yet
// WHEN the queue writes, fails, and writes again after the folder is made
// THEN the file holds the newer project
#[test]
fn a_waiting_save_stays_until_it_is_written() {
    let folder = temporary_folder("waiting").join("project");
    let saves = SaveQueue::new();
    saves.put(folder.clone(), Arc::new(Project::new("old")));
    saves.put(folder.clone(), Arc::new(Project::new("new")));

    assert_eq!(saves.write().len(), 1);
    fs::create_dir(&folder).unwrap();

    assert!(saves.write().is_empty());
    assert_eq!(load_project(&folder).unwrap().name, "new");
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_media_path_outside_the_project_is_refused() {
    let folder = temporary_folder("hostile");
    let mut json = serde_json::to_value(Project::new("Кофе")).unwrap();
    json["media"] = serde_json::json!([{
        "media_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
        "kind": "video",
        "name": "x",
        "file": "../../.ssh/id_ed25519",
        "time_base": {"numerator": 1, "denominator": 1000},
        "duration": 1000,
        "width": 1080,
        "height": 1920,
        "has_audio": false,
        "is_hdr": false,
    }]);
    fs::write(folder.join("project.json"), json.to_string()).unwrap();

    assert!(matches!(
        load_project(&folder),
        Err(StorageError::Damaged(_))
    ));
    fs::remove_dir_all(folder).unwrap();
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_project_is_refused() {
    let folder = temporary_folder("link");
    let outside = temporary_folder("outside");
    fs::write(outside.join("secret.mp4"), "x").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.mp4"), folder.join("clip.mp4")).unwrap();

    assert_eq!(media_path(&folder, "clip.mp4".as_ref()), None);
    fs::remove_dir_all(folder).unwrap();
    fs::remove_dir_all(outside).unwrap();
}

#[cfg(unix)]
#[test]
fn saving_does_not_write_through_a_link() {
    let folder = temporary_folder("linked-save");
    let outside = temporary_folder("linked-target");
    let target = outside.join("notes.txt");
    fs::write(&target, "mine").unwrap();
    std::os::unix::fs::symlink(&target, folder.join("project.json.tmp")).unwrap();

    let project = Project::new("Кофе");
    save_project(&folder, &project).unwrap();

    assert_eq!(fs::read_to_string(&target).unwrap(), "mine");
    assert_eq!(load_project(&folder).unwrap(), project);
    fs::remove_dir_all(folder).unwrap();
    fs::remove_dir_all(outside).unwrap();
}

// A project saved before overlays existed opens and stays as it was.
// GIVEN a project file whose video has no `overlays` field
// WHEN it is loaded and saved
// THEN the video has no overlays AND the saved file still has no `overlays` field
#[test]
fn a_project_without_overlays_keeps_its_form() {
    let folder = temporary_folder("older");
    let json = serde_json::to_string(&Project::new("Кофе")).unwrap();
    assert!(!json.contains("overlays"));
    fs::write(folder.join("project.json"), json).unwrap();

    let project = load_project(&folder).unwrap();
    save_project(&folder, &project).unwrap();

    assert!(project.videos[0].overlays.is_empty());
    let saved = fs::read_to_string(folder.join("project.json")).unwrap();
    assert!(!saved.contains("overlays"));
    fs::remove_dir_all(folder).unwrap();
}

// A project saved before tracks had switches opens and stays as it was.
// GIVEN a project file whose video has no `tracks` field
// WHEN it is loaded and saved
// THEN every switch is off AND the saved file still has no `tracks` field
#[test]
fn a_project_without_track_switches_keeps_its_form() {
    let folder = temporary_folder("plain-tracks");
    let json = serde_json::to_string(&Project::new("Кофе")).unwrap();
    assert!(!json.contains("tracks"));
    fs::write(folder.join("project.json"), json).unwrap();

    let project = load_project(&folder).unwrap();
    save_project(&folder, &project).unwrap();

    assert_eq!(project.videos[0].tracks, Tracks::default());
    let saved = fs::read_to_string(folder.join("project.json")).unwrap();
    assert!(!saved.contains("tracks"));
    fs::remove_dir_all(folder).unwrap();
}

// A clip saved before the newer color values opens and stays as it was.
// GIVEN a color with only the four first values
// WHEN it is read and written again
// THEN the other values are 0 AND the written color has only the four values
#[test]
fn a_color_with_four_values_keeps_its_form() {
    let old = serde_json::json!({
        "brightness": 10, "contrast": 0, "saturation": -5, "temperature": 0,
    });

    let color: ColorAdjustment = serde_json::from_value(old.clone()).unwrap();

    assert_eq!((color.exposure, color.fade), (0, 0));
    assert_eq!(serde_json::to_value(color).unwrap(), old);
}

// A transition saved before it had a sound of its own opens with the same sound.
// GIVEN transitions with `has_sound` false and true, and one with a sound this version cannot know
// WHEN they are read and written again
// THEN false is written as the sound `none`
// AND true and the unknown sound are written with no sound field, which plays the kind's own
#[test]
fn an_old_or_unknown_transition_sound_reads() {
    let rewritten = |extra: serde_json::Value| {
        let mut json = serde_json::json!({"kind": "wipe", "duration": 12});
        json.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let transition: Transition = serde_json::from_value(json).unwrap();
        serde_json::to_value(transition).unwrap()["sound"].clone()
    };

    assert_eq!(rewritten(serde_json::json!({"has_sound": false})), "none");
    assert!(rewritten(serde_json::json!({"has_sound": true})).is_null());
    assert!(rewritten(serde_json::json!({"sound": "kazoo"})).is_null());
    assert!(rewritten(serde_json::json!({"sound": 7})).is_null());
    assert_eq!(rewritten(serde_json::json!({"sound": "zoom"})), "zoom");
}

// A file with the old single music track reads and is written the same way.
// GIVEN a track list whose music is one muted object
// WHEN it is read and written again
// THEN the music is still one object
// AND with a second track it becomes a list that reads back the same
#[test]
fn one_music_track_keeps_the_old_form() {
    let old = r#"{"music":{"is_muted":true}}"#;
    let mut tracks: Tracks = serde_json::from_str(old).unwrap();

    assert_eq!(serde_json::to_string(&tracks).unwrap(), old);

    tracks.music.push(Track::default());
    let written = serde_json::to_string(&tracks).unwrap();
    assert_eq!(written, r#"{"music":[{"is_muted":true},{}]}"#);
    assert_eq!(serde_json::from_str::<Tracks>(&written).unwrap(), tracks);
}

fn project_with_text() -> Project {
    let mut project = Project::new("Кофе");
    let video = &mut project.videos[0];
    video.titles.push(Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 30,
        text: "Помол".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: Default::default(),
    });
    video.captions.push(Caption {
        caption_id: CaptionId::new(),
        start: 0,
        duration: 30,
        text: "Мелем".into(),
        look: None,
        words: Vec::new(),
    });
    project
}

// A project saved before text had its own look opens and stays as it was.
// GIVEN a project file with a title and a caption and no `look` or `caption_look` fields
// WHEN it is loaded and saved
// THEN the title and the captions have no changes of their own
// AND the saved file still has no such fields
#[test]
fn a_project_without_text_looks_keeps_its_form() {
    let folder = temporary_folder("plain-text");
    let json = serde_json::to_string(&project_with_text()).unwrap();
    assert!(!json.contains("look"));
    fs::write(folder.join("project.json"), json).unwrap();

    let project = load_project(&folder).unwrap();
    save_project(&folder, &project).unwrap();

    assert!(project.videos[0].titles[0].look.is_empty());
    assert!(project.videos[0].caption_look.is_empty());
    let saved = fs::read_to_string(folder.join("project.json")).unwrap();
    assert!(!saved.contains("look"));
    assert!(!saved.contains("words"));
    fs::remove_dir_all(folder).unwrap();
}

// A project file cannot bring in a look outside its limits.
// GIVEN a title with the font "Wingdings", size 4000000000 and outline width 100000
// WHEN the project is loaded
// THEN the font is Golos Text, the size is 200 and the outline width is 60
#[test]
fn a_hostile_look_is_clamped_on_loading() {
    let folder = temporary_folder("hostile-look");
    let mut json = serde_json::to_value(project_with_text()).unwrap();
    json["videos"][0]["titles"][0]["look"] = serde_json::json!({
        "font": "Wingdings",
        "size": 4_000_000_000_u32,
        "outline": {"color": 0, "width": 100_000},
    });
    fs::write(folder.join("project.json"), json.to_string()).unwrap();

    let project = load_project(&folder).unwrap();

    let look = &project.videos[0].titles[0].look;
    assert_eq!(look.font.as_deref(), Some("Golos Text"));
    assert_eq!(look.size, Some(200));
    assert_eq!(look.outline.unwrap().width, 60);
    fs::remove_dir_all(folder).unwrap();
}

// A project file cannot bring in word times outside the limits.
// GIVEN a caption with a word that starts at frame -1, and a video with 0 words per line
// WHEN each project is loaded
// THEN it is refused as damaged
#[test]
fn hostile_word_times_are_refused() {
    let folder = temporary_folder("hostile-words");
    let json = serde_json::to_value(project_with_text()).unwrap();
    let mut word = json.clone();
    word["videos"][0]["captions"][0]["words"] =
        serde_json::json!([{"start": -1, "duration": 3, "text": "Мелем"}]);
    let mut per_line = json;
    per_line["videos"][0]["words_per_line"] = 0.into();

    for damaged in [word, per_line] {
        fs::write(folder.join("project.json"), damaged.to_string()).unwrap();

        assert!(matches!(
            load_project(&folder),
            Err(StorageError::Damaged(_))
        ));
    }
    fs::remove_dir_all(folder).unwrap();
}

// A change that did not reach the disk is what opens again.
// GIVEN a project "old" on the disk, and a change "new" that cannot be written
// WHEN the project is opened again, and later the disk takes the write
// THEN it opens as "new", marked as not saved
// AND then the file holds "new"
#[test]
fn a_change_that_failed_to_save_is_what_opens() {
    let folder = temporary_folder("unsaved");
    save_project(&folder, &Project::new("old")).unwrap();
    let saves = SaveQueue::new();
    let mut project = load_project(&folder).unwrap();
    project.name = "new".to_owned();
    fs::create_dir(folder.join("project.json.tmp")).unwrap();
    saves.put(folder.clone(), Arc::new(project));

    let opened = saves.open(&folder).unwrap();
    assert_eq!(
        (opened.project.name.as_str(), opened.is_saved),
        ("new", false)
    );
    fs::remove_dir(folder.join("project.json.tmp")).unwrap();

    assert!(saves.write().is_empty());
    assert_eq!(load_project(&folder).unwrap().name, "new");
    fs::remove_dir_all(folder).unwrap();
}

// Only one copy of the app writes a project.
// GIVEN a project that one copy of the app has open
// WHEN a second copy opens it, or adds to it
// THEN both are refused as already open
// AND after the first copy closes it, the second one opens it
#[test]
fn a_project_open_elsewhere_is_refused() {
    let folder = temporary_folder("twice");
    let project = Project::new("Кофе");
    save_project(&folder, &project).unwrap();
    let (first, second) = (SaveQueue::new(), SaveQueue::new());

    let opened = first.open(&folder).unwrap();
    assert!(matches!(
        second.open(&folder),
        Err(StorageError::AlreadyOpen)
    ));
    assert!(matches!(
        second.change(&folder, &project.project_id.to_string(), |_| {}),
        Err(StorageError::AlreadyOpen)
    ));
    drop(opened);

    second
        .change(&folder, &project.project_id.to_string(), |project| {
            project.name = "added".to_owned();
        })
        .unwrap();
    assert_eq!(second.open(&folder).unwrap().project.name, "added");
    fs::remove_dir_all(folder).unwrap();
}

// A link inside a project never takes files elsewhere.
// GIVEN a project whose "sources" is a link to another folder
// WHEN the app asks for that folder to write into
// THEN it is refused
#[cfg(unix)]
#[test]
fn a_linked_folder_inside_a_project_is_refused() {
    let folder = temporary_folder("linked");
    let outside = temporary_folder("elsewhere");
    std::os::unix::fs::symlink(&outside, folder.join("sources")).unwrap();

    assert!(folder_inside(&folder, "sources").is_err());
    assert!(folder_inside(&folder, "renders").is_ok());
    fs::remove_dir_all(folder).unwrap();
    fs::remove_dir_all(outside).unwrap();
}

// A number too large to count with is refused at the door.
// GIVEN a project file whose media lasts 9223372036854775807 ticks
// WHEN it is opened
// THEN it is refused as damaged
#[test]
fn a_media_length_too_large_to_count_is_refused() {
    let folder = temporary_folder("huge");
    let mut json = serde_json::to_value(Project::new("Кофе")).unwrap();
    json["media"] = serde_json::json!([{
        "media_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
        "kind": "audio",
        "name": "x",
        "file": "sources/x.mp3",
        "time_base": {"numerator": 1, "denominator": 1000},
        "duration": i64::MAX,
        "width": 0,
        "height": 0,
        "has_audio": true,
        "is_hdr": false,
    }]);
    fs::write(folder.join("project.json"), json.to_string()).unwrap();

    assert!(matches!(
        load_project(&folder),
        Err(StorageError::Damaged(_))
    ));
    fs::remove_dir_all(folder).unwrap();
}
