use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use editor_core::{
    FrameRate, Keyframe, Media, MediaId, Project, Property, TrackKind, TransitionKind, VideoId,
    media_path, value_at,
};

use crate::analysis::Analysis;
use crate::audio::SAMPLE_RATE;
use crate::denoise::SourceSound;
use crate::duck::{Ducker, Listener};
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
    role: Role,
    is_denoised: bool,
    sound: Option<SourceSound>,
}

/// What a sound is to the music that gets quieter under a voice.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Voice,
    Ducked,
    /// Music that is not ducked.
    Music,
    Other,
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
            // A frame is not a whole number of samples at 29.97 fps.
            let frames = at as f64 * f64::from(frame_rate.numerator)
                / (f64::from(SAMPLE_RATE) * f64::from(frame_rate.denominator));
            let frame = frames.floor() as i64;
            let value = |frame| {
                value_at(
                    &self.keyframes,
                    Property::VolumePercent,
                    frame,
                    self.gain * 100.0,
                ) / 100.0
            };
            let past = frames.fract() as f32;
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
    ducker: Ducker,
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
                !video.is_clip_audible(clip),
                video.tracks.main.volume_percent,
                (Role::Voice, clip.is_denoised),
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
                (&music.keyframes[..], music.fade_in, music.fade_out),
                video.tracks.get(TrackKind::Music, music.track).is_silent(),
                video
                    .tracks
                    .get(TrackKind::Music, music.track)
                    .volume_percent,
                (
                    match (music.is_voice, music.is_ducked) {
                        (true, _) => Role::Voice,
                        (false, true) => Role::Ducked,
                        (false, false) => Role::Music,
                    },
                    music.is_denoised,
                ),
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
                    (Role::Other, overlay.is_denoised),
                )
            });

        let has_ducked = video
            .music
            .iter()
            .any(|music| music.is_ducked && !music.is_voice);
        let mut words = Vec::new();
        let mut listeners = Vec::new();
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
            (role, is_denoised),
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

            let span = (samples_at(frame_rate, start), samples_at(frame_rate, end));
            let source_micros = media
                .time_base
                .ticks_to_micros(source_start)
                .clamp(0, MAX_SOURCE_MICROS);
            if has_ducked && role == Role::Voice {
                match Analysis::load_for_source(project_dir, media_id, &path)
                    .and_then(|analysis| spoken(&analysis, span, source_micros, speed_percent))
                {
                    Some(said) => words.extend(said),
                    None => listeners.push(Listener::new(
                        path.clone(),
                        span,
                        (source_micros, speed_percent),
                        volume_percent as f32 * track_percent as f32 / 10_000.0,
                        is_denoised,
                    )),
                }
            }

            tracks.push(Track {
                path,
                start: span.0,
                end: span.1,
                source_micros,
                speed_percent,
                envelope: Envelope {
                    gain: volume_percent as f32 / 100.0,
                    level: track_percent as f32 / 100.0,
                    keyframes,
                    fade_in: samples_at(frame_rate, fade_in.max(0)),
                    fade_out: samples_at(frame_rate, fade_out.max(0)),
                },
                role,
                is_denoised,
                sound: None,
            });
        }

        // The swoosh of a transition belongs to the video track and is silent with it.
        let main = &video.tracks.main;
        let is_main_heard = !main.is_silent() && main.volume_percent > 0;
        let swooshes = video
            .placed_transitions()
            .filter(|_| is_main_heard)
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
            ducker: Ducker::new(words, listeners),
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
            role: Role::Other,
            is_denoised: false,
            sound: None,
        };

        Self {
            frame_rate: FrameRate::THIRTY,
            tracks: vec![track],
            swooshes: Vec::new(),
            ducker: Ducker::default(),
            position: 0,
            scratch: Vec::new(),
        }
    }

    /// The sound of a transition by itself, as long as a transition of `micros`.
    pub fn of_swoosh(kind: TransitionKind, micros: i64) -> Self {
        let samples = i128::from(micros) * i128::from(SAMPLE_RATE) / 1_000_000;
        let length = (samples.clamp(0, i128::from(i64::MAX)) as i64).max(MIN_SWOOSH_SAMPLES);

        Self {
            frame_rate: FrameRate::THIRTY,
            tracks: Vec::new(),
            swooshes: vec![Swoosh::new(kind, 0, length)],
            ducker: Ducker::default(),
            position: 0,
            scratch: Vec::new(),
        }
    }

    /// Leaves only the sounds of these roles. The music is still ducked under a voice left out.
    pub(crate) fn keep(&mut self, roles: &[Role]) {
        self.tracks.retain(|track| roles.contains(&track.role));
        self.swooshes.clear();
    }

    pub fn seek(&mut self, frame: i64) -> Result<()> {
        self.position = samples_at(self.frame_rate, frame.max(0));
        for track in &mut self.tracks {
            track.sound = None;
        }
        for swoosh in &mut self.swooshes {
            swoosh.reset();
        }
        self.ducker.reset();

        Ok(())
    }

    /// Fills the whole buffer; silence after the end.
    pub fn fill(&mut self, samples: &mut [f32]) -> Result<()> {
        samples.fill(0.0);
        let end = self.position.saturating_add(samples.len() as i64 / 2);
        self.ducker.prepare(self.position, end)?;

        for track in &mut self.tracks {
            let from = self.position.max(track.start);
            let to = end.min(track.end);
            if from >= to {
                track.sound = None;
                continue;
            }

            let sound = match &mut track.sound {
                Some(sound) => sound,
                slot => {
                    let at = (track.source_micros, from - track.start);
                    let opened =
                        SourceSound::open(&track.path, track.speed_percent, at, track.is_denoised)?;
                    let Some(sound) = opened else {
                        // The file has no sound after all.
                        track.end = track.start;
                        continue;
                    };
                    slot.insert(sound)
                }
            };

            self.scratch.resize((to - from) as usize * 2, 0.0);
            sound.read(&mut self.scratch)?;
            let offset = (from - self.position) as usize * 2;
            let length = track.end.saturating_sub(track.start);
            if track.role == Role::Ducked {
                self.ducker.apply(&mut self.scratch, from);
            }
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

/// When the words of a source are on the timeline, in sample pairs. `None` without a transcript.
fn spoken(
    analysis: &Analysis,
    (start, end): (i64, i64),
    source_micros: i64,
    speed_percent: u32,
) -> Option<Vec<Range<i64>>> {
    let at = |tick| {
        let micros = analysis.time_base.ticks_to_micros(tick) - source_micros;
        let pairs = i128::from(micros) * i128::from(SAMPLE_RATE) * 100
            / (1_000_000 * i128::from(speed_percent));
        start.saturating_add(pairs as i64).clamp(start, end)
    };
    let words = analysis.transcript.as_ref()?.words.iter();

    Some(
        words
            .map(|word| at(word.start)..at(word.end))
            .filter(|word| !word.is_empty())
            .collect(),
    )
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
