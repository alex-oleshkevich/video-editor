use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use editor_android::{
    Chroma, Luma, Session, Source, create_project, pack_nv12, rgba_as_nv12, save, ticks_per_second,
};
use editor_core::{
    Caption, CaptionId, CaptionStyle, Clip, ClipBackground, Edge, GreenScreen, Media, MediaId,
    MediaKind, Operation, Overlay, Placement, Project, Transition, TransitionKind, load_project,
    save_project,
};
use editor_engine::video_pictures;
use editor_media::{Decoder, probe};
use editor_render::{Output, RenderedFrame};

const WIDTH: u32 = 180;
const HEIGHT: u32 = 320;
const CLIP_FRAMES: i64 = 24;
const SOURCE_FRAMES: i64 = 30;
const TRANSITION_FRAMES: i64 = 8;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("editor-android-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");

        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn add_media(
    project: &mut Project,
    dir: &Path,
    (file, kind): (&str, MediaKind),
    source: &str,
    options: &[&str],
) -> MediaId {
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(source)
        .args(options)
        .arg(dir.join(file))
        .status()
        .expect("the ffmpeg command");
    assert!(status.success());

    let time_base = probe(&dir.join(file)).expect("probe").time_base;
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind,
        name: file.into(),
        file: file.into(),
        time_base,
        duration: time_base.micros_to_ticks(1_000_000),
        width: WIDTH,
        height: HEIGHT,
        has_audio: false,
        is_hdr: false,
        is_generated: false,
    });

    media_id
}

/// A clip, a transition, a green screen over a photo, an animation and a green screen on top, a small photo, captions.
fn project(dir: &Path) -> Project {
    let mut project = Project::new("phone");
    let video = (MediaKind::Video, ["-t", "1", "-pix_fmt", "yuv420p"]);
    let plain = add_media(
        &mut project,
        dir,
        ("plain.mp4", video.0),
        "testsrc2=s=320x180:r=30",
        &video.1,
    );
    let keyed = add_media(
        &mut project,
        dir,
        ("keyed.mp4", video.0),
        "testsrc2=s=60x60:r=30,pad=180:320:60:130:color=0x00d020",
        &video.1,
    );
    let photo = add_media(
        &mut project,
        dir,
        ("photo.png", MediaKind::Image),
        "mandelbrot=s=200x200",
        &["-frames:v", "1"],
    );
    let animation = add_media(
        &mut project,
        dir,
        ("animation.gif", MediaKind::Video),
        "testsrc=s=80x60:r=10",
        &["-t", "1"],
    );

    let video = &mut project.videos[0];
    video.clips = vec![
        Clip {
            transition: Some(Transition {
                kind: TransitionKind::Dissolve,
                duration: TRANSITION_FRAMES,
                sound: None,
            }),
            ..Clip::new(plain, 0, CLIP_FRAMES)
        },
        Clip {
            green_screen: Some(GreenScreen::new(50)),
            background: Some(ClipBackground::Image { media_id: photo }),
            ..Clip::new(keyed, 0, CLIP_FRAMES)
        },
        Clip {
            placement: Some(Placement {
                scale_percent: Some(60),
                ..Placement::default()
            }),
            ..Clip::new(photo, 0, CLIP_FRAMES)
        },
    ];
    video.overlays = vec![
        Overlay::new(animation, 0, 2 * CLIP_FRAMES, false),
        Overlay::new(keyed, CLIP_FRAMES, CLIP_FRAMES, true),
    ];
    video.captions = vec![Caption {
        caption_id: CaptionId::new(),
        start: 0,
        duration: CLIP_FRAMES,
        text: "Привет, телефон".into(),
        look: None,
        style: Some(CaptionStyle::Plate),
        words: Vec::new(),
    }];

    project
}

// The phone draws what the desktop draws.
// GIVEN a saved project with a transition, a green screen, overlays and captions
// WHEN its frames are drawn from the pictures the session asks for
// THEN each has the same bytes as the desktop preview
// AND a picture that was given is not asked for again
#[test]
fn a_frame_is_the_one_of_the_desktop() {
    let dir = TempDir::new("same");
    let project = project(&dir.0);
    save_project(&dir.0, &project).expect("save");
    let video_id = project.videos[0].video_id;
    let frames: Vec<i64> = (0..3 * CLIP_FRAMES).step_by(5).collect();
    let desktop = video_pictures(
        dir.0.clone(),
        Arc::new(project),
        video_id,
        &frames,
        WIDTH,
        HEIGHT,
    )
    .expect("desktop pictures");

    let mut session = Session::open(&dir.0).expect("open");
    for (frame, expected) in frames.into_iter().zip(desktop) {
        for wanted in session.wanted(frame).expect("wanted") {
            let mut decoder = if wanted.moment.keeps_alpha {
                Decoder::open_with_alpha(&wanted.path)
            } else {
                Decoder::open(&wanted.path)
            }
            .expect("decoder");
            let picture = decoder.frame_at(wanted.moment.ticks).expect("picture");
            session.put(wanted.moment, (*picture).clone());
        }
        assert!(session.wanted(frame).expect("wanted").is_empty());

        let drawn = session.draw(frame, WIDTH, HEIGHT, Output::Bgra8);
        let RenderedFrame::Bgra { bytes, .. } = drawn.expect("draw") else {
            panic!("expected a BGRA frame");
        };
        assert!(bytes == expected.bgra, "frame {frame} differs");
    }
}

// Rows and color samples of a phone decoder have gaps.
// GIVEN a 3x3 picture with rows of 4 bytes and color samples 2 bytes apart
// WHEN it is packed
// THEN the gaps are gone and the colors take turns
// AND planes that end too early are refused
#[test]
fn planes_are_packed_without_their_gaps() {
    let luma = Luma {
        bytes: &[1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9],
        row_stride: 4,
    };
    let chroma = |bytes| Chroma {
        bytes,
        row_stride: 4,
        pixel_stride: 2,
    };
    let blue = chroma(&[10, 0, 11, 0, 12, 0, 13]);
    let red = chroma(&[20, 0, 21, 0, 22, 0, 23]);

    let packed = pack_nv12(&luma, [&blue, &red], 3, 3).expect("pack");
    assert_eq!(packed.0, [1, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert_eq!(packed.1, [10, 20, 11, 21, 12, 22, 13, 23]);

    assert!(pack_nv12(&luma, [&blue, &chroma(&[20, 0, 21])], 3, 3).is_err());
    assert!(pack_nv12(&luma, [&blue, &red], 3, 4).is_err());
}

// GIVEN a 3x3 photo: two white columns and a red one
// WHEN it becomes a video picture
// THEN its samples are those of BT.709 in the limited range
#[test]
fn a_photo_becomes_a_video_picture() {
    let row = [[255, 255, 255, 255], [255, 255, 255, 0], [255, 0, 0, 255]];
    let photo = [row; 3].concat().concat();

    let (luma, chroma) = rgba_as_nv12(&photo, 3, 3).expect("planes");
    assert_eq!(luma, [235, 235, 63, 235, 235, 63, 235, 235, 63]);
    assert_eq!(chroma, [128, 128, 102, 240, 128, 128, 102, 240]);

    assert!(rgba_as_nv12(&photo, 3, 4).is_err());
}

#[test]
fn a_new_project_counts_time_as_the_desktop_does() {
    let dir = TempDir::new("create");
    let mut scratch = Project::new("scratch");
    let mut sources = Vec::new();
    for (file, options) in [
        ("first.mp4", ["-t", "2", "-pix_fmt", "yuv420p"]),
        ("second.mov", ["-t", "1", "-video_track_timescale", "90000"]),
    ] {
        let source = "testsrc2=size=180x320:rate=30";
        add_media(
            &mut scratch,
            &dir.0,
            (file, MediaKind::Video),
            source,
            &options,
        );
        let probed = probe(&dir.0.join(file)).expect("probe");
        sources.push(Source {
            file: file.into(),
            name: file.into(),
            is_image: false,
            micros: probed.time_base.ticks_to_micros(probed.duration),
            ticks_per_second: ticks_per_second(&dir.0.join(file)).expect("the clock"),
            width: probed.width,
            height: probed.height,
            has_audio: probed.has_audio,
            is_hdr: probed.is_hdr,
        });
    }

    create_project(&dir.0, "New video", sources).expect("create");

    let project = load_project(&dir.0).expect("load");
    for media in &project.media {
        let probed = probe(&dir.0.join(&media.file)).expect("probe");
        assert_eq!(
            (media.time_base, media.duration),
            (probed.time_base, probed.duration)
        );
    }
    let lengths: Vec<i64> = project.videos[0]
        .clips
        .iter()
        .map(|clip| clip.duration)
        .collect();
    assert_eq!(lengths, [60, 30]);
}

// GIVEN an open project
// WHEN a clip is cut in two, its end is dragged past the source and back, and the drag is undone
// THEN the end stopped where the source ends, and the whole drag was one step
// AND after a save the project opens as it was left, with the undone step to redo
#[test]
fn edits_are_undone_and_saved() {
    let dir = TempDir::new("edits");
    let project = project(&dir.0);
    save_project(&dir.0, &project).expect("save");
    let mut session = Session::open(&dir.0).expect("open");
    let lengths = |session: &Session| -> Vec<i64> {
        let clips = session.info().expect("info").clips;
        clips.iter().map(|clip| clip.duration).collect()
    };

    let info = session.info().expect("info");
    let (video_id, clip_id) = (info.video_id, info.clips[0].clip_id);
    session
        .apply(
            Operation::SplitClip {
                video_id,
                clip_id,
                at: 10,
            },
            false,
        )
        .expect("split");
    session.trim(clip_id, Edge::End, -1, false).expect("trim");
    session.trim(clip_id, Edge::End, 1000, true).expect("trim");
    assert_eq!(lengths(&session), [SOURCE_FRAMES, 14, 24, 24]);
    session.trim(clip_id, Edge::End, -4, true).expect("trim");
    assert_eq!(lengths(&session), [6, 14, 24, 24]);

    session.undo().expect("undo");
    assert_eq!(lengths(&session), [10, 14, 24, 24]);

    save().expect("save");
    drop(session);
    let mut session = Session::open(&dir.0).expect("open again");
    assert_eq!(lengths(&session), [10, 14, 24, 24]);
    session.redo().expect("redo");
    assert_eq!(lengths(&session), [6, 14, 24, 24]);
}

// A video from outside is hostile, and one from a camera can have more behind it.
// GIVEN a video with bytes behind it that are no box
// WHEN its clock is read
// THEN the clock is found
// AND a file of empty boxes, one that ends inside a box and one with a short header are refused
#[test]
fn the_clock_of_a_hostile_video_is_refused() {
    let dir = TempDir::new("clock");
    let mut project = Project::new("clock");
    let options = [
        "-t",
        "0.2",
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "faststart",
        "-video_track_timescale",
        "90000",
    ];
    add_media(
        &mut project,
        &dir.0,
        ("video.mp4", MediaKind::Video),
        "testsrc2=s=180x320:r=30",
        &options,
    );
    let video = fs::read(dir.0.join("video.mp4")).expect("read");
    let clock = |bytes: &[u8]| {
        let path = dir.0.join("changed.mp4");
        fs::write(&path, bytes).expect("write");
        ticks_per_second(&path)
    };
    let find = |name: &[u8]| video.windows(4).position(|it| it == name).expect("the box");

    assert_eq!(
        clock(&[&video[..], &[0xFF; 100]].concat()).expect("the clock"),
        90_000
    );

    let empty = [0, 0, 0, 8, b'f', b'r', b'e', b'e'].repeat(20_000);
    assert!(clock(&[&empty[..], &video].concat()).is_err());
    assert!(clock(&video[..find(b"mdhd") + 8]).is_err());
    let mut short = video.clone();
    short[find(b"mdhd") - 1] = 12;
    assert!(clock(&short).is_err());
}
