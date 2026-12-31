use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use editor_android::{Chroma, Luma, Session, pack_nv12, rgba_as_nv12};
use editor_core::{
    Caption, CaptionId, CaptionStyle, Clip, ClipBackground, GreenScreen, Media, MediaId, MediaKind,
    MusicId, Overlay, Placement, Project, Transition, TransitionKind, save_project,
};
use editor_engine::video_pictures;
use editor_media::{Decoder, probe};
use editor_render::{Output, RenderedFrame};

const WIDTH: u32 = 180;
const HEIGHT: u32 = 320;
const CLIP_FRAMES: i64 = 24;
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
        is_removed: false,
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
        anchor_music_id: Some(MusicId::new()),
    }];

    project
}

// The phone draws what the desktop draws.
// GIVEN a saved project with a transition, a green screen, overlays and a caption made for a sound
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
    let (desktop, phone) = twice_on_a_busy_gpu(|| {
        let desktop = video_pictures(
            dir.0.clone(),
            Arc::new(project.clone()),
            video_id,
            &frames,
            WIDTH,
            HEIGHT,
        )?;

        let mut session = Session::open(&dir.0)?;
        let mut phone = Vec::new();
        for &frame in &frames {
            for wanted in session.wanted(frame)? {
                let mut decoder = if wanted.moment.keeps_alpha {
                    Decoder::open_with_alpha(&wanted.path)
                } else {
                    Decoder::open(&wanted.path)
                }?;
                let picture = decoder.frame_at(wanted.moment.ticks)?;
                session.put(wanted.moment, (*picture).clone());
            }
            assert!(session.wanted(frame)?.is_empty());
            phone.push(session.draw(frame, WIDTH, HEIGHT, Output::Bgra8)?);
        }

        Ok((desktop, phone))
    });

    for ((frame, expected), drawn) in frames.iter().zip(desktop).zip(phone) {
        let RenderedFrame::Bgra { bytes, .. } = drawn else {
            panic!("expected a BGRA frame");
        };
        assert!(bytes == expected.bgra, "frame {frame} differs");
    }
}

/// The graphics card is shared with all that runs on the computer, and a busy one can outlast the
/// wait after which the app calls a frame hung. Such a run shows nothing, so it gets one more.
fn twice_on_a_busy_gpu<T>(draw: impl Fn() -> anyhow::Result<T>) -> T {
    match draw() {
        Err(error) if format!("{error:#}").contains("Wait timed out") => draw(),
        result => result,
    }
    .expect("pictures")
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
