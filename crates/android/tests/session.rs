use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::Context;
use editor_android::{
    Block, BlockDecoder, BlockSound, Chroma, HeardPart, Listening, Luma, Recogniser, Session,
    Source, create_project, pack_nv12, rgba_as_nv12, save, ticks_per_second, unpack_plane,
};
use editor_core::{
    Caption, CaptionId, CaptionStyle, Clip, ClipBackground, Edge, GreenScreen, Media, MediaId,
    MediaKind, MusicClip, MusicId, Operation, Overlay, Placement, Project, SpokenWord, Transition,
    TransitionKind, load_project, save_project,
};
use editor_engine::video_pictures;
use editor_media::{AudioMixer, Decoder, SAMPLE_RATE, SpeechOptions, analyze, probe};
use editor_render::{Output, RenderedFrame};

const WIDTH: u32 = 180;
const HEIGHT: u32 = 320;
const CLIP_FRAMES: i64 = 24;
const SOURCE_FRAMES: i64 = 30;
const TRANSITION_FRAMES: i64 = 8;
const SOUND_RATE: u32 = 44_100;
const BLOCK_SAMPLES: usize = 1024;
/// About -60 dB.
const HEARD: f32 = 0.001;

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

// An encoder can keep both colors in one memory by turns, in rows with gaps.
// GIVEN the colors of a 4x4 picture
// WHEN each is put into such a memory
// THEN both are whole and the gaps are untouched
// AND a memory that ends too early is refused
#[test]
fn an_encoder_gets_planes_with_its_own_gaps() {
    let chroma = [10, 20, 11, 21, 12, 22, 13, 23];
    let mut memory = [0; 10];

    unpack_plane(&chroma, 2, 2, &mut memory, 6, 2).expect("blue");
    unpack_plane(&chroma[1..], 2, 2, &mut memory[1..], 6, 2).expect("red");
    assert_eq!(memory, [10, 20, 11, 21, 0, 0, 12, 22, 13, 23]);

    assert!(unpack_plane(&chroma, 2, 2, &mut memory[..8], 6, 2).is_err());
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
    let snapshot = session.snapshot().expect("snapshot");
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
    assert_eq!(lengths(&snapshot), [CLIP_FRAMES; 3]);

    session.undo().expect("undo");
    assert_eq!(lengths(&session), [10, 14, 24, 24]);

    save().expect("save");
    drop(session);
    let mut session = Session::open(&dir.0).expect("open again");
    assert_eq!(lengths(&session), [10, 14, 24, 24]);
    session.redo().expect("redo");
    assert_eq!(lengths(&session), [6, 14, 24, 24]);

    // A save of another test writes what still waits here, and this folder is gone by then.
    save().expect("save");
}

// GIVEN words heard in a clip that starts one second into its source
// WHEN they become captions, a word is typed, another is marked, and all is undone
// THEN the times follow the clip, the typed words keep them, and silence changes nothing
#[test]
fn captions_come_from_speech_and_are_edited() {
    let dir = TempDir::new("captions");
    let mut project = Project::new("captions");
    let media_id = add_media(
        &mut project,
        &dir.0,
        ("talk.mov", MediaKind::Video),
        "testsrc2=s=180x320:r=30",
        &["-t", "3"],
    );
    project.media[0].has_audio = true;
    let second = project.media[0].time_base.micros_to_ticks(1_000_000);
    project.videos[0].clips = vec![Clip::new(media_id, second, 60)];
    save_project(&dir.0, &project).expect("save");
    let mut session = Session::open(&dir.0).expect("open");

    let parts = session.heard_parts().expect("parts");
    assert_eq!(parts.len(), 1);
    assert_eq!(
        (parts[0].from_micros, parts[0].to_micros),
        (1_000_000, 3_000_000)
    );
    let word = |start: i64, text: &str| SpokenWord {
        start,
        end: start + 400_000,
        text: text.to_owned(),
    };
    let silence = HashMap::from([(media_id, Vec::new())]);
    assert!(!session.put_captions(&silence).expect("silence"));
    let heard = HashMap::from([(
        media_id,
        vec![word(1_500_000, "Льём"), word(2_000_000, "малако")],
    )]);
    assert!(session.put_captions(&heard).expect("captions"));

    let caption_id = session.info().expect("info").captions[0].caption_id;
    session
        .type_caption(caption_id, "Льём молоко", false)
        .expect("type");
    session.mark_word(caption_id, 1).expect("mark");
    let info = session.info().expect("info");
    let [caption] = info.captions.as_slice() else {
        panic!("one phrase, not {}", info.captions.len());
    };
    assert_eq!(caption.start, 15);
    let words: Vec<_> = caption
        .words
        .iter()
        .map(|word| (word.text.as_str(), word.is_key))
        .collect();
    assert_eq!(words, [("Льём", false), ("молоко", true)]);
    save().expect("save");
    let saved = load_project(&dir.0).expect("load");
    let times: Vec<_> = saved.videos[0].captions[0]
        .words
        .iter()
        .map(|word| (word.start, word.duration))
        .collect();
    assert_eq!(times, [(0, 12), (15, 12)]);

    for _ in 0..3 {
        session.undo().expect("undo");
    }
    assert!(session.info().expect("info").captions.is_empty());

    // A save of another test writes what still waits here, and this folder is gone by then.
    save().expect("save");
}

// GIVEN a speech model and a recording of 44.1 kHz mono, named in EDITOR_SPEECH_MODEL and
// EDITOR_SPEECH_SAMPLE
// WHEN the phone and the desktop recognise it
// THEN they hear the same words at the same times, but for a rare one that neither is sure of
#[test]
#[ignore = "needs EDITOR_SPEECH_MODEL and EDITOR_SPEECH_SAMPLE"]
fn words_are_the_ones_of_the_desktop() {
    const CLOSE_MICROS: i64 = 30_000;
    const WORDS_FOR_ONE_DIFFERENT: usize = 20;
    let variable = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let (model, sample) = (
        variable("EDITOR_SPEECH_MODEL"),
        variable("EDITOR_SPEECH_SAMPLE"),
    );
    let dir = TempDir::new("words");
    let options = SpeechOptions {
        model: model.clone(),
        language: None,
        own_language: None,
        cache_folder: None,
        on_piece: None,
        is_background: true,
    };
    let cancel = AtomicBool::new(false);
    let analysis = analyze(&sample, Some(&options), &cancel, &mut |_| {}).expect("desktop");
    let expected = analysis.transcript.expect("words").words;

    let part = HeardPart {
        media_id: MediaId::new(),
        path: sample,
        from_micros: 0,
        to_micros: analysis.time_base.ticks_to_micros(analysis.duration),
    };
    let recogniser = Recogniser {
        model,
        language: None,
        own_language: None,
        cache_folder: dir.0.join("cache"),
    };
    let listening = Listening::default();
    listening
        .listen::<BlockSound<Blocks>>(std::slice::from_ref(&part), &recogniser)
        .expect("phone");
    let heard = listening.heard().remove(&part.media_id).expect("words");

    let progress = listening.progress();
    assert_eq!(progress.done_micros, progress.total_micros);
    assert!(expected.len() > 5);
    assert_eq!(heard.len(), expected.len());
    let pairs = || heard.iter().zip(&expected);
    let different = pairs().filter(|(word, expected)| word.text != expected.text);
    assert!(different.count() <= expected.len() / WORDS_FOR_ONE_DIFFERENT);
    for (word, expected) in pairs() {
        let start = analysis.time_base.ticks_to_micros(expected.start);
        assert!((word.start - start).abs() <= CLOSE_MICROS, "{}", word.text);
    }
}

/// Blocks of mono sound, as a phone decoder gives them.
struct Blocks {
    samples: Vec<f32>,
    at: usize,
}

impl BlockDecoder for Blocks {
    fn open(path: &Path) -> anyhow::Result<Option<Self>> {
        let output = Command::new("ffmpeg")
            .args(["-loglevel", "error", "-i"])
            .arg(path)
            .args(["-f", "f32le", "-"])
            .output()?;
        let samples = output.stdout.as_chunks::<4>().0;

        Ok(Some(Self {
            samples: samples
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect(),
            at: 0,
        }))
    }

    fn seek(&mut self, micros: i64) -> anyhow::Result<()> {
        let sample = micros * i64::from(SOUND_RATE) / 1_000_000;
        self.at = usize::try_from(sample)? / BLOCK_SAMPLES * BLOCK_SAMPLES;
        Ok(())
    }

    fn next(&mut self, samples: &mut Vec<f32>) -> anyhow::Result<Option<Block>> {
        let rest = self.samples.get(self.at..).context("a seek past the end")?;
        if rest.is_empty() {
            return Ok(None);
        }
        let block = Block {
            micros: self.at as i64 * 1_000_000 / i64::from(SOUND_RATE),
            rate: SOUND_RATE,
            channels: 1,
        };
        samples.extend(&rest[..rest.len().min(BLOCK_SAMPLES)]);
        self.at += samples.len();

        Ok(Some(block))
    }
}

// The phone sounds as the desktop does.
// GIVEN a clip at its own speed, a faster one and music that fades, all with sound of 44.1 kHz
// WHEN the video is mixed from its start and from its middle
// THEN nobody hears a difference from the mix of the desktop
#[test]
fn the_sound_is_the_one_of_the_desktop() {
    let dir = TempDir::new("sound");
    let mut project = Project::new("sound");
    let mut add = |file, tone: &str| {
        let source = format!("testsrc2=s=180x320:r=30[out0];aevalsrc={tone}:s={SOUND_RATE}[out1]");
        let options = ["-t", "1", "-c:a", "pcm_f32le"];
        let media_id = add_media(
            &mut project,
            &dir.0,
            (file, MediaKind::Video),
            &source,
            &options,
        );
        project.media.last_mut().expect("the media").has_audio = true;
        media_id
    };
    let voice = add("voice.mov", "0.4*sin(2*PI*(200+800*t)*t)");
    let tone = add("tone.mov", "0.2*sin(2*PI*3000*t)");
    let video = &mut project.videos[0];
    video.clips = vec![
        Clip::new(voice, 0, CLIP_FRAMES),
        Clip {
            speed_percent: 150,
            ..Clip::new(voice, 0, CLIP_FRAMES / 2)
        },
    ];
    video.music = vec![MusicClip {
        music_id: MusicId::new(),
        media_id: tone,
        start: 0,
        duration: SOURCE_FRAMES,
        source_start: 0,
        volume_percent: 80,
        fade_in: 5,
        fade_out: 5,
        track: 0,
        is_ducked: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
        is_voice: false,
        is_denoised: false,
    }];
    save_project(&dir.0, &project).expect("save");
    let session = Session::open(&dir.0).expect("open");
    let video_id = project.videos[0].video_id;
    let project = Arc::new(project);

    for (from, frames) in [(0, 36), (17, 19)] {
        let mut samples = vec![[0.0; 2]; frames * SAMPLE_RATE as usize / 30].concat();
        let mut expected = samples.clone();
        let mut desktop = AudioMixer::new(&dir.0, project.clone(), video_id).expect("mixer");
        desktop.seek(from).expect("seek");
        desktop.fill(&mut expected).expect("mix");
        let mut phone = session.sound::<BlockSound<Blocks>>(from).expect("sound");
        phone.fill(&mut samples).expect("mix");

        let loudest = |samples: &[f32]| samples.iter().fold(0.0f32, |peak, it| peak.max(it.abs()));
        let difference: Vec<f32> = samples.iter().zip(&expected).map(|(a, b)| a - b).collect();
        assert!(loudest(&expected) > 0.1);
        // A seek starts on a whole sample, up to half a sample away from the exact place.
        let steps: Vec<f32> = expected
            .iter()
            .zip(&expected[2..])
            .map(|(a, b)| b - a)
            .collect();
        let allowed = if from == 0 {
            HEARD
        } else {
            HEARD + loudest(&steps) / 2.0
        };
        assert!(
            loudest(&difference) < allowed,
            "from {from}: {}",
            loudest(&difference)
        );
    }
}

// The phone removes as much noise as the desktop does, with a filter of its own.
// GIVEN a clip whose noise goes on where its tone stops
// WHEN its noise is taken out
// THEN the tone is as loud as on the desktop, and the rest as quiet, within 1.5 dB
#[test]
fn noise_goes_away_as_on_the_desktop() {
    let dir = TempDir::new("noise");
    let mut project = Project::new("noise");
    let source = format!(
        "testsrc2=s=180x320:r=30[out0];aevalsrc=0.3*sin(2*PI*220*t)*lt(t\\,0.5)+0.02*(random(0)-0.5):s={SOUND_RATE}[out1]"
    );
    let options = ["-t", "1", "-c:a", "pcm_f32le"];
    let noisy = add_media(
        &mut project,
        &dir.0,
        ("noisy.mov", MediaKind::Video),
        &source,
        &options,
    );
    project.media[0].has_audio = true;
    project.videos[0].clips = vec![Clip {
        is_denoised: true,
        ..Clip::new(noisy, 0, SOURCE_FRAMES)
    }];
    save_project(&dir.0, &project).expect("save");

    let mut samples = vec![0.0; SAMPLE_RATE as usize * 2];
    let mut expected = samples.clone();
    let session = Session::open(&dir.0).expect("open");
    let mut phone = session.sound::<BlockSound<Blocks>>(0).expect("sound");
    phone.fill(&mut samples).expect("mix");
    let video_id = project.videos[0].video_id;
    let mut desktop = AudioMixer::new(&dir.0, Arc::new(project), video_id).expect("mixer");
    desktop.fill(&mut expected).expect("mix");

    let level = |samples: &[f32], part: Range<usize>| {
        let samples = &samples[part];
        let power = samples.iter().map(|it| it * it).sum::<f32>() / samples.len() as f32;
        10.0 * power.log10()
    };
    let (tone, noise) = (20_000..40_000, 60_000..90_000);
    for part in [tone, noise.clone()] {
        let (phone, desktop) = (level(&samples, part.clone()), level(&expected, part));
        assert!(
            (phone - desktop).abs() < 1.5,
            "{phone} against {desktop} dB"
        );
    }
    assert!(level(&samples, noise) < -60.0);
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
