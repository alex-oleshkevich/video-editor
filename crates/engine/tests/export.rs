use std::fs;
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use editor_core::{
    Camera, CameraKind, Caption, CaptionId, Clip, FrameRate, Keyframe, Media, MediaId, MediaKind,
    MusicClip, MusicId, Project, Property, TimeBase, Track, VideoFrame,
};
use editor_engine::{
    ExportFailure, ExportJob, ExportStatus, FrameMaker, PreviewFrame, clean_video_pictures,
    free_path, video_parts, video_pictures,
};
use editor_media::{
    Analysis, AudioCodec, AudioMixer, Content, Decoder, ExportSettings, MASK_SIDE, MaskCache,
    SAMPLE_RATE, Transcript, VideoCodec, Word, can_encode_video, probe,
};
use editor_render::{Output, RenderedFrame};

const SECONDS: i64 = 4;
// The source is quiet with a loud spike each second, so leveling needs gain and a limiter.
const QUIET_WITH_SPIKES: &str = "0.03*sin(2*PI*440*t)+0.8*lt(mod(t\\,1)\\,0.004)";
// The same, with the spikes half a second later from the third second on.
const SPIKES_THAT_MOVE: &str = "0.03*sin(2*PI*440*t)+0.8*lt(mod(t+0.5*gte(t\\,2)\\,1)\\,0.004)";

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("editor-engine-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");

        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A 30 fps project of one noisy vertical clip with sound.
fn project(dir: &Path) -> Arc<Project> {
    project_with_sound(dir, QUIET_WITH_SPIKES)
}

fn project_with_sound(dir: &Path, sound: &str) -> Arc<Project> {
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!(
            "testsrc2=s=540x960:r=30:d={SECONDS},noise=alls=40:allf=t"
        ))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("aevalsrc={sound}:s=48000:d={SECONDS}"))
        .args(["-pix_fmt", "yuv420p", "-c:v", "libx264", "-c:a", "aac"])
        .arg(dir.join("clip.mp4"))
        .status()
        .expect("the ffmpeg command");
    assert!(status.success());

    let time_base = probe(&dir.join("clip.mp4")).expect("probe").time_base;
    let mut project = Project::new("test");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "clip".into(),
        file: "clip.mp4".into(),
        time_base,
        duration: time_base.micros_to_ticks(SECONDS * 1_000_000),
        width: 540,
        height: 960,
        has_audio: true,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    project.videos[0]
        .clips
        .push(Clip::new(media_id, 0, SECONDS * 30));

    Arc::new(project)
}

/// Written past the capture of the test harness, so a run that passes still shows it.
fn say(message: &str) {
    let _ = writeln!(io::stderr(), "{message}");
}

/// H.264 where this computer can write it. Without a video card that takes an FFmpeg with OpenH264,
/// as the release has; a computer without it still tests the export itself with VP9.
fn video_codec() -> VideoCodec {
    static CODEC: OnceLock<VideoCodec> = OnceLock::new();

    *CODEC.get_or_init(|| {
        if can_encode_video(VideoCodec::H264, 540, 960, false) {
            return VideoCodec::H264;
        }

        say("no H.264 encoder here (no video card and no libopenh264): testing with VP9");
        VideoCodec::Vp9
    })
}

fn settings(content: Content, frames_per_second: u32) -> ExportSettings {
    ExportSettings {
        content,
        width: 540,
        height: 960,
        frame_rate: FrameRate {
            numerator: frames_per_second,
            denominator: 1,
        },
        video_codec: video_codec(),
        audio_codec: AudioCodec::Aac,
        quality_percent: 75,
        video_bit_rate: None,
        audio_bit_rate: 192_000,
        is_hdr: false,
        is_loudness_even: false,
        still_frame: 45,
    }
}

fn export(dir: &Path, project: &Arc<Project>, name: &str, settings: ExportSettings) -> PathBuf {
    let video_id = project.videos[0].video_id;
    let project = Arc::new(project.with_frame_rate(video_id, settings.frame_rate));
    let path = dir.join(format!("{name}.{}", settings.file_extension()));
    let job =
        ExportJob::start(dir.to_owned(), project, video_id, settings, path.clone()).expect("start");
    wait_until_finished(&job, name);

    path
}

fn wait_until_finished(job: &ExportJob, name: &str) {
    while matches!(job.status(), ExportStatus::Running { .. }) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(job.status(), ExportStatus::Finished, "{name}");
}

fn ffprobe(path: &Path, entries: &str) -> Vec<String> {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", entries, "-of", "csv=p=0"])
        .arg(path)
        .output()
        .expect("the ffprobe command");

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim_end_matches(',').to_owned())
        .collect()
}

fn seconds(path: &Path) -> f64 {
    ffprobe(path, "format=duration")[0].parse().expect("length")
}

// Each thing to save gives a file with its own streams, length and rate.
// GIVEN a 4 s project at 30 fps
// WHEN video with sound is exported at 24 fps, video alone at 60, sound alone and one frame
// THEN the files hold video+audio at 24, video at 60, audio only, and one 540x960 picture
// AND the three films last 4 s
#[test]
fn each_thing_to_save_has_its_streams_length_and_rate() {
    let dir = TempDir::new("contents");
    let project = project(&dir.0);
    let video = format!("{:?}", video_codec()).to_lowercase();
    let (at_24, at_60) = (format!("{video},video,24/1"), format!("{video},video,60/1"));
    let cases = [
        (
            Content::VideoWithSound,
            24,
            vec![at_24.as_str(), "aac,audio,0/0"],
        ),
        (Content::VideoOnly, 60, vec![at_60.as_str()]),
        (Content::SoundOnly, 30, vec!["aac,audio,0/0"]),
        (Content::Png, 30, vec!["png,video,25/1"]),
    ];

    for (content, rate, streams) in cases {
        let path = export(
            &dir.0,
            &project,
            &format!("{content:?}"),
            settings(content, rate),
        );

        let found = ffprobe(&path, "stream=codec_name,codec_type,r_frame_rate");
        assert_eq!(found, streams, "{content:?}");
        if content.is_still() {
            assert_eq!(ffprobe(&path, "stream=width,height"), ["540,960"]);
        } else {
            let length = seconds(&path);
            assert!(
                (length - SECONDS as f64).abs() < 0.05,
                "{content:?} lasts {length} s"
            );
        }
    }
}

// A chosen bit rate is the one the file has.
// GIVEN a noisy 4 s video
// WHEN it is exported at 4 Mbit/s
// THEN the video stream is within a quarter of 4 Mbit/s
#[test]
fn a_chosen_bit_rate_is_held() {
    let dir = TempDir::new("bitrate");
    let project = project(&dir.0);
    let chosen = ExportSettings {
        video_bit_rate: Some(4_000_000),
        ..settings(Content::VideoOnly, 30)
    };

    let path = export(&dir.0, &project, "rate", chosen);

    let bit_rate: f64 = ffprobe(&path, "format=bit_rate")[0]
        .parse()
        .expect("bit rate");
    assert!(
        (bit_rate / 4e6 - 1.0).abs() < 0.25,
        "the file has {bit_rate} bit/s"
    );
}

/// Integrated loudness in LUFS and true peak in dBTP, as FFmpeg measures the file.
fn loudness_and_peak(path: &Path) -> (f64, f64) {
    let report = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostats", "-i"])
        .arg(path)
        .args(["-vn", "-af", "ebur128=peak=true", "-f", "null", "-"])
        .output()
        .expect("the ffmpeg command");
    let report = String::from_utf8_lossy(&report.stderr);
    let summary = &report[report.rfind("Summary:").expect("a summary")..];
    let value = |name: &str| -> f64 {
        let line = summary
            .lines()
            .find_map(|line| line.trim().strip_prefix(name))
            .expect("a value");
        line.split_whitespace()
            .next()
            .and_then(|number| number.parse().ok())
            .expect("a number")
    };

    (value("I:"), value("Peak:"))
}

// Even loudness reaches -14 LUFS without going over -1 dBTP.
// GIVEN a quiet tone with loud spikes
// WHEN it is exported with even loudness, as sound and as video
// THEN each file measures within 1 LU of -14 LUFS with a true peak of at most -1 dBTP
#[test]
fn even_loudness_reaches_the_target() {
    let dir = TempDir::new("loudness");
    let project = project(&dir.0);

    for content in [Content::SoundOnly, Content::VideoWithSound] {
        let even = ExportSettings {
            is_loudness_even: true,
            ..settings(content, 30)
        };
        let path = export(&dir.0, &project, &format!("{content:?}"), even);

        let (loudness, peak) = loudness_and_peak(&path);

        assert!(
            (loudness + 14.0).abs() <= 1.0,
            "{content:?}: {loudness} LUFS"
        );
        assert!(peak <= -1.0, "{content:?}: true peak {peak} dBTP");
    }
}

// Even loudness of a later part is measured on that part.
// GIVEN a 4 s quiet tone at 200 % volume whose loud spikes move half a second at 2 s
// WHEN frames 60 to 120, and the 0.2 s from frame 104, are exported as sound with even loudness
// THEN the first file measures within 1 LU of -14 LUFS
// AND both have a true peak of at most -1 dBTP, though the second is too short to measure
#[test]
fn even_loudness_holds_in_a_later_part() {
    let dir = TempDir::new("loudness-part");
    let mut project = project_with_sound(&dir.0, SPIKES_THAT_MOVE);
    Arc::make_mut(&mut project).videos[0].clips[0].volume_percent = 200;
    let video_id = project.videos[0].video_id;
    let even = ExportSettings {
        is_loudness_even: true,
        ..settings(Content::SoundOnly, 30)
    };
    let part = |frames: Range<i64>| {
        let name = format!("part-{}", frames.start);
        let path = dir.0.join(format!("{name}.{}", even.file_extension()));
        let folder = dir.0.clone();
        let (project, even, to) = (project.clone(), even.clone(), path.clone());
        let job =
            ExportJob::start_part(folder, project, video_id, even, to, frames).expect("start");
        wait_until_finished(&job, &name);
        loudness_and_peak(&path)
    };

    let (loudness, peak) = part(60..120);
    let (_, short_peak) = part(104..110);

    assert!((loudness + 14.0).abs() <= 1.0, "{loudness} LUFS");
    assert!(peak <= -1.0, "true peak {peak} dBTP");
    assert!(short_peak <= -1.0, "true peak {short_peak} dBTP");
}

// An export never replaces a file.
// GIVEN a folder with "film.mp4" and "film 2.mp4"
// WHEN a place for "film.mp4" is asked for
// THEN it is "film 3.mp4"
#[test]
fn a_taken_name_gets_a_number() {
    let dir = TempDir::new("names");
    fs::write(dir.0.join("film.mp4"), "one").expect("write");
    fs::write(dir.0.join("film 2.mp4"), "two").expect("write");

    let path = free_path(&dir.0, "film", ".mp4");

    assert_eq!(path, dir.0.join("film 3.mp4"));
}

// A copy into the chosen folder never replaces a file, and says why it failed.
// GIVEN a finished video and its JPG cover
// WHEN it is copied to a free path, to a taken one and into a folder that is gone
// THEN the free paths get the same bytes and the taken video keeps its own
// AND a failed copy leaves no new cover behind
// AND the missing folder is reported as not found
#[test]
fn a_finished_video_is_copied_without_replacing() {
    let dir = TempDir::new("copy");
    let finished = dir.0.join("film.mp4");
    fs::write(&finished, "video").expect("write");
    fs::write(finished.with_extension("cover.jpg"), "cover").expect("write cover");
    fs::write(dir.0.join("taken.mp4"), "mine").expect("write");
    let copy = |path: PathBuf| {
        let job = ExportJob::copy_video(finished.clone(), path).expect("start");
        loop {
            match job.status() {
                ExportStatus::Running { .. } => std::thread::sleep(Duration::from_millis(5)),
                status => return status,
            }
        }
    };

    assert_eq!(copy(dir.0.join("copy.mp4")), ExportStatus::Finished);
    copy(dir.0.join("taken.mp4"));
    let gone = copy(dir.0.join("gone").join("film.mp4"));

    assert_eq!(fs::read(dir.0.join("copy.mp4")).expect("copy"), b"video");
    assert_eq!(
        fs::read(dir.0.join("copy.cover.jpg")).expect("copy cover"),
        b"cover"
    );
    assert_eq!(fs::read(dir.0.join("taken.mp4")).expect("taken"), b"mine");
    assert!(!dir.0.join("taken.cover.jpg").exists());
    assert_eq!(
        gone,
        ExportStatus::Failed(ExportFailure::Io(io::ErrorKind::NotFound))
    );
}

/// How far the luma of an exported frame is from the preview picture, on average.
fn luma_gap(preview: &[u8], exported: &VideoFrame) -> f64 {
    let sum: f64 = preview
        .as_chunks::<4>()
        .0
        .iter()
        .zip(&exported.luma)
        .map(|(bgra, luma)| {
            let [b, g, r] = [bgra[0], bgra[1], bgra[2]].map(f64::from);
            let shown = 16.0 + (0.2126 * r + 0.7152 * g + 0.0722 * b) * 219.0 / 255.0;
            (shown - f64::from(*luma)).abs()
        })
        .sum();

    sum / exported.luma.len() as f64
}

// The preview and the export place a moving picture alike.
// GIVEN a noisy clip with a camera zoom, turned by keyframes and half clear by the end
// WHEN frame 45 is previewed, composed for the encoder and exported
// THEN the composed frame is the preview picture, and not the one before or after
// AND the exported frame 45 is closer to it than to any neighbour or to the still clip
#[test]
fn a_moving_clip_exports_as_it_is_previewed() {
    let dir = TempDir::new("moving");
    let still = project(&dir.0);
    let mut moving = Project::clone(&still);
    let clip = &mut moving.videos[0].clips[0];
    clip.camera = Some(Camera::new(CameraKind::ZoomIn, 100));
    let turn = |at, value| Keyframe {
        at,
        property: Property::RotationDegrees,
        value,
    };
    clip.keyframes = vec![turn(0, 0), turn(90, 40)];
    let moving = Arc::new(moving);
    let video_id = moving.videos[0].video_id;
    let preview = |project: &Arc<Project>, frame| {
        video_pictures(dir.0.clone(), project.clone(), video_id, &[frame], 540, 960)
            .expect("preview")
            .remove(0)
            .bgra
    };
    let shown = [44, 45, 46].map(|frame| preview(&moving, frame));

    let mut maker = FrameMaker::new(dir.0.clone(), moving.clone(), video_id).expect("maker");
    let RenderedFrame::Yuv(composed) = maker.make(45, 540, 960, Output::Nv12).expect("frame")
    else {
        panic!("not YUV");
    };
    let path = export(
        &dir.0,
        &moving,
        "moving",
        settings(Content::VideoWithSound, 30),
    );
    let exported = Decoder::open(&path)
        .and_then(|mut decoder| decoder.frame_at(decoder_ticks(&path, 45)))
        .expect("the exported frame");

    let [before, at, after] = shown.each_ref().map(|shown| luma_gap(shown, &composed));
    assert!(
        at < 1.0 && before > 10.0 * at && after > 10.0 * at,
        "{before} {at} {after}"
    );
    // What is left after the encoder is what it loses in a noisy picture that moves.
    let [before, at, after] = shown.each_ref().map(|shown| luma_gap(shown, &exported));
    assert!(
        before > 1.3 * at && after > 1.3 * at,
        "{before} {at} {after}"
    );
    assert!(luma_gap(&preview(&still, 45), &exported) > 1.3 * at);
}

// A hidden track is out of the frame the preview and the export are made from.
// GIVEN a video of one clip and its main track hidden
// WHEN frame 10 is made
// THEN every pixel is black
#[test]
fn a_hidden_main_track_leaves_the_frame_black() {
    let dir = TempDir::new("hidden");
    let mut hidden = Project::clone(&project(&dir.0));
    hidden.videos[0].tracks.main.is_hidden = true;
    let video_id = hidden.videos[0].video_id;

    let picture = video_pictures(dir.0.clone(), Arc::new(hidden), video_id, &[10], 540, 960)
        .expect("preview")
        .remove(0)
        .bgra;

    assert!(
        picture
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[..3] == [0, 0, 0])
    );
}

// GIVEN a cut-out clip of one second
// WHEN it is exported without its masks, and again with masks that keep the left half
// THEN the first export fails, and the second shows the left half as the preview does
#[test]
fn a_cut_out_clip_is_never_exported_without_its_masks() {
    let dir = TempDir::new("cut-out");
    let mut cut = Project::clone(&project(&dir.0));
    cut.videos[0].clips[0].is_cut_out = true;
    cut.videos[0].clips[0].duration = 30;
    let media_id = cut.media[0].media_id;
    let video_id = cut.videos[0].video_id;
    let cut = Arc::new(cut);
    let path = dir.0.join("cut.mp4");
    let chosen = settings(Content::VideoWithSound, 30);

    let job = ExportJob::start(
        dir.0.clone(),
        cut.clone(),
        video_id,
        chosen.clone(),
        path.clone(),
    )
    .expect("start");
    while matches!(job.status(), ExportStatus::Running { .. }) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(job.status(), ExportStatus::Failed(_)));
    assert!(!path.exists());

    let masks = MaskCache::of_project(&dir.0);
    let left_half: Vec<u8> = (0..MASK_SIDE * MASK_SIDE)
        .map(|at| u8::from(at % MASK_SIDE < MASK_SIDE / 2) * u8::MAX)
        .collect();
    let mut source = Decoder::open(&dir.0.join("clip.mp4")).expect("source");
    for frame in 0..30 {
        let ticks = source
            .frame_at(decoder_ticks(&dir.0.join("clip.mp4"), frame))
            .expect("frame")
            .ticks;
        masks.save(media_id, ticks, &left_half).expect("mask");
    }

    let shown = video_pictures(dir.0.clone(), cut.clone(), video_id, &[15], 540, 960)
        .expect("preview")
        .remove(0)
        .bgra;
    let row = &shown[540 * 4 * 480..][..540 * 4];
    let is_black = |pixel: &[u8; 4]| pixel[..3] == [0, 0, 0];
    let (pixels, _) = row.as_chunks::<4>();
    assert!(!pixels[..260].iter().all(is_black));
    assert!(pixels[280..].iter().all(is_black));

    let path = export(&dir.0, &cut, "cut", chosen);
    let exported = Decoder::open(&path)
        .and_then(|mut decoder| decoder.frame_at(decoder_ticks(&path, 15)))
        .expect("the exported frame");
    let gap = luma_gap(&shown, &exported);
    let mut uncut = Project::clone(&cut);
    uncut.videos[0].clips[0].is_cut_out = false;
    let whole = video_pictures(dir.0.clone(), Arc::new(uncut), video_id, &[15], 540, 960);
    assert!(gap * 3.0 < luma_gap(&whole.expect("preview")[0].bgra, &exported));
}

/// How strong the sound is in each of the first two seconds.
fn loudness_of_seconds(samples: &[f32]) -> [f64; 2] {
    let second = SAMPLE_RATE as usize * 2;
    // The edges are left out: an encoder smears them.
    let edge = second / 10;

    [0, 1].map(|at| {
        let part = &samples[at * second + edge..(at + 1) * second - edge];
        let squares: f64 = part.iter().map(|&sample| f64::from(sample).powi(2)).sum();
        (squares / part.len() as f64).sqrt()
    })
}

// The volume of a sound track is the same in the preview and in the export.
// GIVEN the same tone in the first second on one track and in the second on a track at 50%
// WHEN the preview mixes the two seconds and the video is exported
// THEN the second second is half as loud as the first in the preview
// AND the export is as loud as the preview in both
#[test]
fn a_track_volume_is_heard_the_same_in_preview_and_export() {
    let dir = TempDir::new("track-volume");
    let mut changed = (*project(&dir.0)).clone();
    let media_id = changed.media[0].media_id;
    let video = &mut changed.videos[0];
    video.tracks.main.is_muted = true;
    video.tracks.music = vec![
        Track::default(),
        Track {
            volume_percent: 50,
            ..Track::default()
        },
    ];
    video.music = [0, 1]
        .map(|track| MusicClip {
            music_id: MusicId::new(),
            media_id,
            start: i64::from(track) * 30,
            duration: 30,
            source_start: 0,
            volume_percent: 100,
            fade_in: 0,
            fade_out: 0,
            track,
            is_ducked: false,
            is_voice: false,
            is_denoised: false,
            keyframes: Vec::new(),
            anchor_clip_id: None,
        })
        .into();
    let video_id = video.video_id;
    let changed = Arc::new(changed);

    let mut mixer = AudioMixer::new(&dir.0, changed.clone(), video_id).expect("mixer");
    let mut samples = vec![0.0; SAMPLE_RATE as usize * 4];
    mixer.seek(0).expect("seek");
    mixer.fill(&mut samples).expect("fill");
    let preview = loudness_of_seconds(&samples);

    let path = export(
        &dir.0,
        &changed,
        "tracks.mp4",
        settings(Content::VideoWithSound, 30),
    );
    let decoded = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-f", "f32le", "-ac", "2", "-ar", "48000", "-"])
        .output()
        .expect("the ffmpeg command");
    let samples: Vec<f32> = decoded
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&bytes| f32::from_le_bytes(bytes))
        .collect();
    let exported = loudness_of_seconds(&samples);

    assert!((preview[1] / preview[0] - 0.5).abs() < 0.05, "{preview:?}");
    for (preview, exported) in preview.into_iter().zip(exported) {
        assert!(
            (exported / preview - 1.0).abs() < 0.1,
            "{preview} {exported}"
        );
    }
}

// A picture to generate from carries no layers.
// GIVEN a video with a caption
// WHEN frame 10 is asked for clean
// THEN it is the picture of the video without the caption
#[test]
fn a_clean_picture_leaves_the_caption_out() {
    let dir = TempDir::new("clean");
    let bare = project(&dir.0);
    let mut captioned = Project::clone(&bare);
    captioned.videos[0].captions.push(Caption {
        caption_id: CaptionId::new(),
        start: 0,
        duration: 30,
        text: "HELLO".to_owned(),
        look: None,
        style: None,
        words: Vec::new(),
        anchor_music_id: None,
    });
    let captioned = Arc::new(captioned);
    let video_id = bare.videos[0].video_id;
    let first =
        |pictures: anyhow::Result<Vec<PreviewFrame>>| pictures.expect("preview")[0].bgra.clone();

    let shown = first(video_pictures(
        dir.0.clone(),
        captioned.clone(),
        video_id,
        &[10],
        540,
        960,
    ));
    let clean = first(clean_video_pictures(
        dir.0.clone(),
        captioned,
        video_id,
        &[10],
        540,
        960,
    ));
    let without = first(video_pictures(
        dir.0.clone(),
        bare,
        video_id,
        &[10],
        540,
        960,
    ));

    assert!(clean == without);
    assert!(shown != without);
}

/// The time of a frame at 30 fps in the ticks of the file.
fn decoder_ticks(path: &Path, frame: i64) -> i64 {
    let time_base = probe(path).expect("probe").time_base;
    time_base.micros_to_ticks(FrameRate::THIRTY.frames_to_micros(frame) + 1000)
}

// Stories parts are cut where nothing is said, using the stored analysis.
// GIVEN a 4 s clip whose analysis has a word from 1.8 to 2.5 s
// WHEN it is split into parts of at most 2 s
// THEN no cut falls inside the word
#[test]
fn a_long_video_is_cut_outside_words() {
    let dir = TempDir::new("parts");
    let project = project(&dir.0);
    let media_id = project.media[0].media_id;
    let analysis = Analysis {
        version: 1,
        time_base: TimeBase::MICROS,
        duration: 4_000_000,
        scenes: Vec::new(),
        quiet: Vec::new(),
        beats: None,
        transcript: Some(Transcript {
            language: "en".into(),
            words: vec![Word {
                start: 1_800_000,
                end: 2_500_000,
                text: "coffee".into(),
                confidence: 1.0,
            }],
        }),
    };
    analysis.save(&dir.0, media_id).expect("save");

    let parts = video_parts(&dir.0, &project, project.videos[0].video_id, 2);

    assert_eq!(parts.frames, [0..54, 54..114, 114..120]);
    assert!(parts.unheard.is_empty());
}
