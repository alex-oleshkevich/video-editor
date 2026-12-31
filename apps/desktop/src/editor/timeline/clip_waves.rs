use std::collections::HashMap;
use std::sync::{Arc, Weak};

use gpui::{AppContext as _, Context, RenderImage, Rgba, Window};

use super::{
    BAR_STEP, CLIP_BAR_WIDTH, CLIP_WAVE_HEIGHT, CLIP_WAVE_PADDING, MUTED_BAR_STEP, TimelineView,
};
use crate::{files, session::loudest, theme};

const TILE_WIDTH: f32 = 240.0;
const IMAGE_SCALE: f32 = 2.0;
const MAX_TILES: usize = 1024;
const MAX_BATCH: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Tile {
    peaks: usize,
    speed_percent: u32,
    micros_per_pixel_bits: u64,
    index: i64,
}

pub(super) struct Sampling {
    pub source_start: i64,
    pub micros_per_pixel: f64,
    pub speed_percent: u32,
    pub width: f32,
}

struct Cached {
    // Keep the address unique for the lifetime of the tile key.
    _peaks: Option<Weak<Vec<u8>>>,
    image: Option<Arc<RenderImage>>,
    shown_in: u64,
}

type Job = (Tile, Option<Arc<Vec<u8>>>);

pub(super) struct Picture {
    pub left: f32,
    pub width: f32,
    pub visible: (f32, f32),
    pub image: Arc<RenderImage>,
}

#[derive(Default)]
pub(super) struct ClipWaves {
    tiles: HashMap<Tile, Cached>,
    /// The scale of the latest finished tiles of each sound at each speed, shown while a new
    /// scale is drawn.
    drawn_scales: HashMap<(usize, u32), u64>,
    /// The scale of each of them in this frame, or none when a clip still lacks a tile.
    frame_scales: HashMap<(usize, u32), Option<u64>>,
    frame: u64,
    jobs: Vec<Job>,
    /// A tile did not fit the jobs, so they do not cover the frame.
    is_batch_cut: bool,
    working: bool,
}

impl ClipWaves {
    pub fn begin_frame(&mut self, window: &mut Window) {
        for (kind, scale) in self.frame_scales.drain() {
            if let Some(scale) = scale {
                self.drawn_scales.insert(kind, scale);
            }
        }
        if self.tiles.len() >= MAX_TILES && !self.working {
            // What the last frame showed stays: it stands in while a new scale is drawn.
            let last_frame = self.frame;
            self.tiles.retain(|_, cached| {
                let is_kept = cached.shown_in == last_frame;
                if !is_kept && let Some(image) = cached.image.take() {
                    let _ = window.drop_image(image);
                }
                is_kept
            });
        }
        self.frame += 1;
    }

    pub fn pictures(
        &mut self,
        peaks: Option<&Arc<Vec<u8>>>,
        sampling: Sampling,
        left: f32,
        visible: (f32, f32),
    ) -> Vec<Picture> {
        let visible = (visible.0.max(left), visible.1.min(left + sampling.width));
        if visible.0 >= visible.1 {
            return Vec::new();
        }

        let sound = peaks.map_or(0, |peaks| Arc::as_ptr(peaks) as usize);
        let speed = peaks.map_or(0, |_| sampling.speed_percent);
        let scale = peaks.map_or(0, |_| sampling.micros_per_pixel.to_bits());
        let current = Tile {
            peaks: sound,
            speed_percent: speed,
            micros_per_pixel_bits: scale,
            index: 0,
        };
        let (pictures, missing) = self.drawn(current, &sampling, left, visible);
        let frame_scale = self
            .frame_scales
            .entry((sound, speed))
            .or_insert(Some(scale));
        if missing.is_empty() {
            return pictures;
        }
        *frame_scale = None;

        for tile in missing {
            if self.working || self.tiles.contains_key(&tile) {
                continue;
            }
            if self.jobs.len() >= MAX_BATCH {
                self.is_batch_cut = true;
                break;
            }
            self.tiles.insert(
                tile,
                Cached {
                    _peaks: peaks.map(Arc::downgrade),
                    image: None,
                    shown_in: self.frame,
                },
            );
            self.jobs.push((tile, peaks.cloned()));
        }
        match self.drawn_scales.get(&(sound, speed)) {
            Some(&old) if old != scale => {
                let stale = Tile {
                    micros_per_pixel_bits: old,
                    ..current
                };
                self.drawn(stale, &sampling, left, visible).0
            }
            _ => pictures,
        }
    }

    /// The tiles of one scale, stretched to the scale on screen, and those not drawn yet.
    fn drawn(
        &mut self,
        of_scale: Tile,
        sampling: &Sampling,
        left: f32,
        visible: (f32, f32),
    ) -> (Vec<Picture>, Vec<Tile>) {
        // Silence has no scale and no place in a source: one tile repeats.
        let is_silent = of_scale.peaks == 0;
        let (source_pixel, stretch) = if is_silent {
            (0.0, 1.0)
        } else {
            (
                sampling.source_start as f64 / sampling.micros_per_pixel,
                f64::from_bits(of_scale.micros_per_pixel_bits) / sampling.micros_per_pixel,
            )
        };
        let tile_width = f64::from(TILE_WIDTH) * stretch;
        let at = |screen: f32| source_pixel + f64::from(screen - left);
        let first = (at(visible.0) / tile_width).floor() as i64;
        let end = (at(visible.1) / tile_width).ceil() as i64;

        let mut pictures = Vec::new();
        let mut missing = Vec::new();
        for index in first..end {
            let tile = Tile {
                index: if is_silent { 0 } else { index },
                ..of_scale
            };
            let cached = self.tiles.get_mut(&tile);
            let image = cached.and_then(|cached| {
                cached.shown_in = self.frame;
                cached.image.as_ref()
            });
            match image {
                Some(image) => pictures.push(Picture {
                    left: left + (index as f64 * tile_width - source_pixel) as f32,
                    width: tile_width as f32,
                    visible,
                    image: image.clone(),
                }),
                None => missing.push(tile),
            }
        }
        (pictures, missing)
    }

    pub fn prepare(&mut self, cx: &mut Context<TimelineView>) {
        if self.jobs.is_empty() {
            return;
        }
        self.working = true;
        let jobs = std::mem::take(&mut self.jobs);
        let is_whole = !std::mem::take(&mut self.is_batch_cut);
        let work = cx.background_spawn(async move {
            jobs.into_iter()
                .map(|(tile, peaks)| (tile, raster(tile, peaks.as_deref().map(Vec::as_slice))))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |timeline, cx| {
            let images = work.await;
            let _ = timeline.update(cx, |timeline, cx| {
                let waves = &mut timeline.clip_waves;
                for (tile, image) in images {
                    if let Some(cached) = waves.tiles.get_mut(&tile) {
                        cached.image = image;
                        // New tiles outlive the next eviction, which may come before they show.
                        cached.shown_in = waves.frame;
                        // A part of a scale cannot stand in for the next one.
                        if is_whole {
                            let kind = (tile.peaks, tile.speed_percent);
                            waves.drawn_scales.insert(kind, tile.micros_per_pixel_bits);
                        }
                    }
                }
                waves.working = false;
                cx.notify();
            });
        })
        .detach();
    }
}

fn raster(tile: Tile, peaks: Option<&[u8]>) -> Option<Arc<RenderImage>> {
    let step = if peaks.is_some() {
        BAR_STEP
    } else {
        MUTED_BAR_STEP
    };
    let color = Rgba::from(if peaks.is_some() {
        theme::muted().opacity(0.8)
    } else {
        theme::track()
    });
    let bgra = [color.b, color.g, color.r, color.a].map(|value| (value * 255.0).round() as u8);
    let image_width = (TILE_WIDTH * IMAGE_SCALE) as usize;
    let image_height = (CLIP_WAVE_HEIGHT * IMAGE_SCALE) as usize;
    let mut pixels = vec![0; image_width * image_height * 4];
    let offset = tile.index as f64 * f64::from(TILE_WIDTH);
    let micros_per_pixel = f64::from_bits(tile.micros_per_pixel_bits);
    let source_at = |x: f32| ((offset + f64::from(x)) * micros_per_pixel) as i64;
    let count = (TILE_WIDTH / step) as usize;
    for bar in 0..count {
        let left = bar as f32 * step;
        let level = peaks.map_or(0.0, |peaks| {
            loudest(peaks, source_at(left), source_at(left + step))
        });
        let height = (level * (CLIP_WAVE_HEIGHT - CLIP_WAVE_PADDING)).max(CLIP_BAR_WIDTH);
        let top = ((CLIP_WAVE_HEIGHT - height) * IMAGE_SCALE / 2.0).round() as usize;
        let bottom = image_height - top;
        let start = (left * IMAGE_SCALE) as usize;
        let end = ((left + CLIP_BAR_WIDTH) * IMAGE_SCALE) as usize;
        debug_assert!(end <= image_width);
        for y in top..bottom {
            let row = &mut pixels[(y * image_width + start) * 4..(y * image_width + end) * 4];
            row.as_chunks_mut::<4>().0.fill(bgra);
        }
    }
    files::render_image(image_width as u32, image_height as u32, pixels)
}
