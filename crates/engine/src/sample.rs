use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use editor_core::{FrameRate, Project, VideoId, folder_inside};
use editor_media::{Content, ExportSettings, Exporter};
use editor_render::{Output, RenderedFrame};

use crate::frames::FrameMaker;

// A hardware encoder spends a third of its bit rate for the first seconds of a file.
const HEAD_SECONDS: i64 = 4;
const WINDOWS: i64 = 3;
const WINDOW_SECONDS: i64 = 2;
const MICROS_PER_SECOND: i64 = 1_000_000;

static NEXT_SAMPLE: AtomicU64 = AtomicU64::new(0);

/// What the picture of a video really weighs: its start as encoded, then an average frame.
#[derive(Clone, Copy, Debug)]
pub struct PictureSize {
    head_bytes: u64,
    head_frames: i64,
    frame_bytes: f64,
}

impl PictureSize {
    /// `frames` count at the frame rate of the export.
    pub fn bytes(&self, frames: i64) -> u64 {
        let rest = (frames - self.head_frames).max(0);

        self.head_bytes + (self.frame_bytes * rest as f64) as u64
    }
}

/// Encodes the start of the video and a few pieces of the rest, into the project's cache.
/// Blocks until done, about as long as exporting ten seconds; `None` if no longer wanted.
pub fn sample_picture_size(
    folder: &Path,
    project: Arc<Project>,
    video_id: VideoId,
    settings: &ExportSettings,
    is_wanted: &AtomicBool,
) -> Result<Option<PictureSize>> {
    let video = project
        .video(video_id)
        .context("the video is not in the project")?;
    let duration = video.duration();
    let rate = video.frame_rate;
    let seconds = |seconds: i64| rate.micros_to_frames(seconds * MICROS_PER_SECOND);
    let head = seconds(HEAD_SECONDS);
    let window = seconds(WINDOW_SECONDS).max(1);
    let ranges: Vec<Range<i64>> = if duration <= head + window * WINDOWS {
        std::iter::once(0..duration).collect()
    } else {
        let windows = (0..WINDOWS).map(|index| {
            let start = head + (duration - head - window) * (2 * index + 1) / (2 * WINDOWS);
            start..start + window
        });
        std::iter::once(0..head).chain(windows).collect()
    };

    // Inside the project, not in the shared temporary folder: it is the person's footage.
    // A foreign project can hold a link there: the sample would be written somewhere else.
    let cache = folder_inside(folder, "cache")?;
    let number = NEXT_SAMPLE.fetch_add(1, Ordering::Relaxed);
    let path = cache.join(format!("size-sample-{}-{number}.mp4", std::process::id()));
    let settings = ExportSettings {
        content: Content::VideoOnly,
        ..settings.clone()
    };
    let output = if settings.is_hdr {
        Output::P010Hlg
    } else {
        Output::Nv12
    };

    let mut maker = FrameMaker::new(folder.to_owned(), project.clone(), video_id)?;
    // Never finished, so dropping it removes what it wrote.
    let mut exporter = Exporter::create(&path, &settings)?;
    let mut ranges = ranges.into_iter();
    let first = ranges.next().context("the video is empty")?;
    let mut head_bytes = 0;
    let mut frames = 0;
    for (is_head, range) in std::iter::once((true, first)).chain(ranges.map(|range| (false, range)))
    {
        for frame in range.clone() {
            if !is_wanted.load(Ordering::Relaxed) {
                return Ok(None);
            }
            match maker.make(frame, settings.width, settings.height, output)? {
                RenderedFrame::Yuv(picture) => exporter.push_video(&picture)?,
                RenderedFrame::Bgra { .. } => bail!("the compositor returned a wrong format"),
            }
        }
        frames += range.end - range.start;
        if is_head {
            head_bytes = exporter.video_bytes();
        }
    }

    let total = exporter.video_bytes();
    let head_frames = first_frames(&settings, rate, head.min(duration));
    let sampled = first_frames(&settings, rate, frames);

    Ok(Some(if sampled > head_frames {
        PictureSize {
            head_bytes,
            head_frames,
            frame_bytes: total.saturating_sub(head_bytes) as f64 / (sampled - head_frames) as f64,
        }
    } else {
        PictureSize {
            head_bytes: 0,
            head_frames: 0,
            frame_bytes: total as f64 / sampled.max(1) as f64,
        }
    }))
}

fn first_frames(settings: &ExportSettings, rate: FrameRate, frames: i64) -> i64 {
    settings
        .frame_rate
        .micros_to_frames(rate.frames_to_micros(frames))
}
