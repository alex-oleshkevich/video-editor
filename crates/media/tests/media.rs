use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use editor_core::{
    Clip, FrameRate, Matrix, Media, MediaId, MediaKind, MusicClip, MusicId, PixelLayout, Project,
    Rotation, TimeBase, TransitionKind, VideoFrame, load_project, save_project,
};
use editor_media::{
    AudioCodec, AudioMixer, Content, Decoder, ExportSettings, Exporter, SAMPLE_RATE, VideoCodec,
    available_codecs, balance, probe, thumbnails, waveform, with_sound_of,
};

const FRAMES: i64 = 60;
// The beep starts here in every exported file, in frames at 30 fps.
const BEEP_FRAME: i64 = 30;
const SAMPLES_PER_FRAME: usize = SAMPLE_RATE as usize / 30;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("editor-media-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");

        Self(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ffmpeg(arguments: &str, output: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(arguments.split_whitespace())
        .arg(output)
        .status()
        .expect("the ffmpeg command");

    assert!(status.success(), "ffmpeg failed: {arguments}");
}

/// 60 frames at 30 fps with a keyframe every 20; frame `n` is the gray level `16 + 3 * n`.
/// The first timestamp is 1.5 s, not 0.
fn numbered_video(path: &Path) {
    ffmpeg(
        "-f lavfi -i color=black:s=320x240:r=30:d=2,format=yuv420p,geq=lum=16+3*N:cb=128:cr=128 \
         -f lavfi -i sine=f=440:r=48000:d=2 -c:v libx264 -qp 10 -g 20 -bf 2 -c:a aac \
         -output_ts_offset 1.5",
        path,
    );
}

/// The frame number of a picture from `numbered_video`.
fn number(picture: &VideoFrame) -> i64 {
    let middle = picture.luma.len() / 2 + picture.width as usize / 2;

    (i64::from(picture.luma[middle]) - 16 + 1) / 3
}

// A probe states what a file holds.
// GIVEN a 320x240 video with sound, a sound file, a photo and a file of random text
// WHEN each is probed
// THEN the video is Video of 2 s with sound, the sound is Audio, the photo is a 320x240 Image
// AND the broken file is an error that names it without its folder
#[test]
fn probe_states_what_a_file_holds() {
    let dir = TempDir::new("probe");
    numbered_video(&dir.file("clip.mp4"));
    ffmpeg("-f lavfi -i sine=f=440:d=1", &dir.file("tone.mp3"));
    ffmpeg(
        "-f lavfi -i color=white:s=320x240 -frames:v 1",
        &dir.file("photo.jpg"),
    );
    fs::write(dir.file("broken.mp4"), "not a video at all".repeat(100)).expect("write");

    let video = probe(&dir.file("clip.mp4")).expect("video");
    assert_eq!(video.kind, MediaKind::Video);
    assert_eq!((video.width, video.height), (320, 240));
    assert_eq!(video.time_base.ticks_to_micros(video.duration), 2_000_000);
    assert!(video.has_audio && !video.is_hdr);

    let audio = probe(&dir.file("tone.mp3")).expect("audio");
    assert_eq!(audio.kind, MediaKind::Audio);
    assert!(audio.time_base.ticks_to_micros(audio.duration) >= 1_000_000);

    let photo = probe(&dir.file("photo.jpg")).expect("photo");
    assert_eq!(photo.kind, MediaKind::Image);
    assert_eq!((photo.width, photo.height, photo.duration), (320, 240, 0));

    let error = probe(&dir.file("broken.mp4")).expect_err("broken");
    let message = format!("{error:#}");
    assert!(message.contains("broken.mp4"), "{message}");
    assert!(
        !message.contains(dir.0.to_str().expect("utf-8")),
        "{message}"
    );
}

// A file that only lists other files is not opened.
// GIVEN a concat script named like a video, pointing at a real video beside it
// WHEN it is probed
// THEN it is refused
#[test]
fn a_playlist_is_not_media() {
    let dir = TempDir::new("playlist");
    numbered_video(&dir.file("clip.mp4"));
    fs::write(
        dir.file("list.mp4"),
        "ffconcat version 1.0\nfile clip.mp4\n",
    )
    .expect("write");

    assert!(probe(&dir.file("list.mp4")).is_err());
}

// The decoder returns the picture shown at a time, however it is reached.
// GIVEN a 60 frame video whose frames carry their number, starting at 1.5 s
// WHEN frames are asked for forward, again, backward and after a jump
// THEN each is the asked frame, with position 0 being the first picture
// AND the same position twice is the same picture
#[test]
fn frame_at_returns_the_picture_shown_at_a_time() {
    let dir = TempDir::new("decode");
    numbered_video(&dir.file("clip.mp4"));
    let media = probe(&dir.file("clip.mp4")).expect("probe");
    let mut decoder = Decoder::open(&dir.file("clip.mp4")).expect("open");
    let ticks_of = |frame: i64| {
        media
            .time_base
            .micros_to_ticks(frame * 1_000_000 / 30 + 100)
    };

    for frame in [0, 1, 2, 3, 41, 42, 10, 9, 59, 0, 33] {
        let picture = decoder.frame_at(ticks_of(frame)).expect("frame");

        assert_eq!(number(&picture), frame);
    }

    let first = decoder.frame_at(ticks_of(20)).expect("frame");
    let again = decoder.frame_at(ticks_of(20) + 1).expect("frame");
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(number(&decoder.frame_at(i64::MAX).expect("frame")), 59);
}

// A sideways recording is reported upright.
// GIVEN a 320x240 stream that the file says to turn 90 degrees clockwise
// WHEN it is probed and decoded
// THEN the probe says 240x320
// AND the picture is 320x240 with a clockwise quarter turn, and its thumbnail is upright
#[test]
fn a_rotated_video_is_reported_upright() {
    let dir = TempDir::new("rotation");
    numbered_video(&dir.file("flat.mp4"));
    ffmpeg(
        &format!(
            "-display_rotation:v:0 -90 -i {} -c copy",
            dir.file("flat.mp4").display()
        ),
        &dir.file("turned.mp4"),
    );

    let media = probe(&dir.file("turned.mp4")).expect("probe");
    assert_eq!((media.width, media.height), (240, 320));

    let picture = Decoder::open(&dir.file("turned.mp4"))
        .and_then(|mut decoder| decoder.frame_at(0))
        .expect("frame");
    assert_eq!((picture.width, picture.height), (320, 240));
    assert_eq!(picture.rotation, Rotation::Clockwise90);

    let mut sizes = Vec::new();
    thumbnails(&dir.file("turned.mp4"), &[0], 80, |_, thumbnail| {
        sizes.push((thumbnail.width, thumbnail.height, thumbnail.bgra.len()));
        Ok(())
    })
    .expect("thumbnails");
    assert_eq!(sizes, [(60, 80, 60 * 80 * 4)]);
}

// A project file cannot make the mixer read outside its folder.
// GIVEN a clip whose media file is "../clip.mp4" or an absolute path
// WHEN a mixer is made for the video
// THEN it is refused
#[test]
fn a_path_outside_the_project_is_refused() {
    let dir = TempDir::new("outside");
    numbered_video(&dir.file("clip.mp4"));
    let project_dir = dir.file("project");
    fs::create_dir_all(&project_dir).expect("project dir");

    for file in [PathBuf::from("../clip.mp4"), dir.file("clip.mp4")] {
        let project = project_with(file);
        let video_id = project.videos[0].video_id;

        assert!(AudioMixer::new(&project_dir, Arc::new(project), video_id).is_err());
    }
}

// The mixer plays the timeline's sound and is silent after the end.
// GIVEN a 30 frame clip of a tone, played twice as loud as a source can be
// WHEN two seconds are mixed
// THEN the first second has sound that never reaches past full scale
// AND the second second is silence
#[test]
fn the_mixer_plays_clips_and_then_silence() {
    let dir = TempDir::new("mixer");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.9*sin(440*2*PI*t):s=44100:d=2",
        &dir.file("tone.wav"),
    );
    let mut project = project_with(PathBuf::from("tone.wav"));
    project.videos[0].clips[0].volume_percent = 200;
    let video_id = project.videos[0].video_id;
    let mut mixer = AudioMixer::new(&dir.0, Arc::new(project), video_id).expect("mixer");

    let mut samples = vec![0.5; SAMPLE_RATE as usize * 4];
    mixer.seek(0).expect("seek");
    for chunk in samples.chunks_mut(1024) {
        mixer.fill(chunk).expect("fill");
    }

    let (playing, after) = samples.split_at(SAMPLE_RATE as usize * 2);
    assert!(playing.iter().any(|sample| sample.abs() > 0.9));
    assert!(playing.iter().all(|sample| sample.abs() <= 1.0));
    assert!(after.iter().all(|&sample| sample == 0.0));
    assert_eq!(
        waveform(&dir.file("tone.wav")).expect("waveform").len(),
        100
    );
}

// A clip with its sound off is silent and keeps its volume.
// GIVEN a clip of a loud tone at 100 percent with its sound off
// WHEN its first second is mixed
// THEN every sample is silent
#[test]
fn a_muted_clip_is_silent() {
    let dir = TempDir::new("muted");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.9*sin(440*2*PI*t):s=44100:d=2",
        &dir.file("tone.wav"),
    );
    let mut project = project_with(PathBuf::from("tone.wav"));
    project.videos[0].clips[0].is_muted = true;
    let video_id = project.videos[0].video_id;
    let mut mixer = AudioMixer::new(&dir.0, Arc::new(project), video_id).expect("mixer");

    let mut samples = vec![0.5; SAMPLE_RATE as usize * 2];
    mixer.seek(0).expect("seek");
    mixer.fill(&mut samples).expect("fill");

    assert!(samples.iter().all(|&sample| sample == 0.0));
}

// A speed change keeps the pitch, and a seek or a split changes nothing that is heard.
// GIVEN a two second clip of a 440 Hz tone at several speeds
// WHEN it is mixed from its start, from a place in its middle, and split in two
// THEN the tone is still 440 Hz AND all three mixes are the same samples
#[test]
fn a_speed_change_keeps_the_pitch_and_a_seek_changes_nothing() {
    let dir = TempDir::new("speed");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.5*sin(440*2*PI*t):s=48000:d=10",
        &dir.file("tone.wav"),
    );
    let second = SAMPLE_RATE as usize * 2;

    for speed_percent in [10, 50, 75, 125, 150, 200, 400] {
        let mut project = project_with(PathBuf::from("tone.wav"));
        project.media[0].duration = 10_000_000;
        project.videos[0].clips[0].duration = 60;
        project.videos[0].clips[0].speed_percent = speed_percent;
        let video_id = project.videos[0].video_id;
        let mut split = project.clone();
        let media_id = split.media[0].media_id;
        split.videos[0].clips[0].duration = 30;
        let mut second_half = Clip::new(media_id, 10_000 * i64::from(speed_percent), 30);
        second_half.speed_percent = speed_percent;
        split.videos[0].clips.push(second_half);
        let mixed_from = |project: &Project, frame: i64| {
            let project = Arc::new(project.clone());
            let mut mixer = AudioMixer::new(&dir.0, project, video_id).expect("mixer");
            let mut samples = vec![0.0; second * 2 - second * frame as usize / 30];
            mixer.seek(frame).expect("seek");
            for chunk in samples.chunks_mut(1024) {
                mixer.fill(chunk).expect("fill");
            }
            samples
        };

        let whole = mixed_from(&project, 0);
        let later = mixed_from(&project, 41);
        let halves = mixed_from(&split, 0);

        assert!(whole[second * 41 / 30..] == later[..], "{speed_percent}%");
        assert!(whole == halves, "{speed_percent}%");
        let left: Vec<f32> = whole.iter().step_by(2).copied().collect();
        let rises = left[4800..]
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count();
        let hertz = rises as f32 * SAMPLE_RATE as f32 / (left.len() - 4800) as f32;
        assert!((hertz - 440.0).abs() < 5.0, "{speed_percent}%: {hertz} Hz");
    }
}

// A clip slowed to 0.1x that reaches the end of its source keeps its tone to the last sample.
// GIVEN a 0.6 second clip of a 440 Hz tone at 10 %, the whole of its source
// WHEN its last 0.2 seconds are mixed
// THEN each 10 ms of them reaches the loudness of the tone AND no two samples jump apart
#[test]
fn a_slowed_clip_keeps_its_tone_to_the_end_of_the_source() {
    let dir = TempDir::new("slowed-end");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.5*sin(440*2*PI*t):s=48000:d=0.6",
        &dir.file("tone.wav"),
    );
    let mut project = project_with(PathBuf::from("tone.wav"));
    project.media[0].duration = 600_000;
    project.videos[0].clips[0].duration = 180;
    project.videos[0].clips[0].speed_percent = 10;
    let video_id = project.videos[0].video_id;
    let mut mixer = AudioMixer::new(&dir.0, Arc::new(project), video_id).expect("mixer");

    let mut samples = vec![0.0; SAMPLE_RATE as usize / 5 * 2];
    mixer.seek(174).expect("seek");
    mixer.fill(&mut samples).expect("fill");

    let left: Vec<f32> = samples.iter().step_by(2).copied().collect();
    let quietest = left
        .chunks(SAMPLE_RATE as usize / 100)
        .map(|part| {
            part.iter()
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
        })
        .fold(f32::MAX, f32::min);
    // One channel spreads over two, so the tone of 0.5 plays at 0.35 in each.
    assert!(quietest > 0.33, "{quietest}");
    // A 440 Hz tone of this loudness moves by 0.020 between two samples.
    assert!(left.windows(2).all(|pair| (pair[1] - pair[0]).abs() < 0.04));
}

// Muting the main track takes the sound of every clip and leaves the music.
// GIVEN a clip and music of a loud tone and the main track muted
// WHEN the first second is mixed
// THEN the music is heard AND muting the music track too makes it silent
#[test]
fn a_muted_main_track_leaves_the_music() {
    let dir = TempDir::new("muted-track");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.5*sin(440*2*PI*t):s=48000:d=2",
        &dir.file("tone.wav"),
    );
    let mut project = project_with(PathBuf::from("tone.wav"));
    let media_id = project.media[0].media_id;
    project.videos[0].music.push(MusicClip {
        music_id: MusicId::new(),
        media_id,
        start: 0,
        duration: 30,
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
    });
    project.videos[0].tracks.main.is_muted = true;
    let video_id = project.videos[0].video_id;
    let loudest = |project: &Project| {
        let project = Arc::new(project.clone());
        let mut mixer = AudioMixer::new(&dir.0, project, video_id).expect("mixer");
        let mut samples = vec![0.0; SAMPLE_RATE as usize * 2];
        mixer.seek(0).expect("seek");
        mixer.fill(&mut samples).expect("fill");
        samples
            .iter()
            .fold(0.0_f32, |most, sample| most.max(sample.abs()))
    };

    assert!(loudest(&project) > 0.1);
    project.videos[0].tracks.music = vec![editor_core::Track {
        is_muted: true,
        ..Default::default()
    }];
    assert!(loudest(&project) == 0.0);
}

// Overlapping sound saved on one track opens on two tracks and sounds the same.
// GIVEN a saved project with two tones that overlap on one half-volume track
// WHEN it is opened and both are mixed
// THEN the later tone is on the next track AND the samples are equal
#[test]
fn overlapping_sound_of_an_old_project_opens_on_two_tracks_and_sounds_the_same() {
    let dir = TempDir::new("overlap");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.3*sin(440*2*PI*t):s=48000:d=2",
        &dir.file("tone.wav"),
    );
    let mut project = project_with(PathBuf::from("tone.wav"));
    let media_id = project.media[0].media_id;
    for start in [0, 12] {
        project.videos[0].music.push(MusicClip {
            music_id: MusicId::new(),
            media_id,
            start,
            duration: 18,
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
        });
    }
    project.videos[0].tracks.music = vec![editor_core::Track {
        volume_percent: 50,
        ..Default::default()
    }];
    save_project(&dir.0, &project).expect("save");
    let video_id = project.videos[0].video_id;
    let mixed = |project: &Project| {
        let project = Arc::new(project.clone());
        let mut mixer = AudioMixer::new(&dir.0, project, video_id).expect("mixer");
        let mut samples = vec![0.0_f32; SAMPLE_RATE as usize * 2];
        mixer.seek(0).expect("seek");
        mixer.fill(&mut samples).expect("fill");
        samples
    };

    let opened = load_project(&dir.0).expect("load");

    let tracks: Vec<u32> = opened.videos[0].music.iter().map(|m| m.track).collect();
    assert_eq!(tracks, [0, 1]);
    assert!(mixed(&opened) == mixed(&project));
}

// A fade is heard as a ramp at its end of the clip.
// GIVEN a 30 frame clip of a loud tone with a half second fade at each end
// WHEN its second is mixed
// THEN it starts and ends near silence AND is loud in the middle
#[test]
fn a_fade_comes_up_and_dies_away() {
    let dir = TempDir::new("fade");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.8*sin(440*2*PI*t):s=48000:d=2",
        &dir.file("tone.wav"),
    );
    let mut project = project_with(PathBuf::from("tone.wav"));
    let clip = &mut project.videos[0].clips[0];
    (clip.fade_in, clip.fade_out) = (15, 15);
    let video_id = project.videos[0].video_id;
    let mut mixer = AudioMixer::new(&dir.0, Arc::new(project), video_id).expect("mixer");

    let mut samples = vec![0.0; SAMPLE_RATE as usize * 2];
    mixer.seek(0).expect("seek");
    mixer.fill(&mut samples).expect("fill");

    let loudest = |part: usize| {
        let length = samples.len() / 20;
        samples[part * length..(part + 1) * length]
            .iter()
            .fold(0.0_f32, |most, sample| most.max(sample.abs()))
    };
    assert!(loudest(0) < 0.15, "{}", loudest(0));
    // The mono tone plays 3 dB down in each of the two channels.
    assert!(loudest(10) > 0.5, "{}", loudest(10));
    assert!(loudest(19) < 0.15, "{}", loudest(19));
}

// Every codec the computer offers writes a file that plays with sound in sync.
// GIVEN 60 gray pictures at 30 fps and a tone that starts at frame 30
// WHEN they are exported with each available codec
// THEN the file has 2 s, 320x576, the asked codec and no part file
// AND its tone starts within one frame of frame 30
#[test]
fn an_export_holds_its_pictures_and_sound_in_sync() {
    let dir = TempDir::new("export");
    let codecs = available_codecs(false);
    assert!(!codecs.is_empty(), "this computer encodes no video codec");

    for video_codec in codecs {
        let settings = settings(video_codec);
        let path = dir.file(&format!("{video_codec:?}.{}", settings.file_extension()));
        export(&path, &settings);

        let media = probe(&path).expect("probe");
        assert_eq!((media.width, media.height), (320, 576), "{video_codec:?}");
        let micros = media.time_base.ticks_to_micros(media.duration);
        assert!(
            (micros - 2_000_000).abs() <= 34_000,
            "{video_codec:?} lasts {micros} us"
        );
        let expected = match video_codec {
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
            VideoCodec::Av1 => "av1",
            VideoCodec::Vp9 => "vp9",
        };
        assert_eq!(codec_name(&path), expected);
        assert_eq!(
            Decoder::open(&path)
                .and_then(|mut d| d.frame_at(0))
                .map(|f| f.width)
                .ok(),
            Some(320)
        );

        let onset = beep_onset(&dir.0, &path);
        let wanted = BEEP_FRAME as usize * SAMPLES_PER_FRAME;
        assert!(
            onset.abs_diff(wanted) <= SAMPLES_PER_FRAME,
            "{video_codec:?} starts the tone at sample {onset}, not {wanted}"
        );
    }

    assert!(fs::read_dir(&dir.0).expect("dir").all(|entry| {
        !entry
            .expect("entry")
            .path()
            .to_string_lossy()
            .ends_with(".part")
    }));
}

// An HDR export is tagged as HLG in BT.2020.
// GIVEN 10-bit pictures and a codec that can encode HDR here
// WHEN they are exported
// THEN the file is HDR, 10 bit, bt2020nc with arib-std-b67
#[test]
fn an_hdr_export_is_tagged_as_hlg() {
    let dir = TempDir::new("hdr");
    let Some(&video_codec) = available_codecs(true).first() else {
        return;
    };
    let settings = ExportSettings {
        is_hdr: true,
        ..settings(video_codec)
    };
    let path = dir.file("hdr.mp4");
    export(&path, &settings);

    assert!(probe(&path).expect("probe").is_hdr);
    let tags = ffprobe(
        &path,
        "stream=pix_fmt,color_space,color_transfer,color_primaries",
    );
    assert_eq!(tags, "yuv420p10le,bt2020nc,arib-std-b67,bt2020");
    let picture = Decoder::open(&path)
        .and_then(|mut decoder| decoder.frame_at(0))
        .expect("frame");
    assert_eq!(picture.layout, PixelLayout::P010);
}

// An export that is not finished leaves nothing behind.
// GIVEN an exporter that took one picture
// WHEN it is dropped
// THEN neither the file nor its part file exists
#[test]
fn a_dropped_export_leaves_no_file() {
    let dir = TempDir::new("dropped");
    let settings = settings(available_codecs(false)[0]);
    let path = dir.file("half.mp4");
    let mut exporter = Exporter::create(&path, &settings).expect("create");
    exporter.push_video(&gray(&settings, 0)).expect("picture");
    assert_eq!(fs::read_dir(&dir.0).expect("dir").count(), 1);

    drop(exporter);

    assert_eq!(fs::read_dir(&dir.0).expect("dir").count(), 0);
}

// A link planted in the export folder is never written through or replaced.
// GIVEN links at "film.mp4" and "film.mp4.part" that point at "diary.txt"
// WHEN an export to "film.mp4" runs to its end
// THEN it fails, "diary.txt" is unchanged, both links stay and no other file is left
#[cfg(unix)]
#[test]
fn a_planted_link_stays_untouched() {
    let dir = TempDir::new("link");
    let diary = dir.file("diary.txt");
    fs::write(&diary, "private").expect("write");
    for link in ["film.mp4", "film.mp4.part"] {
        std::os::unix::fs::symlink(&diary, dir.file(link)).expect("link");
    }
    let settings = settings(available_codecs(false)[0]);
    let mut exporter = Exporter::create(&dir.file("film.mp4"), &settings).expect("create");
    exporter.push_video(&gray(&settings, 0)).expect("picture");

    assert!(exporter.finish().is_err());

    assert_eq!(fs::read_to_string(&diary).expect("diary"), "private");
    for link in ["film.mp4", "film.mp4.part"] {
        assert_eq!(fs::read_link(dir.file(link)).expect("still a link"), diary);
    }
    assert_eq!(fs::read_dir(&dir.0).expect("dir").count(), 3);
}

fn project_with(file: PathBuf) -> Project {
    let mut project = Project::new("test");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "clip".into(),
        file,
        time_base: TimeBase::MICROS,
        duration: 2_000_000,
        width: 320,
        height: 240,
        has_audio: true,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    project.videos[0].clips.push(Clip::new(media_id, 0, 30));

    project
}

fn settings(video_codec: VideoCodec) -> ExportSettings {
    ExportSettings {
        content: Content::VideoWithSound,
        width: 320,
        height: 576,
        frame_rate: FrameRate::THIRTY,
        video_codec,
        audio_codec: if video_codec == VideoCodec::Vp9 {
            AudioCodec::Opus
        } else {
            AudioCodec::Aac
        },
        quality_percent: 75,
        video_bit_rate: None,
        audio_bit_rate: 192_000,
        is_hdr: false,
        is_loudness_even: false,
        still_frame: 0,
    }
}

fn gray(settings: &ExportSettings, frame: i64) -> VideoFrame {
    let pixels = (settings.width * settings.height) as usize;
    let level = 40 + 3 * frame as u8;
    let (layout, luma, chroma) = if settings.is_hdr {
        let luma = [0, level].repeat(pixels);
        (PixelLayout::P010, luma, [0, 128].repeat(pixels / 2))
    } else {
        (
            PixelLayout::Nv12,
            vec![level; pixels],
            vec![128; pixels / 2],
        )
    };

    VideoFrame {
        width: settings.width,
        height: settings.height,
        layout,
        color: editor_core::ColorInfo {
            matrix: Matrix::Bt709,
            transfer: editor_core::Transfer::Sdr,
            is_full_range: false,
        },
        rotation: Rotation::None,
        ticks: 0,
        luma,
        chroma,
    }
}

fn export(path: &Path, settings: &ExportSettings) {
    let mut exporter = Exporter::create(path, settings).expect("create");

    for frame in 0..FRAMES {
        exporter
            .push_video(&gray(settings, frame))
            .expect("picture");

        let samples: Vec<f32> = (0..SAMPLES_PER_FRAME)
            .flat_map(|index| {
                let value = if frame < BEEP_FRAME {
                    0.0
                } else {
                    (index as f32 * 0.13).sin() * 0.5
                };
                [value, value]
            })
            .collect();
        exporter.push_audio(&samples).expect("sound");
    }

    exporter.finish().expect("finish");
}

/// The first sample pair of the exported sound that is loud.
fn beep_onset(dir: &Path, path: &Path) -> usize {
    let raw = dir.join("sound.raw");
    ffmpeg(
        &format!("-i {} -vn -f f32le -ac 2 -ar 48000", path.display()),
        &raw,
    );
    let bytes = fs::read(&raw).expect("raw sound");

    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .position(|pair| f32::from_le_bytes([pair[0], pair[1], pair[2], pair[3]]).abs() > 0.1)
        .expect("a tone")
}

fn ffprobe(path: &Path, entries: &str) -> String {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            entries,
        ])
        .args(["-of", "csv=p=0"])
        .arg(path)
        .output()
        .expect("the ffprobe command");

    String::from_utf8_lossy(&output.stdout)
        .trim()
        .trim_end_matches(',')
        .to_string()
}

fn codec_name(path: &Path) -> String {
    ffprobe(path, "stream=codec_name")
}

// A transparent picture keeps its alpha for drawing over others.
// GIVEN a PNG of red at half alpha
// WHEN it is decoded with alpha
// THEN the picture is RGBA with the color multiplied by the alpha
#[test]
fn a_transparent_png_keeps_its_alpha() {
    let dir = TempDir::new("alpha");
    ffmpeg(
        "-f lavfi -i color=c=red:s=16x16,format=rgba,colorchannelmixer=aa=0.5 -frames:v 1",
        &dir.file("half.png"),
    );

    let mut decoder = Decoder::open_with_alpha(&dir.file("half.png")).expect("a PNG");
    let picture = decoder.frame_at(0).expect("a picture");

    assert_eq!(picture.layout, PixelLayout::Rgba);
    let [red, green, blue, alpha] = picture.luma[..4] else {
        panic!("no pixel");
    };
    assert!(
        alpha.abs_diff(128) <= 1 && red.abs_diff(alpha) <= 2,
        "{red} {alpha}"
    );
    assert_eq!((green, blue), (0, 0));
}

// A changed clip keeps its original speech.
// GIVEN a silent 320x240 picture of 2 s and a 3 s file with a beep over another picture
// WHEN the sound of the second is put on the first
// THEN the new file has the first picture, sound, and the length of the picture
#[test]
fn a_file_takes_the_sound_of_another() {
    let dir = TempDir::new("sound-of");
    ffmpeg(
        "-f lavfi -i color=white:s=320x240:r=30:d=2 -c:v libx264 -pix_fmt yuv420p",
        &dir.file("picture.mp4"),
    );
    ffmpeg(
        "-f lavfi -i color=black:s=160x120:r=30:d=3 -f lavfi -i sine=f=440:r=48000:d=3 \
         -c:v libx264 -pix_fmt yuv420p -c:a aac",
        &dir.file("sound.mp4"),
    );

    with_sound_of(
        &dir.file("picture.mp4"),
        &dir.file("sound.mp4"),
        &dir.file("new.mp4"),
    )
    .expect("a new file");

    let new = probe(&dir.file("new.mp4")).expect("the new file");
    assert!(new.has_audio);
    assert_eq!((new.width, new.height), (320, 240));
    let micros = new.time_base.ticks_to_micros(new.duration);
    assert!((1_900_000..=2_100_000).contains(&micros), "{micros}");
}

// Ducked music falls while a voice speaks, comes back after, and a seek changes no sample.
// GIVEN a clip that sounds from 3 s to 4 s of 8 s and ducked music of a steady tone
// WHEN the video is mixed from the start and again from 3.5 s
// THEN the music is under half while the voice speaks AND full before and well after it
// AND both mixes have the same samples from 3.5 s
// AND the check finds the music heard at 100 percent and not at 10, and a silent end once it stops
#[test]
fn ducked_music_falls_under_a_voice_and_a_seek_changes_nothing() {
    let dir = TempDir::new("duck");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.5*sin(440*2*PI*t)*between(t\\,3\\,4):s=48000:d=8",
        &dir.file("voice.wav"),
    );
    ffmpeg(
        "-f lavfi -i aevalsrc=0.4*sin(220*2*PI*t):s=48000:d=8",
        &dir.file("music.wav"),
    );
    let mut project = project_with(PathBuf::from("voice.wav"));
    let voice = project.media[0].clone();
    let music = Media {
        media_id: MediaId::new(),
        file: PathBuf::from("music.wav"),
        ..voice.clone()
    };
    let video = &mut project.videos[0];
    video.clips = vec![Clip::new(voice.media_id, 0, 240)];
    video.music.push(MusicClip {
        music_id: MusicId::new(),
        media_id: music.media_id,
        start: 0,
        duration: 240,
        source_start: 0,
        volume_percent: 100,
        fade_in: 0,
        fade_out: 0,
        track: 0,
        is_ducked: true,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    });
    project.media.push(music);
    let video_id = video.video_id;
    let mixed = |project: &Project, from: i64| {
        let project = Arc::new(project.clone());
        let mut mixer = AudioMixer::new(&dir.0, project, video_id).expect("mixer");
        let mut samples = vec![0.0_f32; (240 - from) as usize * SAMPLES_PER_FRAME * 2];
        mixer.seek(from).expect("seek");
        mixer.fill(&mut samples).expect("fill");
        samples
    };

    let ducked = mixed(&project, 0);
    let seeked = mixed(&project, 105);
    project.videos[0].clips[0].is_muted = true;
    let alone = mixed(&project, 0);

    let loudest = |samples: &[f32], seconds: std::ops::Range<usize>| {
        let pair = SAMPLE_RATE as usize * 2;
        samples[seconds.start * pair..seconds.end * pair]
            .iter()
            .fold(0.0_f32, |most, sample| most.max(sample.abs()))
    };
    assert!(loudest(&ducked, 1..2) == loudest(&alone, 1..2));
    assert!(loudest(&ducked, 7..8) == loudest(&alone, 7..8));
    // The voice is at 0.5, the ducked music at a quarter of 0.4.
    assert!(loudest(&ducked, 3..4) < 0.61);
    assert!(loudest(&alone, 3..4) == loudest(&alone, 1..2));
    assert!(ducked[105 * SAMPLES_PER_FRAME * 2..] == seeked[..]);

    // What the check before export hears of the same video.
    project.videos[0].clips[0].is_muted = false;
    let heard = |project: &Project| {
        balance(&dir.0, &Arc::new(project.clone()), video_id, Some(-14.0)).expect("balance")
    };
    let full = heard(&project);
    assert!(full.music_under_voice_db.is_some_and(|db| db < 22.0));
    assert!(full.end_under_lu.is_some_and(|lu| lu < 15.0));
    project.videos[0].music[0].volume_percent = 10;
    assert!(
        heard(&project)
            .music_under_voice_db
            .is_some_and(|db| db > 22.0)
    );
    project.videos[0].music[0].duration = 150;
    assert!(heard(&project).end_under_lu.is_some_and(|lu| lu > 15.0));
}

// Noise removal quiets a steady noise and keeps the tone over it, and moves nothing in time.
// GIVEN 6 s of faint noise with a loud tone from 3 s to 4 s
// WHEN the clip is mixed with noise removal
// THEN the noise before the tone is at most half as strong
// AND the tone keeps most of its strength and still starts at 3 s
#[test]
fn noise_removal_quiets_the_noise_and_keeps_the_timing() {
    let dir = TempDir::new("denoise");
    ffmpeg(
        "-f lavfi -i aevalsrc=0.04*(random(0)-0.5)+0.4*sin(440*2*PI*t)*between(t\\,3\\,4):s=48000:d=6",
        &dir.file("noisy.wav"),
    );
    let mut project = project_with(PathBuf::from("noisy.wav"));
    let video = &mut project.videos[0];
    video.clips = vec![Clip::new(project.media[0].media_id, 0, 180)];
    let video_id = video.video_id;
    let mixed = |project: &Project| {
        let project = Arc::new(project.clone());
        let mut mixer = AudioMixer::new(&dir.0, project, video_id).expect("mixer");
        let mut samples = vec![0.0_f32; 180 * SAMPLES_PER_FRAME * 2];
        mixer.seek(0).expect("seek");
        mixer.fill(&mut samples).expect("fill");
        samples
    };

    let noisy = mixed(&project);
    project.videos[0].clips[0].is_denoised = true;
    let cleaned = mixed(&project);

    let pair = SAMPLE_RATE as usize * 2;
    let strength = |samples: &[f32]| samples.iter().map(|sample| sample * sample).sum::<f32>();
    let pause = pair..pair * 2;
    assert!(strength(&cleaned[pause.clone()]) < strength(&noisy[pause]) / 4.0);
    let tone = pair * 16 / 5..pair * 19 / 5;
    assert!(strength(&cleaned[tone.clone()]) > strength(&noisy[tone]) / 2.0);
    let start = |samples: &[f32]| samples.iter().position(|sample| sample.abs() > 0.2);
    assert!(start(&cleaned).unwrap_or(0).abs_diff(pair * 3) < 960);
}

// Unmarked video has the same colors here and on Android; a marked file keeps its mark.
// GIVEN videos without a color matrix of the shapes where the two can differ, and marked ones
// WHEN a frame of each is decoded
// THEN only a frame that fits 720 by 576, lying or standing, is read as BT.601
// AND a marked file is read as it is marked
#[test]
fn unmarked_video_gets_the_matrix_of_android() {
    let dir = TempDir::new("matrix");
    for (name, size, mark, expected) in [
        ("wide", "854x478", "", Matrix::Bt709),
        ("narrow", "404x720", "", Matrix::Bt601),
        ("vga", "640x480", "", Matrix::Bt601),
        ("dvd", "720x478", "", Matrix::Bt601),
        ("hd", "1280x720", "", Matrix::Bt709),
        (
            "marked-601",
            "854x478",
            "-colorspace smpte170m",
            Matrix::Bt601,
        ),
        ("marked-709", "404x720", "-colorspace bt709", Matrix::Bt709),
    ] {
        let path = dir.file(&format!("{name}.mp4"));
        ffmpeg(
            &format!("-f lavfi -i color=red:s={size}:d=0.1 -pix_fmt yuv420p {mark}"),
            &path,
        );

        let picture = Decoder::open(&path)
            .and_then(|mut decoder| decoder.frame_at(0))
            .expect("frame");

        assert_eq!(picture.color.matrix, expected, "{name}");
    }
}

/// GIVEN a transition sound WHEN it is played by itself THEN it is heard and then ends.
#[test]
fn a_transition_sound_is_heard_by_itself() {
    let mut mixer = AudioMixer::of_swoosh(TransitionKind::Whip, 400_000);
    let mut second = vec![0.0; SAMPLE_RATE as usize * 2];

    mixer.fill(&mut second).expect("the sound");
    assert!(second.iter().any(|sample| sample.abs() > 0.01));

    mixer.fill(&mut second).expect("the silence after it");
    assert!(second.iter().all(|sample| *sample == 0.0));
}

/// Puts the box a camera writes for Apple Log into the video description of a MOV.
/// The index must follow the pictures, as ffmpeg writes it, so that no offset moves.
fn mark_apple_log(path: &Path) {
    let mut bytes = fs::read(path).expect("clip");
    let mut mark = 35_u32.to_be_bytes().to_vec();
    mark.extend(b"logscom.apple.rec2020.apple-log");
    let mut at = 0;
    for name in ["moov", "trak", "mdia", "minf", "stbl", "stsd", "avc1"] {
        at += bytes[at..]
            .windows(4)
            .position(|found| found == name.as_bytes())
            .expect("box");
        let size_at = at - 4;
        let size = u32::from_be_bytes(bytes[size_at..at].try_into().expect("size"));
        bytes[size_at..at].copy_from_slice(&(size + 35).to_be_bytes());
        if name == "avc1" {
            let end = size_at + size as usize;
            bytes.splice(end..end, mark.iter().copied());
        }
    }
    fs::write(path, bytes).expect("marked clip");
}

// Apple Log is known by the mark in the file, never by how grey it looks.
// GIVEN a video, the same video with a camera's Apple Log mark, and one whose mark lies about
// its size
// WHEN each is opened
// THEN only the honestly marked one decodes as Apple Log
#[test]
fn apple_log_is_read_from_the_files_mark() {
    let dir = TempDir::new("apple-log");
    let (plain, marked, lying) = (
        dir.file("plain.mov"),
        dir.file("marked.mov"),
        dir.file("lying.mov"),
    );
    ffmpeg("-f lavfi -i color=gray:s=64x64:d=0.2 -c:v libx264", &plain);
    fs::copy(&plain, &marked).expect("copy");
    mark_apple_log(&marked);
    let mut bytes = fs::read(&marked).expect("marked");
    let mark = bytes
        .windows(4)
        .position(|found| found == b"logs")
        .expect("mark");
    bytes[mark - 4..mark].copy_from_slice(&u32::MAX.to_be_bytes());
    fs::write(&lying, bytes).expect("lying");

    let transfer = |path: &Path| {
        let mut decoder = Decoder::open(path)?;
        anyhow::Ok(decoder.frame_at(0)?.color.transfer)
    };

    assert_eq!(transfer(&plain).expect("plain"), editor_core::Transfer::Sdr);
    assert_eq!(
        transfer(&marked).expect("marked"),
        editor_core::Transfer::AppleLog
    );
    // FFmpeg may refuse such a file; it must not be taken for a marked one, or crash the walk.
    assert_ne!(transfer(&lying).ok(), Some(editor_core::Transfer::AppleLog));
}
