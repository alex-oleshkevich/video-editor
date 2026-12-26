use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, bail};
use editor_core::{Project, VideoId};
use editor_media::{
    AudioMixer, ExportSettings, Exporter, Leveler, PartFile, SAMPLE_RATE, save_still,
};
use editor_render::{Output, RenderedFrame};

use crate::frames::FrameMaker;

const CHANNELS: i64 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportStatus {
    Running { percent: u32 },
    Finished,
    Cancelled,
    Failed(Option<io::ErrorKind>),
}

/// One export on a thread of its own. It keeps the project it started with, so edits made during
/// the export do not change the file.
pub struct ExportJob {
    pub path: PathBuf,
    shared: Arc<Shared>,
}

struct Shared {
    done_frames: AtomicI64,
    total_frames: i64,
    is_cancelled: AtomicBool,
    result: Mutex<Option<ExportStatus>>,
}

impl ExportJob {
    pub fn start(
        folder: PathBuf,
        project: Arc<Project>,
        video_id: VideoId,
        settings: ExportSettings,
        path: PathBuf,
    ) -> Result<Self> {
        let total_frames = project
            .video(video_id)
            .context("the video is not in the project")?
            .duration();

        Self::start_part(folder, project, video_id, settings, path, 0..total_frames)
    }

    /// Only these frames of the video, for a platform that takes it in parts.
    pub fn start_part(
        folder: PathBuf,
        project: Arc<Project>,
        video_id: VideoId,
        settings: ExportSettings,
        path: PathBuf,
        frames: Range<i64>,
    ) -> Result<Self> {
        if frames.is_empty() {
            bail!("the video is empty");
        }

        Self::spawn(path.clone(), frames.end - frames.start, move |shared| {
            write(&folder, project, video_id, &settings, &path, frames, shared)
        })
    }

    /// Another platform gets the same file, so the video is not rendered again.
    pub fn copy(finished: PathBuf, path: PathBuf) -> Result<Self> {
        Self::spawn(path.clone(), 1, move |shared| {
            let mut part = PartFile::create(&path)?;
            io::copy(&mut std::fs::File::open(&finished)?, part.file())?;
            if !shared.is_cancelled.load(Ordering::Relaxed) {
                part.publish()?;
            }
            Ok(())
        })
    }

    fn spawn(
        path: PathBuf,
        total_frames: i64,
        work: impl FnOnce(&Shared) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let shared = Arc::new(Shared {
            done_frames: AtomicI64::new(0),
            total_frames,
            is_cancelled: AtomicBool::new(false),
            result: Mutex::new(None),
        });

        std::thread::Builder::new().name("export".into()).spawn({
            let shared = shared.clone();
            move || {
                let status = match work(&shared) {
                    Ok(()) if shared.is_cancelled.load(Ordering::Relaxed) => {
                        ExportStatus::Cancelled
                    }
                    Ok(()) => ExportStatus::Finished,
                    Err(error) => {
                        tracing::warn!(error = format!("{error:#}"), "export failed");
                        let kind = error.downcast_ref::<io::Error>().map(io::Error::kind);
                        ExportStatus::Failed(kind)
                    }
                };
                *shared.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(status);
            }
        })?;

        Ok(Self { path, shared })
    }

    pub fn status(&self) -> ExportStatus {
        let result = self
            .shared
            .result
            .lock()
            .unwrap_or_else(PoisonError::into_inner);

        result.clone().unwrap_or_else(|| {
            let done = self.shared.done_frames.load(Ordering::Relaxed);
            ExportStatus::Running {
                percent: (done * 100 / self.shared.total_frames) as u32,
            }
        })
    }

    pub fn cancel(&self) {
        self.shared.is_cancelled.store(true, Ordering::Relaxed);
    }
}

fn write(
    folder: &Path,
    project: Arc<Project>,
    video_id: VideoId,
    settings: &ExportSettings,
    path: &Path,
    frames: Range<i64>,
    shared: &Shared,
) -> Result<()> {
    let content = settings.content;
    if content.is_still() {
        let mut maker = FrameMaker::new(folder.to_owned(), project, video_id)?;
        let frame = settings.still_frame.clamp(0, frames.end - 1);
        let RenderedFrame::Bgra {
            width,
            height,
            bytes,
        } = maker.make(frame, settings.width, settings.height, Output::Bgra8)?
        else {
            bail!("the compositor returned a wrong format");
        };
        return save_still(path, content, width, height, &bytes);
    }

    let mut maker = content
        .has_video()
        .then(|| FrameMaker::new(folder.to_owned(), project.clone(), video_id))
        .transpose()?;
    let mut mixer = content
        .has_sound()
        .then(|| AudioMixer::new(folder, project, video_id))
        .transpose()?;
    let mut exporter = Exporter::create(path, settings)?;
    let output = if settings.is_hdr {
        Output::P010Hlg
    } else {
        Output::Nv12
    };

    let mut leveler = None;
    if let Some(mixer) = mixer.as_mut().filter(|_| settings.is_loudness_even) {
        let pairs = samples_before(frames.end, settings) / CHANNELS;
        match Leveler::measure(mixer, pairs, &shared.is_cancelled) {
            Ok(measured) => leveler = measured,
            Err(_) if shared.is_cancelled.load(Ordering::Relaxed) => return Ok(()),
            Err(error) => return Err(error),
        }
    }

    if let Some(mixer) = &mut mixer {
        mixer.seek(frames.start)?;
    }
    let mut samples = Vec::new();
    for frame in frames.clone() {
        if shared.is_cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }

        if let Some(maker) = &mut maker {
            match maker.make(frame, settings.width, settings.height, output)? {
                RenderedFrame::Yuv(picture) => exporter.push_video(&picture)?,
                RenderedFrame::Bgra { .. } => bail!("the compositor returned a wrong format"),
            }
        }

        if let Some(mixer) = &mut mixer {
            let sample_range = samples_before(frame, settings)..samples_before(frame + 1, settings);
            samples.resize((sample_range.end - sample_range.start) as usize, 0.0);
            mixer.fill(&mut samples)?;
            if let Some(leveler) = &mut leveler {
                leveler.apply(&mut samples);
            }
            exporter.push_audio(&samples)?;
        }

        shared
            .done_frames
            .store(frame + 1 - frames.start, Ordering::Relaxed);
    }

    exporter.finish()
}

/// The first of `name`, `name 2`, … that no file has, so an export never replaces one.
pub fn free_path(folder: &Path, name: &str, extension: &str) -> PathBuf {
    // A link counts as taken, even one that leads nowhere.
    let is_free = |path: &PathBuf| path.symlink_metadata().is_err();
    let first = folder.join(format!("{name}{extension}"));
    if is_free(&first) {
        return first;
    }

    (2..)
        .map(|number| folder.join(format!("{name} {number}{extension}")))
        .find(is_free)
        .unwrap_or(first)
}

fn samples_before(frame: i64, settings: &ExportSettings) -> i64 {
    let rate = settings.frame_rate;
    frame * i64::from(rate.denominator) * i64::from(SAMPLE_RATE) / i64::from(rate.numerator)
        * CHANNELS
}
