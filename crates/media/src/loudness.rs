use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, bail};
use ebur128::{EbuR128, Mode};
use editor_core::{Clip, ClipId, Operation, Project, Property, Tracks, VideoId};
use editor_sound::Role;

use crate::audio::SAMPLE_RATE;
use crate::mixer::AudioMixer;

const TARGET_LUFS: f64 = -14.0;
const MAX_VOLUME_PERCENT: u32 = 200;
// A smaller difference between two clips is not heard.
const HEARD_DIFFERENCE_DB: f64 = 1.0;
// Under -1 dBTP with room for what a lossy encoder adds.
const CEILING_DB: f64 = -1.5;
// Silence with a little noise must not turn into a roar.
const MAX_GAIN_DB: f64 = 30.0;
// A voice is at about -16 LUFS, so a meme this loud sits under it.
const MEME_LUFS: f64 = -23.0;
// For a sound too short or too quiet to measure.
const MEME_PERCENT: u32 = 50;
const MEASURED_PAIRS: i64 = SAMPLE_RATE as i64 * 30;
// Five milliseconds of sample pairs share one limiter step.
const BLOCK_PAIRS: usize = SAMPLE_RATE as usize / 200;
// Speech and the music under it are compared piece by piece of this length.
const PIECE_PAIRS: usize = SAMPLE_RATE as usize * 2 / 5;
// -35 dB of full scale, as a mean square: below it nobody speaks.
const SPOKEN_POWER: f64 = 3e-4;
const END_MICROS: i64 = 2_000_000;
// Gain change per block: a fall takes 10 ms, a recovery 100 ms.
const ATTACK_STEP: f32 = 0.5;
const RELEASE_STEP: f32 = 0.05;

/// Integrated loudness of the first `pairs` sample pairs of the mix, in LUFS. `None` for silence.
pub fn loudness(
    mixer: &mut AudioMixer,
    pairs: i64,
    is_cancelled: &AtomicBool,
) -> Result<Option<f64>> {
    let mut meter = meter(Mode::I)?;
    for_each_block(mixer, 0, pairs, is_cancelled, |block| {
        Ok(meter.add_frames_f32(block)?)
    })?;
    let loudness = meter.loudness_global()?;

    Ok(loudness.is_finite().then_some(loudness))
}

/// What the check before export hears beside the loudness of the whole.
pub struct Balance {
    /// How far the music is under the speech while both are heard, in dB.
    pub music_under_voice_db: Option<f64>,
    /// How far the last two seconds are under the whole, in LU; infinite for silence.
    pub end_under_lu: Option<f64>,
}

/// Slow: it decodes the sound again. `whole_lufs` is the loudness of the whole mix.
pub fn balance(
    project_dir: &Path,
    project: &Arc<Project>,
    video_id: VideoId,
    whole_lufs: Option<f64>,
) -> Result<Balance> {
    let video = project
        .video(video_id)
        .context("the video does not exist")?;
    let micros = video.frame_rate.frames_to_micros(video.duration());
    let mixer = || AudioMixer::new(project_dir, project.clone(), video_id);

    let mut music_under_voice_db = None;
    if video.music.iter().any(|music| !music.is_voice) {
        let (mut voice, mut music) = (mixer()?, mixer()?);
        voice.keep(&[Role::Voice]);
        music.keep(&[Role::Ducked, Role::Music]);
        let pairs = micros.saturating_mul(i64::from(SAMPLE_RATE)) / 1_000_000;
        music_under_voice_db = under_voice(&mut voice, &mut music, pairs)?;
    }

    let mut end_under_lu = None;
    // A video not much longer than its end is all end.
    if let Some(whole) = whole_lufs.filter(|_| micros >= END_MICROS * 2) {
        let mut mixer = mixer()?;
        mixer.seek(video.frame_rate.micros_to_frames(micros - END_MICROS))?;
        let mut end = vec![0.0; (END_MICROS * i64::from(SAMPLE_RATE) / 1_000_000) as usize * 2];
        mixer.fill(&mut end)?;
        let mut meter = meter(Mode::I)?;
        meter.add_frames_f32(&end)?;
        end_under_lu = Some(whole - meter.loudness_global()?);
    }

    Ok(Balance {
        music_under_voice_db,
        end_under_lu,
    })
}

/// `None` when music never plays while somebody speaks.
fn under_voice(voice: &mut AudioMixer, music: &mut AudioMixer, pairs: i64) -> Result<Option<f64>> {
    let power = |samples: &[f32]| {
        let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        sum / samples.len() as f64
    };
    let mut said = vec![0.0; PIECE_PAIRS * 2];
    let mut played = vec![0.0; PIECE_PAIRS * 2];
    let (mut speech, mut under) = (0.0, 0.0);
    let mut left = usize::try_from(pairs)?;

    while left > 0 {
        let count = left.min(PIECE_PAIRS) * 2;
        voice.fill(&mut said[..count])?;
        music.fill(&mut played[..count])?;
        let (spoken, heard) = (power(&said[..count]), power(&played[..count]));
        if spoken > SPOKEN_POWER && heard > 0.0 {
            speech += spoken;
            under += heard;
        }
        left -= count / 2;
    }

    Ok((under > 0.0).then(|| 10.0 * (speech / under).log10()))
}

/// The volume at which a meme of this file is heard under a voice. A quiet one is not made louder.
pub fn meme_volume(path: &Path, duration_micros: i64) -> Result<u32> {
    let pairs = duration_micros.saturating_mul(i64::from(SAMPLE_RATE)) / 1_000_000;
    let mut mixer = AudioMixer::of_file(path.to_path_buf());
    let measured = loudness(
        &mut mixer,
        pairs.clamp(0, MEASURED_PAIRS),
        &AtomicBool::new(false),
    )?;

    Ok(measured.map_or(MEME_PERCENT, |lufs| {
        let gain = 10_f64.powf((MEME_LUFS - lufs) / 20.0);
        (gain * 100.0).round().clamp(1.0, 100.0) as u32
    }))
}

/// One gain for the whole mix, and a limiter that knows every peak in advance.
pub struct Leveler {
    gain: f32,
    /// The limiter's gain at the start of each block.
    envelope: Vec<f32>,
    position: usize,
}

impl Leveler {
    /// Mixes `pairs` sample pairs from the frame `start` to measure them and leaves the mixer
    /// there. Silence and a part too short to measure keep their loudness, with the peaks limited.
    pub fn measure(
        mixer: &mut AudioMixer,
        start: i64,
        pairs: i64,
        is_cancelled: &AtomicBool,
    ) -> Result<Self> {
        let mut meter = meter(Mode::I | Mode::TRUE_PEAK)?;
        let mut peaks = Vec::new();
        for_each_block(mixer, start, pairs, is_cancelled, |block| {
            meter.add_frames_f32(block)?;
            let peak = meter.prev_true_peak(0)?.max(meter.prev_true_peak(1)?);
            peaks.push(peak as f32);
            Ok(())
        })?;
        let loudness = meter.loudness_global()?;
        if !loudness.is_finite() {
            return Ok(Self::new(1.0, &peaks));
        }

        let gain_db = (TARGET_LUFS - loudness).min(MAX_GAIN_DB);
        let mut leveler = Self::new(decibels(gain_db), &peaks);
        if leveler.envelope.iter().all(|&gain| gain >= 1.0) {
            return Ok(leveler);
        }

        // The limiter takes some loudness away: measure what is left and make up for it.
        let mut meter = self::meter(Mode::I)?;
        let mut limited = Vec::new();
        for_each_block(mixer, start, pairs, is_cancelled, |block| {
            limited.clear();
            limited.extend_from_slice(block);
            leveler.apply(&mut limited);
            meter.add_frames_f32(&limited)?;
            Ok(())
        })?;
        let lost = TARGET_LUFS - meter.loudness_global()?;
        let gain_db = (gain_db + lost.max(0.0)).min(MAX_GAIN_DB);

        Ok(Self::new(decibels(gain_db), &peaks))
    }

    fn new(gain: f32, peaks: &[f32]) -> Self {
        let ceiling = decibels(CEILING_DB);
        let mut needed: Vec<f32> = peaks
            .iter()
            .map(|&peak| (ceiling / (peak * gain)).min(1.0))
            .collect();
        for index in 1..needed.len() {
            needed[index] = needed[index].min(needed[index - 1] + RELEASE_STEP);
        }
        for index in (1..needed.len()).rev() {
            needed[index - 1] = needed[index - 1].min(needed[index] + ATTACK_STEP);
        }

        // A point between two blocks takes the lower one, so the ramp inside a block never
        // rises above what that block allows.
        let envelope = (0..=needed.len())
            .map(|index| {
                let before = needed[index.saturating_sub(1).min(needed.len().saturating_sub(1))];
                before.min(*needed.get(index).unwrap_or(&before))
            })
            .collect();

        Self {
            gain,
            envelope,
            position: 0,
        }
    }

    /// Changes the next stretch of the mix, in the order it was measured.
    pub fn apply(&mut self, samples: &mut [f32]) {
        let last = self.envelope.len() - 1;
        for pair in samples.as_chunks_mut::<2>().0 {
            let block = self.position / BLOCK_PAIRS;
            let fraction = (self.position % BLOCK_PAIRS) as f32 / BLOCK_PAIRS as f32;
            let from = self.envelope[block.min(last)];
            let to = self.envelope[(block + 1).min(last)];
            let gain = self.gain * (from + (to - from) * fraction);
            pair[0] *= gain;
            pair[1] *= gain;
            self.position += 1;
        }
    }
}

fn meter(mode: Mode) -> Result<EbuR128> {
    Ok(EbuR128::new(2, SAMPLE_RATE, mode)?)
}

fn decibels(value: f64) -> f32 {
    10f64.powf(value / 20.0) as f32
}

fn for_each_block(
    mixer: &mut AudioMixer,
    start: i64,
    pairs: i64,
    is_cancelled: &AtomicBool,
    mut read: impl FnMut(&[f32]) -> Result<()>,
) -> Result<()> {
    let mut block = vec![0.0; BLOCK_PAIRS * 2];
    let mut left = usize::try_from(pairs)?;

    mixer.seek(start)?;
    while left > 0 {
        if is_cancelled.load(Ordering::Relaxed) {
            bail!("the export was cancelled");
        }
        let count = left.min(BLOCK_PAIRS);
        mixer.fill(&mut block[..count * 2])?;
        read(&block[..count * 2])?;
        left -= count;
    }
    mixer.seek(start)
}

/// What brings the quiet clips up to the loudest of them.
pub struct Evened {
    /// `None` when they are even already.
    pub operation: Option<Operation>,
    /// The clips that stay quieter at the highest volume, and by how many decibels.
    pub short: Vec<(ClipId, f64)>,
}

/// Slow: it decodes the clips. Muted clips, silent ones and clips with volume keyframes stay
/// as they are.
pub fn even_loudness(
    project_dir: &Path,
    project: &Project,
    video_id: VideoId,
    clip_ids: &[ClipId],
    is_cancelled: &AtomicBool,
) -> Result<Evened> {
    let video = project
        .video(video_id)
        .context("the video does not exist")?;
    let mut heard = Vec::new();
    for placed in video.placed_clips() {
        let clip = placed.clip;
        let has_points = clip
            .keyframes
            .iter()
            .any(|keyframe| keyframe.property == Property::VolumePercent);
        if !clip_ids.contains(&clip.clip_id)
            || has_points
            || clip.is_muted
            || clip.volume_percent == 0
        {
            continue;
        }

        // The clip alone, as it was recorded.
        let mut alone = project.clone();
        let only = alone
            .videos
            .iter_mut()
            .find(|video| video.video_id == video_id)
            .context("the video is gone")?;
        only.clips = vec![Clip {
            volume_percent: 100,
            fade_in: 0,
            fade_out: 0,
            transition: None,
            ..clip.clone()
        }];
        only.music.clear();
        only.overlays.clear();
        only.tracks = Tracks::default();
        let mut mixer = AudioMixer::new(project_dir, Arc::new(alone), video_id)?;
        let pairs = video
            .frame_rate
            .frames_to_micros(clip.duration)
            .saturating_mul(i64::from(SAMPLE_RATE))
            / 1_000_000;
        if let Some(lufs) = loudness(&mut mixer, pairs, is_cancelled)? {
            heard.push((clip.clip_id, clip.volume_percent, lufs));
        }
    }
    if heard.len() < 2 {
        bail!("give at least two clips with sound");
    }

    let at_volume = |lufs: f64, volume: u32| lufs + 20.0 * (f64::from(volume) / 100.0).log10();
    let target = heard
        .iter()
        .map(|&(_, volume, lufs)| at_volume(lufs, volume))
        .fold(f64::NEG_INFINITY, f64::max);
    let mut operations = Vec::new();
    let mut short = Vec::new();
    for (clip_id, volume, lufs) in heard {
        let wanted = 100.0 * 10f64.powf((target - lufs) / 20.0);
        let volume_percent = (wanted.round() as u32).min(MAX_VOLUME_PERCENT);
        if volume_percent != volume {
            operations.push(Operation::SetClipVolume {
                video_id,
                clip_id,
                volume_percent,
            });
        }
        let left = target - at_volume(lufs, volume_percent);
        if left > HEARD_DIFFERENCE_DB {
            short.push((clip_id, left));
        }
    }

    Ok(Evened {
        operation: (!operations.is_empty()).then_some(Operation::Batch { operations }),
        short,
    })
}
