// Usage: measure <video>... (frame_at latency per file; export speed per codec from the first)

use std::path::Path;
use std::time::Instant;

use editor_core::{FrameRate, VideoFrame};
use editor_media::{
    AudioCodec, Content, Decoder, ExportSettings, Exporter, SAMPLE_RATE, VideoCodec,
    available_codecs, probe,
};

const SEQUENTIAL_SAMPLES: i64 = 240;
const RANDOM_SAMPLES: i64 = 60;
const EXPORT_FRAMES: usize = 150;
const EXPORT_RUNS: usize = 20;

fn main() -> anyhow::Result<()> {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    for path in &paths {
        measure_decode(Path::new(path))?;
    }
    if let Some(path) = paths.first() {
        measure_export(Path::new(path))?;
    }

    Ok(())
}

fn measure_decode(path: &Path) -> anyhow::Result<()> {
    let media = probe(path)?;
    let rate = FrameRate::THIRTY;
    let ticks_of = |frame: i64| {
        media
            .time_base
            .micros_to_ticks(rate.frames_to_micros(frame) + 100)
    };
    let frames = rate.micros_to_frames(media.time_base.ticks_to_micros(media.duration));
    let mut decoder = Decoder::open(path)?;

    let mut sequential = Vec::new();
    for frame in 1..=SEQUENTIAL_SAMPLES.min(frames - 1) {
        let started = Instant::now();
        decoder.frame_at(ticks_of(frame))?;
        sequential.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    let mut random = Vec::new();
    for sample in 0..RANDOM_SAMPLES {
        // A fixed walk that jumps both ways and lands all over the groups of pictures.
        let frame = (sample * 7919 + 13) % frames;
        let started = Instant::now();
        decoder.frame_at(ticks_of(frame))?;
        random.push(started.elapsed().as_secs_f64() * 1000.0);
    }

    let decoder_kind = if decoder.is_hardware() {
        "VA-API"
    } else {
        "software"
    };
    println!(
        "{}: {}x{} decoder {decoder_kind}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        media.width,
        media.height
    );
    report("  sequential frame_at ms", sequential);
    report("  random frame_at ms", random);

    Ok(())
}

fn report(label: &str, mut samples: Vec<f64>) {
    samples.sort_by(f64::total_cmp);
    let at = |percent: usize| samples[(samples.len() - 1) * percent / 100];
    println!(
        "{label}: n={} p50={:.2} p95={:.2}",
        samples.len(),
        at(50),
        at(95)
    );
}

fn measure_export(source: &Path) -> anyhow::Result<()> {
    let media = probe(source)?;
    let mut decoder = Decoder::open(source)?;
    let pictures = (0..EXPORT_FRAMES as i64)
        .map(|frame| {
            let micros = FrameRate::THIRTY.frames_to_micros(frame) + 100;
            decoder.frame_at(media.time_base.micros_to_ticks(micros))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let (width, height) = (pictures[0].width, pictures[0].height);
    let sound = vec![0.1; SAMPLE_RATE as usize / 30 * 2];
    let output = std::env::temp_dir().join("editor-media-measure");

    for video_codec in available_codecs(false) {
        let settings = ExportSettings {
            content: Content::VideoWithSound,
            width,
            height,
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
        };
        let mut speeds = Vec::new();
        let mut encoder = "";
        let mut bytes = 0;
        for _ in 0..EXPORT_RUNS {
            let started = Instant::now();
            encoder = export(&output, &settings, &pictures, &sound)?;
            speeds.push(EXPORT_FRAMES as f64 / started.elapsed().as_secs_f64());
            bytes = std::fs::metadata(&output)?.len();
        }
        println!(
            "export {video_codec:?} {width}x{height} with {encoder}: {bytes} bytes, estimated {}",
            settings.estimated_bytes(EXPORT_FRAMES as i64)
        );
        report("  frames per second", speeds);
    }
    std::fs::remove_file(output)?;

    Ok(())
}

fn export(
    path: &Path,
    settings: &ExportSettings,
    pictures: &[std::sync::Arc<VideoFrame>],
    sound: &[f32],
) -> anyhow::Result<&'static str> {
    let mut exporter = Exporter::create(path, settings)?;
    let encoder = exporter.encoder_name().unwrap_or_default();
    for picture in pictures {
        exporter.push_video(picture)?;
        exporter.push_audio(sound)?;
    }
    exporter.finish()?;

    Ok(encoder)
}
