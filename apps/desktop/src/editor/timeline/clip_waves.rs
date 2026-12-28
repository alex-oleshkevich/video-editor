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
    micros_per_pixel_bits: u64,
    index: i64,
}

pub(super) struct Sampling {
    pub source_start: i64,
    pub micros_per_pixel: f64,
    pub width: f32,
}

struct Cached {
    // Keep the address unique for the lifetime of the tile key.
    _peaks: Option<Weak<Vec<u8>>>,
    image: Option<Arc<RenderImage>>,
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
    jobs: Vec<Job>,
    working: bool,
}

impl ClipWaves {
    pub fn begin_frame(&mut self, window: &mut Window) {
        if self.tiles.len() >= MAX_TILES && !self.working {
            for image in self.tiles.drain().filter_map(|(_, cached)| cached.image) {
                let _ = window.drop_image(image);
            }
        }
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

        let source_pixel = peaks.map_or(0.0, |_| {
            sampling.source_start as f64 / sampling.micros_per_pixel
        });
        let tile_width = f64::from(TILE_WIDTH);
        let at = |screen: f32| source_pixel + f64::from(screen - left);
        let first = (at(visible.0) / tile_width).floor() as i64;
        let end = (at(visible.1) / tile_width).ceil() as i64;
        (first..end)
            .filter_map(|index| {
                let tile = Tile {
                    peaks: peaks.map_or(0, |peaks| Arc::as_ptr(peaks) as usize),
                    micros_per_pixel_bits: peaks.map_or(0, |_| sampling.micros_per_pixel.to_bits()),
                    index: peaks.map_or(0, |_| index),
                };
                if let Some(cached) = self.tiles.get(&tile) {
                    return cached.image.as_ref().map(|image| Picture {
                        left: left + (index as f64 * tile_width - source_pixel) as f32,
                        width: TILE_WIDTH,
                        visible,
                        image: image.clone(),
                    });
                }
                if !self.working && self.jobs.len() < MAX_BATCH {
                    self.tiles.insert(
                        tile,
                        Cached {
                            _peaks: peaks.map(Arc::downgrade),
                            image: None,
                        },
                    );
                    self.jobs.push((tile, peaks.cloned()));
                }
                None
            })
            .collect()
    }

    pub fn prepare(&mut self, cx: &mut Context<TimelineView>) {
        if self.jobs.is_empty() {
            return;
        }
        self.working = true;
        let jobs = std::mem::take(&mut self.jobs);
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
