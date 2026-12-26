use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use editor_core::{
    FrameRate, Keyframe, Media, MediaId, Project, Property, TrackKind, VideoId, media_path,
    value_at,
};

use crate::audio::{AudioReader, SAMPLE_RATE};
use crate::swoosh::Swoosh;

// Below this level the sum passes unchanged; above it, it bends towards 1 and never reaches past.
const KNEE: f32 = 0.9;
/// A short transition still gets a sound that the ear can follow.
const MIN_SWOOSH_SAMPLES: i64 = SAMPLE_RATE as i64 / 2;
const MAX_SPEED_PERCENT: u32 = 10_000;
/// Sample pairs between two looks at the envelope; the gain ramps over them, without clicks.
const ENVELOPE_STEP: usize = 128;
// A week: past any real source, and small enough for the time arithmetic.
const MAX_SOURCE_MICROS: i64 = 7 * 24 * 3600 * 1_000_000;

/// One clip that makes sound. Positions count sample pairs on the timeline.
struct Track {
    path: PathBuf,
    start: i64,
    end: i64,
    source_micros: i64,
    speed_percent: u32,
    envelope: Envelope,
    reader: Option<AudioReader>,
}

/// How loud a track is along its way.
struct Envelope {
    gain: f32,
    /// The volume of the track of the timeline, over the volume of what is on it.
    level: f32,
    /// Only those of the volume, in frames from the start of the track.
    keyframes: Vec<Keyframe>,
    /// Sample pairs.
    fade_in: i64,
    fade_out: i64,
}

impl Envelope {
    fn steady(gain: f32) -> Self {
        Self {
            gain,
            level: 1.0,
            keyframes: Vec::new(),
            fade_in: 0,
            fade_out: 0,
        }
    }

    /// The gain `at` sample pairs into a track of `length`.
    fn at(&self, at: i64, length: i64, frame_rate: FrameRate) -> f32 {
        let mut gain = self.gain;
        if !self.keyframes.is_empty() {
            let samples_per_frame = samples_at(frame_rate, 1).max(1);
            let frame = at / samples_per_frame;
            let value = |frame| {
                value_at(
                    &self.keyframes,
                    Property::VolumePercent,
                    frame,
                    self.gain * 100.0,
                ) / 100.0
            };
            let past = (at % samples_per_frame) as f32 / samples_per_frame as f32;
            gain = value(frame) + (value(frame + 1) - value(frame)) * past;
        }
        if at < self.fade_in {
            gain *= at as f32 / self.fade_in as f32;
        }
        let left = length.saturating_sub(at);
        if left < self.fade_out {
            gain *= left.max(0) as f32 / self.fade_out as f32;
        }

        gain * self.level
    }
}

pub struct AudioMixer {
    frame_rate: FrameRate,
    tracks: Vec<Track>,
    swooshes: Vec<Swoosh>,
    position: i64,
    scratch: Vec<f32>,
}

impl AudioMixer {
    pub fn new(project_dir: &Path, project: Arc<Project>, video_id: VideoId) -> Result<Self> {
        let video = project
            .video(video_id)
            .context("the video does not exist")?;
        let frame_rate = video.frame_rate;
        if frame_rate.numerator == 0 || frame_rate.denominator == 0 {
            bail!("the video has no frame rate");
        }

        let clips = video.placed_clips().map(|placed| {
            let clip = placed.clip;
            (
                clip.media_id,
                placed.start,
                placed.end(),
                clip.source_start,
                clip.speed_percent,
                clip.volume_percent,
                (&clip.keyframes[..], clip.fade_in, clip.fade_out),
                clip.is_muted || clip.is_frozen || video.tracks.main.is_silent(),
                video.tracks.main.volume_percent,
            )
        });
        let duration = video.duration();
        let music = video.music.iter().map(|music| {
            (
                music.media_id,
                music.start,
                music.start.saturating_add(music.duration).min(duration),
                music.source_start,
                100,
                music.volume_percent,
                (&[][..], music.fade_in, music.fade_out),
                video.tracks.get(TrackKind::Music, music.track).is_silent(),
                video
                    .tracks
                    .get(TrackKind::Music, music.track)
                    .volume_percent,
            )
        });

        let overlays = video
            .overlays
            .iter()
            // A lost overlay is left out of the preview, and its picture already fails an export.
            .filter(|overlay| {
                source(&project, project_dir, overlay.media_id).is_ok_and(|(_, path)| path.exists())
            })
            .map(|overlay| {
                (
                    overlay.media_id,
                    overlay.start,
                    overlay.start.saturating_add(overlay.duration).min(duration),
                    overlay.source_start,
                    100,
                    overlay.volume_percent,
                    (&overlay.keyframes[..], overlay.fade_in, overlay.fade_out),
                    video.tracks.overlays.is_silent(),
                    video.tracks.overlays.volume_percent,
                )
            });

        let mut tracks = Vec::new();
        for (
            media_id,
            start,
            end,
            source_start,
            speed_percent,
            volume_percent,
            shape,
            is_silent,
            track_percent,
        ) in clips.chain(music).chain(overlays)
        {
            let (media, path) = source(&project, project_dir, media_id)?;
            let (keyframes, fade_in, fade_out) = shape;
            let keyframes: Vec<Keyframe> = keyframes
                .iter()
                .filter(|keyframe| keyframe.property == Property::VolumePercent)
                .copied()
                .collect();
            let is_silent = is_silent || track_percent == 0;
            if !media.has_audio || is_silent || (volume_percent == 0 && keyframes.is_empty()) {
                continue;
            }
            if speed_percent == 0 || speed_percent > MAX_SPEED_PERCENT {
                bail!("a clip speed of {speed_percent}% is out of range");
            }
            if media.time_base.denominator == 0 {
                bail!("a media file has no time base");
            }

            tracks.push(Track {
                path,
                start: samples_at(frame_rate, start),
                end: samples_at(frame_rate, end),
                source_micros: media
                    .time_base
                    .ticks_to_micros(source_start)
                    .clamp(0, MAX_SOURCE_MICROS),
                // shortcut: a speed change also changes the pitch; stretch in time when users ask.
                speed_percent,
                envelope: Envelope {
                    gain: volume_percent as f32 / 100.0,
                    level: track_percent as f32 / 100.0,
                    keyframes,
                    fade_in: samples_at(frame_rate, fade_in.max(0)),
                    fade_out: samples_at(frame_rate, fade_out.max(0)),
                },
                reader: None,
            });
        }

        let swooshes = video
            .placed_transitions()
            .filter_map(|placed| {
                let kind = placed.transition.swoosh()?;
                let middle = samples_at(frame_rate, placed.to.start);
                let length = samples_at(frame_rate, placed.duration).max(MIN_SWOOSH_SAMPLES);
                let start = middle - length / 2;
                Some(Swoosh::new(kind, start, start + length))
            })
            .collect();

        Ok(Self {
            frame_rate,
            tracks,
            swooshes,
            position: 0,
            scratch: Vec::new(),
        })
    }

    /// One file by itself, from its start: a sound that the person listens to before using it.
    pub fn of_file(path: PathBuf) -> Self {
        let track = Track {
            path,
            start: 0,
            end: i64::MAX,
            source_micros: 0,
            speed_percent: 100,
            envelope: Envelope::steady(1.0),
            reader: None,
        };

        Self {
            frame_rate: FrameRate::THIRTY,
            tracks: vec![track],
            swooshes: Vec::new(),
            position: 0,
            scratch: Vec::new(),
        }
    }

    pub fn seek(&mut self, frame: i64) -> Result<()> {
        self.position = samples_at(self.frame_rate, frame.max(0));
        for track in &mut self.tracks {
            track.reader = None;
        }
        for swoosh in &mut self.swooshes {
            swoosh.reset();
        }

        Ok(())
    }

    /// Fills the whole buffer; silence after the end.
    pub fn fill(&mut self, samples: &mut [f32]) -> Result<()> {
        samples.fill(0.0);
        let end = self.position.saturating_add(samples.len() as i64 / 2);

        for track in &mut self.tracks {
            let from = self.position.max(track.start);
            let to = end.min(track.end);
            if from >= to {
                track.reader = None;
                continue;
            }

            let reader = match &mut track.reader {
                Some(reader) => reader,
                slot => {
                    let Some(mut reader) = AudioReader::open(&track.path, track.speed_percent)?
                    else {
                        // The file has no sound after all.
                        track.end = track.start;
                        continue;
                    };
                    reader.seek(reader.position_of(track.source_micros) + (from - track.start))?;
                    slot.insert(reader)
                }
            };

            self.scratch.resize((to - from) as usize * 2, 0.0);
            reader.read(&mut self.scratch)?;
            let offset = (from - self.position) as usize * 2;
            let length = track.end.saturating_sub(track.start);
            let gain_at = |sample: i64| {
                track
                    .envelope
                    .at(sample - track.start, length, self.frame_rate)
            };
            let steps = self.scratch.chunks(ENVELOPE_STEP * 2);
            for (index, (out, added)) in samples[offset..]
                .chunks_mut(ENVELOPE_STEP * 2)
                .zip(steps)
                .enumerate()
            {
                let first = from + (index * ENVELOPE_STEP) as i64;
                let pairs = added.len() / 2;
                let (start, end) = (gain_at(first), gain_at(first + pairs as i64));
                for (pair, (out, added)) in out.chunks_mut(2).zip(added.chunks(2)).enumerate() {
                    let gain = start + (end - start) * pair as f32 / pairs.max(1) as f32;
                    for (out, added) in out.iter_mut().zip(added) {
                        *out += added * gain;
                    }
                }
            }
        }

        let position = self.position;
        for swoosh in &mut self.swooshes {
            if swoosh.start < end && swoosh.end > position {
                swoosh.add_to(samples, position);
            }
        }
        for sample in samples.iter_mut() {
            *sample = limit(*sample);
        }
        self.position = end;

        Ok(())
    }
}

fn samples_at(frame_rate: FrameRate, frame: i64) -> i64 {
    let samples = i128::from(frame) * i128::from(SAMPLE_RATE) * i128::from(frame_rate.denominator)
        / i128::from(frame_rate.numerator);

    samples.clamp(0, i128::from(i64::MAX)) as i64
}

/// The media and its file. A project file is not trusted to name files outside its folder.
fn source<'a>(
    project: &'a Project,
    project_dir: &Path,
    media_id: MediaId,
) -> Result<(&'a Media, PathBuf)> {
    let media = project
        .media(media_id)
        .context("a clip names media that the project does not have")?;
    let path = media_path(project_dir, &media.file)
        .with_context(|| format!("media {media_id} points outside the project folder"))?;

    Ok((media, path))
}

fn limit(sample: f32) -> f32 {
    let level = sample.abs();
    if level <= KNEE {
        sample
    } else if level.is_nan() {
        0.0
    } else {
        let headroom = 1.0 - KNEE;
        sample.signum() * (KNEE + headroom * ((level - KNEE) / headroom).tanh())
    }
}
