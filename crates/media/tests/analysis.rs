use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use editor_core::{MediaId, TimeBase};
use editor_media::{
    Analysis, LOCAL_MODELS, Model, Span, SpeechOptions, Transcript, Word, analyze, download,
    fillers, pauses, repeats,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("editor-analysis-{}-{name}", std::process::id()));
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

fn run(path: &Path) -> Analysis {
    analyze(path, None, &AtomicBool::new(false), &mut |_| {}).expect("analysis")
}

fn millis(analysis: &Analysis, ticks: i64) -> i64 {
    analysis.time_base.ticks_to_micros(ticks) / 1000
}

// Beats of music are found where they sound.
// GIVEN 12 s of clicks every 600 ms, the first at 300 ms
// WHEN the file is analysed
// THEN the tempo is 100 beats per minute
// AND every beat is within 25 ms of a click
#[test]
fn a_click_track_gives_its_beats() {
    let dir = TempDir::new("beats");
    ffmpeg(
        r"-f lavfi -i aevalsrc=if(lt(mod(t+0.3\,0.6)\,0.02)\,0.8*sin(2*PI*1000*t)\,0):d=12",
        &dir.file("clicks.wav"),
    );

    let analysis = run(&dir.file("clicks.wav"));
    let beats = analysis.beats.as_ref().expect("beats");

    assert!((beats.tempo_bpm - 100.0).abs() < 1.0, "{}", beats.tempo_bpm);
    assert!(beats.beats.len() >= 18, "{}", beats.beats.len());
    for &beat in &beats.beats {
        let at = millis(&analysis, beat);
        let off = (at - 300).rem_euclid(600);
        assert!(off.min(600 - off) <= 25, "a beat at {at} ms");
    }
}

// Cuts are found on the exact frame, and a flash is not a cut.
// GIVEN 2 s of red with one white frame, then 2 s of green, then 2 s of blue
// WHEN the file is analysed
// THEN there are three scenes, cut at 2 s and 4 s
// AND each is measured, red being warm and blue cold
// AND the stored result reads back, but not under another version
#[test]
fn three_colors_give_two_cuts() {
    let dir = TempDir::new("scenes");
    ffmpeg(
        r"-f lavfi -i color=red:s=320x240:r=30:d=2 -f lavfi -i color=green:s=320x240:r=30:d=2
          -f lavfi -i color=blue:s=320x240:r=30:d=2
          -filter_complex [0][1][2]concat=n=3,drawbox=c=white:t=fill:enable=eq(n\,30)
          -c:v libx264 -pix_fmt yuv420p",
        &dir.file("colors.mp4"),
    );

    let analysis = run(&dir.file("colors.mp4"));
    let spans: Vec<(i64, i64)> = analysis
        .scenes
        .iter()
        .map(|scene| {
            (
                millis(&analysis, scene.span.start),
                millis(&analysis, scene.span.end),
            )
        })
        .collect();
    assert_eq!(spans, [(0, 2000), (2000, 4000), (4000, 6000)]);

    let warmth: Vec<f32> = analysis
        .scenes
        .iter()
        .map(|scene| scene.picture.as_ref().expect("picture").warmth_percent)
        .collect();
    assert!(warmth[0] > 50.0 && warmth[2] < -50.0, "{warmth:?}");

    let mut stored = serde_json::to_value(&analysis).expect("json");
    let read = |value: &serde_json::Value| Analysis::from_json(value.to_string().as_bytes());
    assert!(read(&stored).is_some());
    stored["version"] = 99.into();
    assert!(read(&stored).is_none());
}

// Silence between sounds becomes ranges to cut.
// GIVEN 9 s of a tone that stops for the last second of every three
// WHEN pauses of at least 500 ms are asked for, keeping 100 ms at each end
// THEN there are three, the first from 2.1 s to 2.9 s
// AND the loudness of the sound is measured
#[test]
fn a_tone_with_gaps_gives_the_pauses() {
    let dir = TempDir::new("pauses");
    ffmpeg(
        r"-f lavfi -i aevalsrc=if(lt(mod(t\,3)\,2)\,0.3*sin(2*PI*440*t)\,0):d=9",
        &dir.file("tone.wav"),
    );

    let analysis = run(&dir.file("tone.wav"));
    let cuts = pauses(&analysis.quiet, &[], analysis.time_base, 500_000, 100_000);

    assert_eq!(cuts.len(), 3, "{cuts:?}");
    for (cut, gap) in cuts.iter().zip(0..) {
        let start = millis(&analysis, cut.start);
        let end = millis(&analysis, cut.end);
        assert!((start - 2100 - gap * 3000).abs() <= 30, "from {start} ms");
        assert!((end - 2900 - gap * 3000).abs() <= 30, "to {end} ms");
    }

    let sound = analysis.scenes[0].sound.as_ref().expect("sound");
    let loudness = sound.loudness_lufs.expect("loudness");
    assert!((-16.0..-12.0).contains(&loudness), "{loudness}");
}

// Fillers and earlier takes are found in the words.
// GIVEN the words "э-э мы берём мы берём кофе ну и всё", with a pause only around no "ну"
// WHEN fillers and repeats are asked for
// THEN "э-э" is a filler, and "ну" inside the phrase is not
// AND the first "мы берём" is a repeat
#[test]
fn fillers_and_repeats_are_found() {
    let words: Vec<Word> = "Э-э, мы берём мы берём кофе ну и всё."
        .split(' ')
        .zip(0..)
        .map(|(text, index)| Word {
            start: index * 400_000,
            end: index * 400_000 + 350_000,
            text: text.to_owned(),
            confidence: 1.0,
        })
        .collect();
    let span = |start, end| Span { start, end };

    assert_eq!(fillers(&words, TimeBase::MICROS), [span(0, 350_000)]);
    assert_eq!(repeats(&words), [span(400_000, 1_200_000)]);
}

// A file that cannot be read, or a cancelled analysis, is an error.
// GIVEN a file of random text and a sound file
// WHEN the text is analysed, and the sound with cancel already asked for
// THEN both are errors
#[test]
fn a_broken_file_and_a_cancel_are_errors() {
    let dir = TempDir::new("broken");
    fs::write(dir.file("broken.mp4"), "not a video".repeat(100)).expect("write");
    ffmpeg("-f lavfi -i sine=d=1", &dir.file("tone.wav"));
    let analyze_with = |name: &str, is_cancelled: bool| {
        analyze(
            &dir.file(name),
            None,
            &AtomicBool::new(is_cancelled),
            &mut |_| {},
        )
    };

    assert!(analyze_with("broken.mp4", false).is_err());
    assert!(analyze_with("tone.wav", true).is_err());
}

// A downloaded model is kept only when it is the expected file, and only https is used.
// GIVEN a model of 3 bytes with the checksum of "abc"
// WHEN a download finds "abd" already fetched, then "abc", then has an http address
// THEN "abd" is refused and removed, and "abc" is saved under the model's name
// AND the http address is refused without a connection
#[test]
fn a_model_is_checked_before_it_is_kept() {
    let dir = TempDir::new("models");
    let mut model = Model {
        name: "test",
        file: "model.bin",
        size: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        url: "https://example.invalid/model.bin",
    };
    let fetch = |model: &Model| download(model, &dir.0, &AtomicBool::new(false), &mut |_| {});

    fs::write(dir.file("model.bin.part"), "abd").expect("write");
    assert!(fetch(&model).is_err());
    assert!(!dir.file("model.bin.part").exists() && !dir.file("model.bin").exists());

    fs::write(dir.file("model.bin.part"), "abc").expect("write");
    assert_eq!(fetch(&model).expect("saved"), dir.file("model.bin"));

    fs::remove_file(dir.file("model.bin")).expect("remove");
    let server = TcpListener::bind("127.0.0.1:0").expect("listener");
    server.set_nonblocking(true).expect("nonblocking");
    let address = server.local_addr().expect("address");
    model.url = format!("http://{address}/model.bin").leak();
    assert!(fetch(&model).is_err());
    assert!(server.accept().is_err(), "the server was asked");
}

// Speech on the computer gives words with times, in the language that was spoken.
// GIVEN a speech model and a recording, named in EDITOR_SPEECH_MODEL and EDITOR_SPEECH_SAMPLE
// WHEN the recording is analysed with speech
// THEN there are words, each ending after it starts and in order
#[test]
#[ignore = "needs a model file: see LOCAL_MODELS"]
fn speech_gives_words_with_times() {
    let variable = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let speech = SpeechOptions {
        cache_folder: None,
        on_piece: None,
        is_background: false,
        model: variable("EDITOR_SPEECH_MODEL"),
        language: None,
        own_language: None,
    };
    assert!(LOCAL_MODELS.iter().any(|model| {
        speech
            .model
            .file_name()
            .is_some_and(|file| file == model.file)
    }));

    let started = std::time::Instant::now();
    let analysis = analyze(
        &variable("EDITOR_SPEECH_SAMPLE"),
        Some(&speech),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .expect("analysis");

    let transcript = analysis.transcript.as_ref().expect("transcript");
    println!(
        "{} s of work for {} ms of sound, language {}",
        started.elapsed().as_secs_f32(),
        millis(&analysis, analysis.duration),
        transcript.language
    );
    for word in &transcript.words {
        println!(
            "{}\t{}\t{:.2}\t{}",
            millis(&analysis, word.start),
            millis(&analysis, word.end),
            word.confidence,
            word.text
        );
    }
    assert!(!transcript.words.is_empty());
    assert!(transcript.words.iter().all(|word| word.start < word.end));
    assert!(
        transcript
            .words
            .windows(2)
            .all(|pair| pair[0].start <= pair[1].start)
    );
}

// GIVEN a recording with speech and an installed Whisper model
// WHEN recognition is interrupted after a piece and resumed, then a cache file is damaged
// THEN both retries produce the same transcript as one uninterrupted run
#[test]
#[ignore = "needs EDITOR_SPEECH_MODEL and EDITOR_SPEECH_SAMPLE"]
fn speech_cache_resumes_and_replaces_damaged_pieces() {
    let variable = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let dir = TempDir::new("speech-cache");
    let path = variable("EDITOR_SPEECH_SAMPLE");
    let cancel = AtomicBool::new(false);
    let stop_after_piece = |_, words: Vec<Word>| {
        if !words.is_empty() {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let mut speech = SpeechOptions {
        model: variable("EDITOR_SPEECH_MODEL"),
        language: None,
        own_language: None,
        cache_folder: None,
        on_piece: None,
        is_background: false,
    };
    let run = |options: &SpeechOptions<'_>, cancel: &AtomicBool| {
        analyze(&path, Some(options), cancel, &mut |_| {})
    };
    let expected = run(&speech, &cancel).expect("analysis").transcript;

    speech.cache_folder = Some(dir.0.clone());
    speech.on_piece = Some(&stop_after_piece);
    speech.is_background = true;
    assert!(run(&speech, &cancel).is_err());
    let piece = fs::read_dir(&dir.0)
        .expect("cache")
        .next()
        .expect("saved piece")
        .expect("entry")
        .path();
    let saved = fs::read(&piece).expect("read piece");
    let marked = [b" ", saved.as_slice()].concat();
    fs::write(&piece, &marked).expect("mark saved piece");

    speech.on_piece = None;
    speech.is_background = false;
    cancel.store(false, Ordering::Relaxed);
    let resumed = run(&speech, &cancel).expect("resumed analysis").transcript;
    let expected = serde_json::to_value(expected).expect("serialize transcript");
    assert!(
        serde_json::to_value(resumed).expect("serialize transcript") == expected,
        "resumed transcript differs"
    );
    assert!(fs::read(&piece).expect("reused piece") == marked);

    fs::write(&piece, b"broken").expect("damage piece");
    let repaired = run(&speech, &cancel).expect("repaired analysis").transcript;
    assert!(
        serde_json::to_value(repaired).expect("serialize transcript") == expected,
        "repaired transcript differs"
    );
    assert!(fs::read(&piece).expect("replaced piece") == saved);
}

// An analysis file from a foreign project is checked like the project file.
// GIVEN a saved analysis, one with a word that ends before it starts, and an analysis folder
//       that is a link out of the project
// WHEN each is loaded or saved
// THEN only the saved one is read
// AND nothing is written through the link
#[test]
fn a_damaged_or_linked_analysis_is_not_used() {
    let project = TempDir::new("untrusted");
    let outside = TempDir::new("outside");
    let media_id = MediaId::new();
    let word = |start, end| Word {
        start,
        end,
        text: "кофе".to_owned(),
        confidence: 1.0,
    };
    let analysis = |word| Analysis {
        version: 1,
        time_base: TimeBase::MICROS,
        duration: 1_000_000,
        scenes: Vec::new(),
        quiet: Vec::new(),
        beats: None,
        transcript: Some(Transcript {
            language: "ru".to_owned(),
            words: vec![word],
        }),
    };

    analysis(word(0, 500_000))
        .save(&project.0, media_id)
        .expect("saved");
    assert!(Analysis::load(&project.0, media_id).is_some());

    analysis(word(500_000, 0))
        .save(&project.0, media_id)
        .expect("saved");
    assert!(Analysis::load(&project.0, media_id).is_none());

    #[cfg(unix)]
    {
        fs::remove_dir_all(project.file("analysis")).expect("removed");
        std::os::unix::fs::symlink(&outside.0, project.file("analysis")).expect("linked");
        assert!(analysis(word(0, 1)).save(&project.0, media_id).is_err());
        assert_eq!(fs::read_dir(&outside.0).expect("read").count(), 0);
    }
}
