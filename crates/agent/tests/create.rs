#![allow(clippy::unwrap_used)]

use editor_agent::{CreateRequest, Creation};
use editor_core::{Media, MediaId, MediaKind, Project, TimeBase};
use serde_json::{Value, json};

fn project_with_a_video() -> (Project, MediaId) {
    let mut project = Project::new("Кофе");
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
        is_generated: false,
        is_removed: false,
    });

    (project, media_id)
}

// Only a new video takes variants, at most three.
#[test]
fn variant_count_is_checked() {
    let (project, _) = project_with_a_video();
    let cases = [
        (Creation::Video, 1, true),
        (Creation::Video, 3, true),
        (Creation::Video, 0, false),
        (Creation::Video, 4, false),
        (Creation::Image, 2, false),
    ];

    for (what, variant_count, is_taken) in cases {
        let arguments = json!({"prompt": "evening", "variant_count": variant_count});
        let request: CreateRequest = serde_json::from_value(arguments).unwrap();

        assert_eq!(
            request.source(what, &project).is_ok(),
            is_taken,
            "{what:?} {variant_count}"
        );
    }
}

// The creation tools refuse what they must not send or spend on.
// GIVEN a project with a 10 s video
// WHEN an edit names another project's media, a reversed range, a range past the end, a model or a
// limit
// THEN it is refused, and only the range inside the video is taken
#[test]
fn creation_arguments_are_checked() {
    let (project, media_id) = project_with_a_video();
    let (_, foreign_id) = project_with_a_video();
    let edit = |media_id: MediaId, from_ms: i64, to_ms: i64| json!({"prompt": "evening", "from_media_id": media_id, "from_ms": from_ms, "to_ms": to_ms});
    let with = |name: &str, value: Value| {
        let mut arguments = edit(media_id, 1_000, 4_000);
        arguments[name] = value;
        arguments
    };
    let cases = [
        (
            "a range inside the video",
            edit(media_id, 1_000, 4_000),
            true,
        ),
        (
            "media of another project",
            edit(foreign_id, 1_000, 4_000),
            false,
        ),
        ("from after to", edit(media_id, 4_000, 1_000), false),
        ("a range past the end", edit(media_id, 8_000, 12_000), false),
        ("a model", with("model", json!("google/veo")), false),
        ("a limit", with("limit_usd", json!(100)), false),
    ];

    for (name, arguments, is_taken) in cases {
        let taken = serde_json::from_value::<CreateRequest>(arguments)
            .ok()
            .and_then(|request| {
                request
                    .source(Creation::VideoEdit, &project)
                    .ok()
                    .flatten()
                    .map(|(_, from_ms, to_ms)| (from_ms, to_ms))
            });

        assert_eq!(taken, is_taken.then_some((1_000, 4_000)), "{name}");
    }
}
