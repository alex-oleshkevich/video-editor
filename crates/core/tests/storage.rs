#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use editor_core::{
    Author, Brief, Caption, CaptionId, CaptionWord, Clip, ClipLayers, ColorAdjustment, Editor,
    Effect, EffectId, EffectKind, EffectLayer, Filter, FilterKind, FrameRate, GeneratedVariant,
    Media, MediaId, MediaKind, MusicId, Operation, Overlay, Placement, Project, SaveQueue,
    StorageError, TextLook, TimeBase, Title, TitleId, TitleStyle, Track, Tracks, Transition,
    VideoId, folder_inside, load_project, media_path, save_project,
};

fn temporary_folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    folder
}

// Saving keeps the bar optional and loading checks its bounds.
// GIVEN a project created without a progress bar
// WHEN it is saved, then a bar is added and the file is loaded
// THEN the first file omits the field and the second opens with the bar
// AND editing its height outside the valid range makes loading fail
#[test]
fn a_progress_bar_is_optional_and_its_height_is_checked_on_load() {
    let folder = temporary_folder("progress-bar");
    let mut project = Project::new("Progress");
    let file = folder.join("project.json");
    save_project(&folder, &project).unwrap();
    assert!(
        !fs::read_to_string(&file)
            .unwrap()
            .contains("\"progress_bar\"")
    );

    project.videos[0].progress_bar = Some(project.videos[0].default_progress_bar());
    save_project(&folder, &project).unwrap();
    assert_eq!(load_project(&folder).unwrap(), project);
    let mut json = serde_json::to_value(&project).unwrap();
    json["videos"][0]["progress_bar"]["height_percent"] = 101.into();
    fs::write(file, serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(matches!(
        load_project(&folder),
        Err(StorageError::Damaged(_))
    ));
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_saved_project_loads_back() {
    let folder = temporary_folder("saved");
    let project = Project::new("Кофе");

    save_project(&folder, &project).unwrap();

    assert_eq!(load_project(&folder).unwrap(), project);
    fs::remove_dir_all(folder).unwrap();
}

// An effect layer can hold a filter alone.
// GIVEN a layer with the warm filter and no effect
// WHEN the project is saved and loaded
// THEN the file names no kind and no color for it
// AND the loaded project is the saved one
#[test]
fn a_layer_with_a_filter_and_no_effect_is_saved_and_read_back() {
    let folder = temporary_folder("layer-filter");
    let project = project_with_a_filter_layer();

    save_project(&folder, &project).unwrap();

    let json = fs::read_to_string(folder.join("project.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&json).unwrap();
    let layer = &saved["videos"][0]["effects"][0];
    assert!(layer.get("kind").is_none() && layer.get("color").is_none());
    assert_eq!(load_project(&folder).unwrap(), project);
    fs::remove_dir_all(folder).unwrap();
}

// A project file is not trusted.
// GIVEN a saved layer whose brightness is edited to 101
// WHEN the project is loaded
// THEN the load is refused as damaged
#[test]
fn a_layer_with_a_color_out_of_range_is_refused_on_load() {
    let folder = temporary_folder("layer-color");
    let mut json = serde_json::to_value(project_with_a_filter_layer()).unwrap();
    json["videos"][0]["effects"][0]["color"] =
        serde_json::json!({"brightness": 101, "contrast": 0, "saturation": 0, "temperature": 0});
    fs::write(
        folder.join("project.json"),
        serde_json::to_vec(&json).unwrap(),
    )
    .unwrap();

    assert!(matches!(
        load_project(&folder),
        Err(StorageError::Damaged(_))
    ));
    fs::remove_dir_all(folder).unwrap();
}

fn project_with_a_filter_layer() -> Project {
    let mut project = Project::new("Кофе");
    project.videos[0].effects.push(EffectLayer {
        effect_id: EffectId::new(),
        start: 0,
        duration: 30,
        kind: None,
        strength_percent: 100,
        filter: Some(Filter {
            kind: FilterKind::Warm,
            strength_percent: 80,
        }),
        color: ColorAdjustment::default(),
        keyframes: Vec::new(),
    });
    project
}

// GIVEN a clip with brightness -100, and a filter and an effect of strength 100
// WHEN the project is saved and loaded
// THEN the loaded project is the saved one
#[test]
fn a_clip_with_a_color_a_filter_and_an_effect_is_saved_and_read_back() {
    let folder = temporary_folder("clip-look");
    let project = project_with_a_clip_look();

    save_project(&folder, &project).unwrap();

    assert_eq!(load_project(&folder).unwrap(), project);
    fs::remove_dir_all(folder).unwrap();
}

// A project file is not trusted.
// GIVEN a clip with brightness -101, filter strength 101 or effect strength 101
// AND the same brightness on the original clip of a generated variant
// AND a picture without a media file saved with a variant
// WHEN the project is loaded
// THEN the load is refused as damaged
#[test]
fn a_clip_look_out_of_range_is_refused_on_load() {
    let folder = temporary_folder("clip-look-range");
    let damages: [fn(&mut Project); 5] = [
        |project| project.videos[0].clips[0].color.brightness = -101,
        |project| {
            project.videos[0].clips[0]
                .filter
                .as_mut()
                .unwrap()
                .strength_percent = 101;
        },
        |project| {
            project.videos[0].clips[0]
                .effect
                .as_mut()
                .unwrap()
                .strength_percent = 101;
        },
        |project| {
            let mut original = project.videos[0].clips[0].clone();
            original.color.brightness = -101;
            project.videos[0].generated_variants.push(GeneratedVariant {
                media_id: original.media_id,
                original,
                is_extension: false,
                layers: Default::default(),
            });
        },
        |project| {
            let original = project.videos[0].clips[0].clone();
            let layers = ClipLayers {
                overlays: vec![Overlay::new(MediaId::new(), 0, 10, false)],
                ..ClipLayers::default()
            };
            project.videos[0].generated_variants.push(GeneratedVariant {
                media_id: original.media_id,
                original,
                is_extension: false,
                layers,
            });
        },
    ];

    for damage in damages {
        let mut project = project_with_a_clip_look();
        damage(&mut project);
        write_damaged_project(&folder, &project);
    }
    fs::remove_dir_all(folder).unwrap();
}

// What lay on a clip before a new version is kept in the file.
// GIVEN a variant with a title saved with it
// WHEN the project is saved and loaded
// THEN the title is still saved with the variant
#[test]
fn the_layers_saved_with_a_variant_come_back_from_the_file() {
    let folder = temporary_folder("saved-layers");
    let mut project = project_with_a_clip_look();
    let original = project.videos[0].clips[0].clone();
    let title = Title {
        title_id: TitleId::new(),
        start: 0,
        duration: 10,
        text: "Coffee".into(),
        style: TitleStyle::Large,
        center_x: 500,
        center_y: 500,
        scale_percent: 100,
        look: TextLook::default(),
        track: 0,
        animation: Default::default(),
    };
    project.videos[0].generated_variants.push(GeneratedVariant {
        media_id: original.media_id,
        original,
        is_extension: false,
        layers: ClipLayers {
            titles: vec![title],
            ..ClipLayers::default()
        },
    });

    save_project(&folder, &project).unwrap();

    assert_eq!(load_project(&folder).unwrap(), project);
    fs::remove_dir_all(folder).unwrap();
}

fn project_with_a_clip_look() -> Project {
    let mut project = Project::new("Coffee");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "coffee.mp4".into(),
        file: "coffee.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: 1_000_000,
        width: 1920,
        height: 1080,
        has_audio: false,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    let mut clip = Clip::new(media_id, 0, 30);
    clip.color.brightness = -100;
    clip.filter = Some(Filter {
        kind: FilterKind::Warm,
        strength_percent: 100,
    });
    clip.effect = Some(Effect {
        kind: EffectKind::Blur,
        strength_percent: 100,
    });
    project.videos[0].clips.push(clip);
    project
}

// A moved project keeps its redo steps, even if a save was interrupted.
// GIVEN two edits, a return to the first, and the cursor at the first edit
// WHEN the project folder moves with a pending history file
// THEN the second edit can still be redone
// AND replaying the return gives the same step numbers and status as before saving
// AND a damaged history leaves the saved project readable
#[test]
fn history_moves_with_the_project_and_keeps_newer_steps() {
    let root = temporary_folder("saved-history");
    let folder = root.join("original");
    fs::create_dir(&folder).unwrap();
    let project = Project::new("Project");
    let video_id = project.videos[0].video_id;
    let mut editor = Editor::new(project);
    for name in ["First", "Second"] {
        editor
            .apply(Operation::RenameVideo {
                video_id,
                name: name.into(),
            })
            .unwrap();
    }
    editor.return_to(Author::Person, video_id, 1).unwrap();
    let numbers: Vec<_> = editor
        .entries(video_id)
        .iter()
        .map(|entry| entry.step_id)
        .collect();
    let status: Vec<_> = (0..3)
        .map(|index| editor.is_in_effect(video_id, index))
        .collect();
    editor.go_to(video_id, 1);
    let saves = SaveQueue::new();
    saves.put_editor(folder.clone(), editor);
    assert!(saves.write().is_empty());

    let moved = root.join("moved");
    fs::rename(folder, &moved).unwrap();
    let history = moved.join("history").join(format!("{video_id}.json"));
    let pending = history.with_extension("pending");
    fs::rename(&history, &pending).unwrap();
    let mut opened = SaveQueue::new().open(&moved).unwrap();
    assert_eq!(opened.project.videos[0].name, "First");
    assert!(
        opened
            .editor
            .entries(video_id)
            .iter()
            .map(|entry| entry.step_id)
            .eq(numbers)
    );
    opened.editor.redo(video_id);
    assert_eq!(opened.editor.project().videos[0].name, "Second");
    opened.editor.redo(video_id);
    assert_eq!(opened.editor.project().videos[0].name, "First");
    assert!(
        (0..3)
            .map(|index| opened.editor.is_in_effect(video_id, index))
            .eq(status)
    );
    opened.editor.undo(video_id);
    assert_eq!(opened.editor.project().videos[0].name, "Second");
    drop(opened);

    fs::write(pending, b"{").unwrap();
    let opened = SaveQueue::new().open(&moved).unwrap();
    assert_eq!(opened.project.videos[0].name, "First");
    assert!(opened.editor.entries(video_id).is_empty());
    drop(opened);
    fs::remove_dir_all(root).unwrap();
}

const LARGE_HISTORY_STEPS: usize = 40;

/// Each step holds the video twice, about 500 KB, so 40 steps pass the 16 MiB of the history file.
fn editor_with_a_large_history() -> Editor {
    let mut project = Project::new("Project");
    let video = &mut project.videos[0];
    let word = CaptionWord {
        start: 0,
        duration: 30,
        text: "a".repeat(500),
        is_key: false,
    };
    video.captions.push(Caption {
        caption_id: CaptionId::new(),
        start: 0,
        duration: 30,
        text: "Words".into(),
        look: None,
        style: None,
        words: vec![word; 500],
        anchor_music_id: None,
    });
    let video_id = video.video_id;
    let mut editor = Editor::new(project);
    for step in 1..=LARGE_HISTORY_STEPS {
        editor
            .apply(Operation::RenameVideo {
                video_id,
                name: format!("Step {step}"),
            })
            .unwrap();
    }

    editor
}

fn saved_and_opened(folder: &std::path::Path, editor: Editor) -> Editor {
    let saves = SaveQueue::new();
    saves.put_editor(folder.to_owned(), editor);
    assert!(saves.write().is_empty());

    SaveQueue::new().open(folder).unwrap().editor
}

// A paid file that arrives later costs no undone step.
// GIVEN a closed project with two undone steps
// WHEN a paid result adds a variant through the save queue
// THEN both newer steps survive reopening and undo restores the previously open video
#[test]
fn a_paid_arrival_keeps_the_undone_steps_of_a_closed_project() {
    let folder = temporary_folder("closed-arrival");
    let project = project_with_a_clip_look();
    let project_id = project.project_id.to_string();
    let before = project.videos[0].clone();
    let video_id = before.video_id;
    let mut media = project.media[0].clone();
    media.media_id = MediaId::new();
    media.file = "generated.mp4".into();
    media.is_generated = true;
    let variant = GeneratedVariant {
        media_id: media.media_id,
        original: before.clips[0].clone(),
        is_extension: false,
        layers: ClipLayers::default(),
    };
    let mut editor = Editor::new(project);
    for name in ["First", "Second"] {
        editor
            .apply(Operation::RenameVideo {
                video_id,
                name: name.into(),
            })
            .unwrap();
    }
    editor.undo(video_id);
    editor.undo(video_id);
    let saves = SaveQueue::new();
    saves.put_editor(folder.clone(), editor);
    assert!(saves.write().is_empty());

    saves
        .change_editor(&folder, &project_id, |editor| {
            editor
                .apply_arrival(
                    Author::Person,
                    Operation::Batch {
                        operations: vec![
                            Operation::AddMedia { media },
                            Operation::RememberVariant {
                                video_id,
                                variant: Box::new(variant.clone()),
                            },
                        ],
                    },
                )
                .map_err(|error| StorageError::Damaged(error.to_string()))
        })
        .unwrap();

    let mut editor = saves.open(&folder).unwrap().editor;
    assert_eq!(editor.project().videos[0].generated_variants, [variant]);
    assert_eq!(editor.video_at_step(video_id, 1).unwrap().name, "First");
    assert_eq!(editor.video_at_step(video_id, 2).unwrap().name, "Second");
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0], before);
    fs::remove_dir_all(folder).unwrap();
}

// A damaged counter does not stop the edits.
// GIVEN a saved video with a history counter at the integer limit
// WHEN the project opens and the person makes an edit
// THEN the saved video is available and the edit starts a new history
#[test]
fn a_history_counter_needs_room_for_new_edits() {
    let folder = temporary_folder("history-counter");
    let project = Project::new("Coffee");
    let video_id = project.videos[0].video_id;
    let mut editor = Editor::new(project);
    let rename = |name: &str| Operation::RenameVideo {
        video_id,
        name: name.into(),
    };
    editor.apply(rename("First")).unwrap();
    saved_and_opened(&folder, editor);
    let path = folder.join("history").join(format!("{video_id}.json"));
    let mut file: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    file["history"]["last_step_id"] = u64::MAX.into();
    fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();

    let mut editor = SaveQueue::new().open(&folder).unwrap().editor;
    assert_eq!(editor.project().videos[0].name, "First");
    assert!(editor.entries(video_id).is_empty());
    editor.apply(rename("Second")).unwrap();
    assert_eq!(editor.entries(video_id)[0].step_id, 1);
    assert_eq!(editor.project().videos[0].name, "Second");
    fs::remove_dir_all(folder).unwrap();
}

// A history too large for its file keeps the newest steps.
// GIVEN 40 edits of a video whose history is over 16 MiB
// WHEN the project is saved and opened again
// THEN the project is the current one and the newest steps can be undone
// AND the oldest steps are gone
// AND a return to the first step still opens after that step is left out
#[test]
fn a_large_history_keeps_the_newest_steps() {
    let folder = temporary_folder("large-history");
    let mut editor = editor_with_a_large_history();
    let current = editor.project().clone();
    let video_id = current.videos[0].video_id;

    let mut opened = saved_and_opened(&folder, editor.clone());

    assert_eq!(opened.project(), &current);
    let kept = opened.entries(video_id).len();
    assert!((1..LARGE_HISTORY_STEPS).contains(&kept), "{kept} steps");
    assert_eq!(opened.applied(video_id), kept);
    opened.undo(video_id);
    assert_eq!(opened.project().videos[0].name, "Step 39");
    opened.go_to(video_id, 0);
    let oldest = format!("Step {}", LARGE_HISTORY_STEPS - kept);
    assert_eq!(opened.project().videos[0].name, oldest);

    let first = editor.entries(video_id)[0].step_id;
    editor.return_to(Author::Person, video_id, first).unwrap();
    let reopened = saved_and_opened(&folder, editor);
    assert_eq!(reopened.project().videos[0].name, "Step 1");
    assert!(reopened.video_at_step(video_id, first).is_none());
    let last = reopened.entries(video_id).len() - 1;
    assert!(reopened.is_in_effect(video_id, last));
    assert!(!reopened.is_in_effect(video_id, 0));
    fs::remove_dir_all(folder).unwrap();
}

// A history too large for its file keeps the position after many undos.
// GIVEN the same 40 edits, with 20 or all 40 of them undone
// WHEN the project is saved and opened again
// THEN it opens at the same step and the next edit can be redone
// AND with all of them undone the nearest edits are kept and the farthest are gone
// AND a new edit gets a number higher than every step issued before the save
#[test]
fn a_large_history_keeps_its_position_after_undos() {
    let folder = temporary_folder("large-redo-history");
    for position in [20, 0] {
        let mut editor = editor_with_a_large_history();
        let video_id = editor.project().videos[0].video_id;
        let last_step_id = editor.entries(video_id).last().unwrap().step_id;
        editor.go_to(video_id, position);
        let current = editor.project().clone();

        let mut opened = saved_and_opened(&folder, editor);

        assert_eq!(opened.project(), &current);
        assert_eq!(opened.can_undo(video_id), position > 0);
        let kept = opened.entries(video_id).len();
        assert!((1..LARGE_HISTORY_STEPS).contains(&kept), "{kept} steps");
        opened.redo(video_id);
        let next = format!("Step {}", position + 1);
        assert_eq!(opened.project().videos[0].name, next);
        opened.go_to(video_id, kept);
        let last = if position == 0 {
            kept
        } else {
            LARGE_HISTORY_STEPS
        };
        assert_eq!(opened.project().videos[0].name, format!("Step {last}"));
        opened
            .apply(Operation::RenameVideo {
                video_id,
                name: "New step".into(),
            })
            .unwrap();
        assert_eq!(
            opened.entries(video_id).last().unwrap().step_id,
            last_step_id + 1
        );
    }
    fs::remove_dir_all(folder).unwrap();
}

// Projects in the 8c35429 format keep their original bytes.
// GIVEN a project from before cover images, variants and AI labels
// WHEN it opens and saves without edits
// THEN project.json is identical
#[test]
fn an_old_project_saves_without_new_fields() {
    let folder = temporary_folder("old-project");
    let old = r#"{
  "schema_version": 0,
  "project_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "name": "Old project",
  "media": [
    {
      "media_id": "01ARZ3NDEKTSV4RRFFQ69G5FAX",
      "kind": "image",
      "name": "Original",
      "file": "sources/original.png",
      "time_base": {
        "numerator": 1,
        "denominator": 30
      },
      "duration": 0,
      "width": 1080,
      "height": 1920,
      "has_audio": false,
      "is_hdr": false
    }
  ],
  "videos": [
    {
      "video_id": "01ARZ3NDEKTSV4RRFFQ69G5FAW",
      "name": "Video",
      "width": 1080,
      "height": 1920,
      "frame_rate": {
        "numerator": 30,
        "denominator": 1
      },
      "clips": [],
      "music": [],
      "captions": [],
      "caption_style": "plain",
      "titles": []
    }
  ]
}"#;
    let path = folder.join("project.json");
    fs::write(&path, old).unwrap();
    let opened = SaveQueue::new().open(&folder).unwrap();
    save_project(&folder, &opened.project).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), old);
    drop(opened);
    fs::remove_dir_all(folder).unwrap();
}

// An image cover and a generated variant retain their source references.
// GIVEN a generated image, an original clip and a saved variant
// WHEN the project is reopened
// THEN the cover and original clip are still available
// AND the generated image keeps its AI label
#[test]
fn generated_sources_variants_and_cover_survive_a_save() {
    let folder = temporary_folder("generated-cover");
    let mut project = Project::new("Generated cover");
    let video_id = project.videos[0].video_id;
    let original = Media {
        media_id: MediaId::new(),
        kind: MediaKind::Image,
        name: "Original".into(),
        file: "sources/original.png".into(),
        time_base: TimeBase {
            numerator: 1,
            denominator: 30,
        },
        duration: 0,
        width: 1080,
        height: 1920,
        has_audio: false,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    };
    let media_id = MediaId::new();
    let cover = Media {
        media_id,
        name: "Cover".into(),
        file: "sources/cover.png".into(),
        is_generated: true,
        ..original.clone()
    };
    let original_clip = Clip::new(original.media_id, 0, 30);
    let variant_id = MediaId::new();
    let variant = Media {
        media_id: variant_id,
        kind: MediaKind::Video,
        name: "Variant".into(),
        file: "sources/variant.mp4".into(),
        duration: 30,
        ..cover.clone()
    };
    project.media.extend([original, cover, variant]);
    Operation::Batch {
        operations: vec![
            Operation::SetCoverImage { video_id, media_id },
            Operation::RememberVariant {
                video_id,
                variant: Box::new(GeneratedVariant {
                    media_id: variant_id,
                    original: original_clip.clone(),
                    is_extension: false,
                    layers: Default::default(),
                }),
            },
        ],
    }
    .apply(&mut project)
    .unwrap();
    save_project(&folder, &project).unwrap();
    let reopened = load_project(&folder).unwrap();
    assert!(reopened.media(media_id).unwrap().is_generated);
    assert_eq!(reopened.videos[0].cover_media_id, Some(media_id));
    assert_eq!(
        reopened.videos[0].generated_variants[0].original,
        original_clip
    );
    fs::remove_dir_all(folder).unwrap();
}

// Oversized saves leave the previous project readable.
// GIVEN a saved project and a replacement name of 64 MiB
// WHEN the replacement is saved
// THEN the save fails and the old name is still on disk
#[test]
fn an_oversized_save_keeps_the_old_file() {
    let folder = temporary_folder("large-save");
    let mut project = Project::new("Coffee");
    save_project(&folder, &project).unwrap();
    project.name = "x".repeat(64 * 1024 * 1024);
    assert!(save_project(&folder, &project).is_err());
    assert_eq!(load_project(&folder).unwrap().name, "Coffee");
    fs::remove_dir_all(folder).unwrap();
}

// The loader accepts standard and high frame rates and rejects absurd rates.
// GIVEN a project saved at 24000/1001, 60000/1001, 120 or 240 fps
// WHEN it is saved and loaded
// THEN its rate round trips
// AND editing the file to contain u32::MAX fps makes it unreadable
#[test]
fn frame_rates_are_validated_on_load() {
    let folder = temporary_folder("rate-and-ids");
    let mut project = Project::new("Coffee");
    for (numerator, denominator) in [(24000, 1001), (60000, 1001), (120, 1), (240, 1)] {
        project.videos[0].frame_rate = FrameRate {
            numerator,
            denominator,
        };
        save_project(&folder, &project).unwrap();
        assert_eq!(load_project(&folder).unwrap(), project);
    }

    project.videos[0].frame_rate.numerator = u32::MAX;
    write_damaged_project(&folder, &project);
    fs::remove_dir_all(folder).unwrap();
}

// GIVEN a project file with two videos that share one ID
// WHEN the project is loaded
// THEN it is refused as damaged
#[test]
fn duplicate_video_ids_are_refused() {
    let folder = temporary_folder("duplicate-ids");
    let mut project = Project::new("Coffee");
    project.videos.push(project.videos[0].clone());
    write_damaged_project(&folder, &project);
    fs::remove_dir_all(folder).unwrap();
}

fn write_damaged_project(folder: &std::path::Path, project: &Project) {
    fs::write(
        folder.join("project.json"),
        serde_json::to_vec(project).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        load_project(folder),
        Err(StorageError::Damaged(_))
    ));
}

// A clip placement without fit still opens and fit round trips with extended centers.
// GIVEN a clip saved without is_fitted
// WHEN the clip is fitted at center (-2000, 3000) and saved
// THEN the file loads with fit and both centers
// AND a center beyond the range is refused
#[test]
fn clip_fit_and_center_are_validated_on_load() {
    let folder = temporary_folder("clip-fit");
    let mut project = Project::new("Coffee");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "coffee.mp4".into(),
        file: "coffee.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: 1_000_000,
        width: 1920,
        height: 1080,
        has_audio: false,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    let mut clip = Clip::new(media_id, 0, 30);
    clip.placement = Some(Placement::default());
    project.videos[0].clips.push(clip);
    save_project(&folder, &project).unwrap();
    assert!(
        !fs::read_to_string(folder.join("project.json"))
            .unwrap()
            .contains("is_fitted")
    );
    assert_eq!(load_project(&folder).unwrap(), project);

    let mut placement = Placement {
        is_fitted: true,
        center_x: Some(-2000),
        center_y: Some(3000),
        ..Placement::default()
    };
    project.videos[0].clips[0].placement = Some(placement);
    save_project(&folder, &project).unwrap();
    assert_eq!(load_project(&folder).unwrap(), project);

    placement.center_y = Some(3001);
    project.videos[0].clips[0].placement = Some(placement);
    assert!(save_project(&folder, &project).is_err());
    assert_eq!(
        load_project(&folder).unwrap().videos[0].clips[0]
            .placement
            .unwrap()
            .center_y,
        Some(3000)
    );
    fs::write(
        folder.join("project.json"),
        serde_json::to_vec(&project).unwrap(),
    )
    .unwrap();
    assert!(load_project(&folder).is_err());
    fs::remove_dir_all(folder).unwrap();
}

// Projects without post fields keep that shape until a post is written.
// GIVEN a project saved without cover or post fields
// WHEN it is reopened and a post with one hashtag is written
// THEN the saved post contains the text and hashtag
// AND one undo restores the old fields and omits them on save
#[test]
fn finish_details_round_trip_and_separate_undos_restore_the_old_project() {
    let folder = temporary_folder("post");
    let mut project = Project::new("Coffee");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "Coffee".into(),
        file: "sources/coffee.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: 1_000_000,
        width: 1080,
        height: 1920,
        has_audio: false,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    project.videos[0].clips.push(Clip::new(media_id, 0, 30));
    let video_id = project.videos[0].video_id;
    save_project(&folder, &project).unwrap();
    let old = fs::read_to_string(folder.join("project.json")).unwrap();
    for field in ["cover_ms", "post_text", "post_hashtags"] {
        assert!(!old.contains(field));
    }

    let mut editor = Editor::new(load_project(&folder).unwrap());
    editor
        .apply(Operation::SetCover {
            video_id,
            at_ms: 500,
        })
        .unwrap();
    editor
        .apply(Operation::WritePost {
            video_id,
            text: "A cup of coffee".into(),
            hashtags: vec!["coffee".into()],
        })
        .unwrap();
    save_project(&folder, editor.project()).unwrap();
    let loaded = load_project(&folder).unwrap();
    assert_eq!(loaded.videos[0].cover_ms, Some(500));
    assert_eq!(
        loaded.videos[0].post_text.as_deref(),
        Some("A cup of coffee")
    );
    assert_eq!(
        loaded.videos[0].post_hashtags.as_ref().unwrap(),
        &["#coffee"]
    );

    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].cover_ms, Some(500));
    editor.undo(video_id);
    save_project(&folder, editor.project()).unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("project.json")).unwrap(),
        old
    );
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
        style: None,
        words: Vec::new(),
        anchor_music_id: None,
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
    assert!(!saved.contains("anchor_music_id"));
    fs::remove_dir_all(folder).unwrap();
}

// A project file keeps the sound a caption was made for, also one that was deleted since.
// GIVEN a caption that names a sound that is not there
// WHEN the project is saved and loaded
// THEN the caption still names it in the field `anchor_music_id`
#[test]
fn the_sound_of_a_caption_is_saved() {
    let mut project = project_with_text();
    project.videos[0].captions[0].anchor_music_id = Some(MusicId::new());
    let folder = temporary_folder("caption-sound");

    save_project(&folder, &project).unwrap();

    let saved = fs::read_to_string(folder.join("project.json")).unwrap();
    assert!(saved.contains("anchor_music_id"));
    assert_eq!(load_project(&folder).unwrap(), project);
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

// A project file cannot bring in words or their times outside the limits.
// GIVEN a caption with a word that starts at frame -1, one with a text of 501 letters, and a video
// with 0 words per line
// WHEN each project is loaded
// THEN it is refused as damaged
#[test]
fn hostile_words_are_refused() {
    let folder = temporary_folder("hostile-words");
    let json = serde_json::to_value(project_with_text()).unwrap();
    let mut word = json.clone();
    word["videos"][0]["captions"][0]["words"] =
        serde_json::json!([{"start": -1, "duration": 3, "text": "Мелем"}]);
    let mut text = json.clone();
    text["videos"][0]["captions"][0]["text"] = "а".repeat(501).into();
    let mut per_line = json;
    per_line["videos"][0]["words_per_line"] = 0.into();

    for damaged in [word, text, per_line] {
        fs::write(folder.join("project.json"), damaged.to_string()).unwrap();

        assert!(matches!(
            load_project(&folder),
            Err(StorageError::Damaged(_))
        ));
    }
    fs::remove_dir_all(folder).unwrap();
}

// Markers have the same limits in a file as in an edit.
// GIVEN a video with a marker at frame -1, and one with 1001 markers
// WHEN each project is loaded
// THEN it is refused as damaged
#[test]
fn markers_are_validated_on_load() {
    let folder = temporary_folder("markers");
    let too_many: Vec<i64> = (0..=1000).collect();

    for markers in [vec![-1], too_many] {
        let mut json = serde_json::to_value(project_with_text()).unwrap();
        json["videos"][0]["markers"] = markers.into();
        fs::write(folder.join("project.json"), json.to_string()).unwrap();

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

// Invalid audio lengths are refused on load.
// GIVEN a project file whose audio lasts -1, 0, or 9223372036854775807 ticks
// WHEN it is opened
// THEN it is refused as damaged
#[test]
fn invalid_audio_lengths_are_refused() {
    let folder = temporary_folder("invalid-audio-length");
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
    for duration in [-1, 0, i64::MAX] {
        json["media"][0]["duration"] = duration.into();
        fs::write(folder.join("project.json"), json.to_string()).unwrap();

        assert!(matches!(
            load_project(&folder),
            Err(StorageError::Damaged(_))
        ));
    }
    fs::remove_dir_all(folder).unwrap();
}

// The brief is optional in the project file, and undo takes it back after a reopen.
// GIVEN a project without a brief
// WHEN it is saved, then the person saves a brief with a key and the project is opened again
// THEN the first file has no brief and the opened one has it without the key
// AND one undo takes it away and one redo brings it back
// AND a brief over 300 characters in the file makes loading fail
#[test]
fn a_brief_is_optional_capped_and_undone_after_a_reopen() {
    let folder = temporary_folder("brief");
    let project = Project::new("Brief");
    let video_id = project.videos[0].video_id;
    let file = folder.join("project.json");
    save_project(&folder, &project).unwrap();
    assert!(!fs::read_to_string(&file).unwrap().contains("\"brief\""));

    let brief = Brief {
        goal: "Visits".into(),
        ..Brief::default()
    };
    let typed = Brief {
        tone: "sk-or-v1-0123456789abcdef0123".into(),
        ..brief.clone()
    };
    let brief = Brief {
        tone: "[key]".into(),
        ..brief
    };
    let mut editor = Editor::new(project);
    editor
        .apply(Operation::SetBrief {
            video_id,
            brief: typed,
        })
        .unwrap();
    let saves = SaveQueue::new();
    saves.put_editor(folder.clone(), editor);
    assert!(saves.write().is_empty());

    let mut opened = SaveQueue::new().open(&folder).unwrap();
    assert_eq!(opened.project.brief.as_ref(), Some(&brief));
    opened.editor.undo(video_id);
    assert_eq!(opened.editor.project().brief, None);
    opened.editor.redo(video_id);
    assert_eq!(opened.editor.project().brief.as_ref(), Some(&brief));

    let mut json = serde_json::to_value(opened.editor.project().as_ref()).unwrap();
    json["brief"]["goal"] = "a".repeat(301).into();
    fs::write(file, serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(matches!(
        load_project(&folder),
        Err(StorageError::Damaged(_))
    ));
    fs::remove_dir_all(folder).unwrap();
}

// The brief belongs to the project, and a step of one video does not take back another's.
// GIVEN two videos, a brief saved in the first and then changed in the second
// WHEN the first video is undone
// THEN the brief of the second stays
// AND a return in the second to before its change brings back the first brief
#[test]
fn undo_of_one_video_keeps_a_brief_changed_in_another() {
    let mut editor = Editor::new(Project::new("Brief"));
    let first = editor.project().videos[0].video_id;
    let mut video = editor.project().videos[0].clone();
    video.video_id = VideoId::new();
    let second = video.video_id;
    editor
        .apply(Operation::AddVideo {
            video: Box::new(video),
            after: None,
        })
        .unwrap();
    let brief = |tone: &str| {
        Some(Brief {
            tone: tone.into(),
            ..Brief::default()
        })
    };
    for (video_id, tone) in [(first, "dry"), (second, "warm")] {
        let brief = brief(tone).unwrap();
        editor
            .apply(Operation::SetBrief { video_id, brief })
            .unwrap();
    }

    editor.undo(first);
    assert_eq!(editor.project().brief, brief("warm"));
    editor.return_to(Author::Person, second, 0).unwrap();
    assert_eq!(editor.project().brief, brief("dry"));
}
