use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context as _, Result};
use ebur128::{EbuR128, Mode};
use editor_core::{PixelLayout, TimeBase, Transfer, VideoFrame, apple_log_to_srgb};
use editor_sound::SoundFile;
use serde::{Deserialize, Serialize};

use super::beats::{Beats, Onsets};
use super::pauses::{level_db, quiet_runs};
use super::speech::{Transcriber, Transcript};
use super::{Scene, Span, SpeechOptions, check_cancel};
use crate::audio::{AudioReader, SAMPLE_RATE};
use crate::decoder::{Decoder, row_bytes};

// A picture is judged by a grid of luma points, and by cells of 4 by 4 of them.
const GRID_WIDTH: usize = 256;
const GRID_HEIGHT: usize = 144;
const CELL: usize = 4;
const CELLS: usize = (GRID_WIDTH / CELL) * (GRID_HEIGHT / CELL);
// The farthest the camera is followed between two frames, in grid points.
const MAX_MOTION: i32 = 12;
// Each color channel is cut in four to group similar colors.
const COLOR_LEVELS: usize = 4;
const MAIN_COLORS: usize = 5;
// A color on less of the picture than this is not a main one.
const MIN_COLOR_SHARE: f32 = 0.03;
// One block of sound: 10 ms.
pub(super) const BLOCK: usize = SAMPLE_RATE as usize / 100;
pub(super) const BLOCK_MICROS: i64 = 10_000;
// A day of sound; a file with broken timestamps cannot ask for more.
const MAX_BLOCKS: usize = 24 * 3600 * 100;

/// How a scene looks, averaged over its frames.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PictureMeasures {
    /// 0 is black, 100 is white.
    pub brightness_percent: f32,
    /// The spread of brightness: 0 is one flat tone, 100 is half black and half white.
    pub contrast_percent: f32,
    /// Red over blue: above 0 is warm, below 0 is cold.
    pub warmth_percent: f32,
    /// Up to five `#rrggbb`, the most used first.
    pub main_colors: Vec<String>,
    /// How unsteadily the camera moves, in percent of the picture per frame. A smooth pan is 0.
    pub shake_percent: f32,
    /// The strength of fine detail: higher is sharper. Compare scenes of one source only.
    pub sharpness_percent: f32,
}

/// How the pictures of a source at these ticks look. It decodes: call it off the UI thread.
pub fn measure_picture(path: &Path, ticks: &[i64]) -> Result<PictureMeasures> {
    let mut decoder = Decoder::open(path)?;
    let mut sums = PictureSums::default();
    for &at in ticks {
        let frame = decoder.frame_at(at)?;
        sums.add(&Sample::new(&frame), None);
    }

    sums.measures().context("no picture to measure")
}

/// `None` in a field means silence or a stretch too short to measure.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SoundMeasures {
    pub loudness_lufs: Option<f32>,
    pub true_peak_dbtp: Option<f32>,
}

pub(super) struct Sample {
    colors: Vec<[u8; 3]>,
    brightness: f32,
    contrast: f32,
    warmth: f32,
    sharpness: f32,
    columns: Vec<f32>,
    rows: Vec<f32>,
}

impl Sample {
    pub(super) fn new(picture: &VideoFrame) -> Self {
        let (width, height) = (picture.width as usize, picture.height as usize);
        let (luma_row, chroma_row) = row_bytes(picture.width, picture.layout);
        // P010 keeps the eight high bits in the second byte.
        let (size, high) = match picture.layout {
            PixelLayout::P010 => (2, 1),
            _ => (1, 0),
        };
        let is_full_range = picture.color.is_full_range;
        let full = |value: u8, offset: f32, range: f32| {
            if is_full_range {
                f32::from(value)
            } else {
                (f32::from(value) - offset) * 255.0 / range
            }
        };
        // Log pictures are measured as they are shown, so nobody repairs the grey twice.
        let is_log = picture.color.transfer == Transfer::AppleLog;
        let shown = |rgb: [f32; 3]| {
            if is_log {
                apple_log_to_srgb(rgb.map(|code| code / 255.0)).map(|value| value * 255.0)
            } else {
                rgb
            }
        };
        let coded_luma_at = |x: usize, y: usize| {
            full(picture.luma[y * luma_row + x * size + high], 16.0, 219.0).clamp(0.0, 255.0)
        };
        let luma_at = |x: usize, y: usize| shown([coded_luma_at(x, y); 3])[0];

        let mut grid = vec![0.0; GRID_WIDTH * GRID_HEIGHT];
        let mut detail = 0.0;
        for row in 0..GRID_HEIGHT {
            let y = row * height / GRID_HEIGHT;
            for column in 0..GRID_WIDTH {
                let x = column * width / GRID_WIDTH;
                let value = luma_at(x, y);
                grid[row * GRID_WIDTH + column] = value;
                detail += (4.0 * value
                    - luma_at(x.saturating_sub(1), y)
                    - luma_at((x + 1).min(width - 1), y)
                    - luma_at(x, y.saturating_sub(1))
                    - luma_at(x, (y + 1).min(height - 1)))
                .abs();
            }
        }

        let points = grid.len() as f32;
        let brightness = grid.iter().sum::<f32>() / points;
        let variance = grid
            .iter()
            .map(|value| (value - brightness).powi(2))
            .sum::<f32>()
            / points;

        let mut columns = vec![0.0; GRID_WIDTH];
        let mut rows = vec![0.0; GRID_HEIGHT];
        for (index, value) in grid.iter().enumerate() {
            columns[index % GRID_WIDTH] += value / GRID_HEIGHT as f32;
            rows[index / GRID_WIDTH] += value / GRID_WIDTH as f32;
        }

        let (cells_wide, cells_high) = (GRID_WIDTH / CELL, GRID_HEIGHT / CELL);
        let mut colors = Vec::with_capacity(CELLS);
        let mut warmth = 0.0;
        for cell_y in 0..cells_high {
            for cell_x in 0..cells_wide {
                let mut luma = 0.0;
                for y in 0..CELL {
                    for x in 0..CELL {
                        let column = (cell_x * CELL + x) * width / GRID_WIDTH;
                        let row = (cell_y * CELL + y) * height / GRID_HEIGHT;
                        luma += coded_luma_at(column, row);
                    }
                }
                luma /= (CELL * CELL) as f32;

                let x = (cell_x * width + width / 2) / cells_wide / 2;
                let y = (cell_y * height + height / 2) / cells_high / 2;
                let at = y * chroma_row + x * 2 * size + high;
                let u = full(picture.chroma[at], 16.0, 224.0) - 128.0;
                let v = full(picture.chroma[at + size], 16.0, 224.0) - 128.0;

                // BT.709 for every source: close enough to name a color.
                let rgb = [
                    luma + 1.575 * v,
                    luma - 0.187 * u - 0.468 * v,
                    luma + 1.856 * u,
                ]
                .map(|channel| channel.clamp(0.0, 255.0));
                let rgb = shown(rgb).map(|channel| channel as u8);
                warmth += f32::from(rgb[0]) - f32::from(rgb[2]);
                colors.push(rgb);
            }
        }

        Self {
            colors,
            brightness,
            contrast: variance.sqrt(),
            warmth: warmth / CELLS as f32,
            sharpness: detail / points,
            columns,
            rows,
        }
    }

    /// The mean change of a cell, its three channels added up.
    pub(super) fn difference(&self, other: &Self) -> f32 {
        let total: u32 = self
            .colors
            .iter()
            .zip(&other.colors)
            .map(|(a, b)| {
                (0..3)
                    .map(|channel| u32::from(a[channel].abs_diff(b[channel])))
                    .sum::<u32>()
            })
            .sum();

        total as f32 / CELLS as f32
    }
}

#[derive(Default)]
pub(super) struct PictureSums {
    frames: u32,
    brightness: f32,
    contrast: f32,
    warmth: f32,
    sharpness: f32,
    /// Count and summed red, green and blue of each color group.
    colors: Vec<[u64; 4]>,
    motion: Option<(f32, f32)>,
    jerk: f32,
    jerks: u32,
}

impl PictureSums {
    pub(super) fn add(&mut self, sample: &Sample, previous: Option<&Sample>) {
        self.frames += 1;
        self.brightness += sample.brightness;
        self.contrast += sample.contrast;
        self.warmth += sample.warmth;
        self.sharpness += sample.sharpness;

        self.colors.resize(COLOR_LEVELS.pow(3), [0; 4]);
        for rgb in &sample.colors {
            let group = rgb.iter().fold(0, |group, &channel| {
                group * COLOR_LEVELS + usize::from(channel) * COLOR_LEVELS / 256
            });
            let sums = &mut self.colors[group];
            sums[0] += 1;
            for channel in 0..3 {
                sums[channel + 1] += u64::from(rgb[channel]);
            }
        }

        let Some(previous) = previous else {
            return;
        };
        let motion = (
            shift(&previous.columns, &sample.columns),
            shift(&previous.rows, &sample.rows),
        );
        if let Some(last) = self.motion.replace(motion) {
            self.jerk += (motion.0 - last.0).hypot(motion.1 - last.1);
            self.jerks += 1;
        }
    }

    pub(super) fn measures(mut self) -> Option<PictureMeasures> {
        if self.frames == 0 {
            return None;
        }

        let frames = self.frames as f32;
        let cells = frames * CELLS as f32;
        self.colors.sort_by_key(|sums| std::cmp::Reverse(sums[0]));
        let main_colors = self
            .colors
            .iter()
            .take(MAIN_COLORS)
            .filter(|sums| sums[0] as f32 >= cells * MIN_COLOR_SHARE)
            .map(|sums| {
                let [red, green, blue] = [1, 2, 3].map(|channel| sums[channel] / sums[0]);
                format!("#{red:02x}{green:02x}{blue:02x}")
            })
            .collect();

        Some(PictureMeasures {
            brightness_percent: self.brightness / frames / 255.0 * 100.0,
            contrast_percent: self.contrast / frames / 127.5 * 100.0,
            warmth_percent: self.warmth / frames / 255.0 * 100.0,
            main_colors,
            shake_percent: self.jerk / self.jerks.max(1) as f32 / GRID_WIDTH as f32 * 100.0,
            sharpness_percent: self.sharpness / frames / 255.0 * 100.0,
        })
    }
}

/// How far `now` has moved against `before`, in points.
fn shift(before: &[f32], now: &[f32]) -> f32 {
    let cost = |offset: i32| {
        let skipped = offset.unsigned_abs() as usize;
        let (a, b) = if offset >= 0 {
            (&before[..before.len() - skipped], &now[skipped..])
        } else {
            (&before[skipped..], &now[..now.len() - skipped])
        };
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.len() as f32
    };

    // The smallest offsets come first, so a flat picture does not move.
    let mut best = (0, cost(0));
    for offset in (1..=MAX_MOTION).flat_map(|offset| [offset, -offset]) {
        let value = cost(offset);
        if value < best.1 {
            best = (offset, value);
        }
    }

    best.0 as f32
}

pub(super) struct Heard {
    pub(super) duration: i64,
    pub(super) quiet: Vec<Span>,
    pub(super) beats: Option<Beats>,
    pub(super) transcript: Option<Transcript>,
}

/// One pass over the sound. Fills the sound of `scenes`, or makes one scene for a file without them.
pub(super) fn listen(
    path: &Path,
    time_base: TimeBase,
    scenes: &mut Vec<Scene>,
    speech: Option<&SpeechOptions<'_>>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(i64),
) -> Result<Heard> {
    let ticks = |micros: i64| time_base.micros_to_ticks(micros);
    let mut transcriber = speech
        .map(|options| Transcriber::new(options, cancel))
        .transpose()?;
    let mut onsets = Onsets::new();
    let mut levels = Vec::new();
    let mut block = vec![0.0f32; BLOCK * 2];
    let mut mono = vec![0.0f32; BLOCK];

    let mut meter = Meter::new()?;
    let mut scene = 0;

    if let Some(mut reader) = AudioReader::open(path)? {
        while levels.len() < MAX_BLOCKS {
            check_cancel(cancel)?;
            let count = reader.read(&mut block)?;
            if count == 0 {
                break;
            }
            for (sample, pair) in mono.iter_mut().zip(block.as_chunks::<2>().0) {
                *sample = (pair[0] + pair[1]) * 0.5;
            }

            let micros = levels.len() as i64 * BLOCK_MICROS;
            while scene + 1 < scenes.len() && ticks(micros) >= scenes[scene].span.end {
                scenes[scene].sound = Some(meter.take()?);
                scene += 1;
            }
            meter.add(&block[..count * 2])?;

            levels.push(level_db(&mono));
            onsets.push(&mono);
            if let Some(transcriber) = &mut transcriber {
                transcriber.push(&block)?;
            }
            progress(micros);
        }
    }

    let duration = ticks(levels.len() as i64 * BLOCK_MICROS);
    if scenes.is_empty() {
        scenes.push(Scene {
            span: Span {
                start: 0,
                end: duration,
            },
            picture: None,
            sound: None,
        });
    }
    scenes[scene].sound = Some(meter.take()?);

    let quiet = quiet_runs(&levels)
        .into_iter()
        .map(|(start, end)| Span {
            start: ticks(start as i64 * BLOCK_MICROS),
            end: ticks(end as i64 * BLOCK_MICROS),
        })
        .collect();

    Ok(Heard {
        duration,
        quiet,
        beats: onsets.beats(time_base),
        transcript: transcriber
            .map(|transcriber| transcriber.finish(time_base))
            .transpose()?,
    })
}

struct Meter(EbuR128);

impl Meter {
    fn new() -> Result<Self> {
        Ok(Self(EbuR128::new(
            2,
            SAMPLE_RATE,
            Mode::I | Mode::TRUE_PEAK,
        )?))
    }

    fn add(&mut self, samples: &[f32]) -> Result<()> {
        Ok(self.0.add_frames_f32(samples)?)
    }

    fn take(&mut self) -> Result<SoundMeasures> {
        let loudness = self.0.loudness_global()?;
        let peak = self.0.true_peak(0)?.max(self.0.true_peak(1)?);
        *self = Self::new()?;

        Ok(SoundMeasures {
            loudness_lufs: loudness.is_finite().then_some(loudness as f32),
            true_peak_dbtp: (peak > 0.0).then_some(20.0 * peak.log10() as f32),
        })
    }
}
