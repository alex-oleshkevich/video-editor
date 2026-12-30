use std::fmt::{self, Display, Formatter};
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, bail};
use editor_core::{FrameRate, Project, VideoId, project_json};
use editor_media::{
    AudioMixer, Content, ExportFailure, ExportSettings, Exporter, Leveler, PartFile, SAMPLE_RATE,
    SourceReadError, give_memory_back, save_still,
};
use editor_render::{Output, RenderedFrame};

use crate::frames::{FrameMaker, cover_picture};

const CHANNELS: i64 = 2;
const MICROS_PER_MILLISECOND: i64 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportStatus {
    Running { percent: u32 },
    Finished,
    Cancelled,
    ReadFailed(ExportReadFailure),
    Failed(ExportFailure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportReadFailure {
    Source { name: String, at_ms: Option<i64> },
    Overlay,
}

impl Display for ExportReadFailure {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Source { .. } => "cannot read the source media",
            Self::Overlay => "cannot read an overlay",
        })
    }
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
    has_cover: bool,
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
        Self::start_range(folder, project, video_id, settings, path, frames, false)
    }

    pub fn start_render(
        folder: PathBuf,
        project: Arc<Project>,
        video_id: VideoId,
        settings: ExportSettings,
        path: PathBuf,
        frames: Option<Range<i64>>,
        edit: Arc<Project>,
    ) -> Result<Self> {
        let has_cover = settings.content.has_video();
        let duration = project
            .video(video_id)
            .context("the video is not in the project")?
            .duration();
        let frames = frames.unwrap_or(0..duration);
        if duration == 0 || frames.is_empty() {
            bail!("the video is empty");
        }
        Self::spawn(
            path.clone(),
            frames.end - frames.start,
            has_cover,
            true,
            move |shared| {
                let edit_path = path.with_extension("edit.json");
                let mut snapshot = PartFile::create(&edit_path)?;
                snapshot.file().write_all(&project_json(&edit)?)?;
                snapshot.file().sync_all()?;
                let written = write(&folder, project, video_id, &settings, &path, frames, shared)?;
                if written && let Err(error) = snapshot.publish() {
                    remove_export(&path);
                    if has_cover {
                        remove_export(&path.with_extension("cover.jpg"));
                    }
                    return Err(error.into());
                }
                Ok(written)
            },
        )
    }

    fn start_range(
        folder: PathBuf,
        project: Arc<Project>,
        video_id: VideoId,
        settings: ExportSettings,
        path: PathBuf,
        frames: Range<i64>,
        has_cover: bool,
    ) -> Result<Self> {
        if frames.is_empty() {
            bail!("the video is empty");
        }

        Self::spawn(
            path.clone(),
            frames.end - frames.start,
            has_cover,
            false,
            move |shared| write(&folder, project, video_id, &settings, &path, frames, shared),
        )
    }

    /// Another platform gets the same file, so the video is not rendered again.
    pub fn copy(finished: PathBuf, path: PathBuf) -> Result<Self> {
        Self::copy_files(finished, path, false, false)
    }

    pub fn copy_video(finished: PathBuf, path: PathBuf) -> Result<Self> {
        Self::copy_files(finished, path, true, false)
    }

    pub fn copy_render(finished: PathBuf, path: PathBuf, has_cover: bool) -> Result<Self> {
        Self::copy_files(finished, path, has_cover, true)
    }

    fn copy_files(
        finished: PathBuf,
        path: PathBuf,
        has_cover: bool,
        has_edit: bool,
    ) -> Result<Self> {
        Self::spawn(path.clone(), 1, has_cover, has_edit, move |shared| {
            let part = copy_part(&finished, &path)?;
            let cover_path = path.with_extension("cover.jpg");
            let cover = has_cover
                .then(|| copy_part(&finished.with_extension("cover.jpg"), &cover_path))
                .transpose()?;
            let edit_path = path.with_extension("edit.json");
            let edit = has_edit
                .then(|| copy_part(&finished.with_extension("edit.json"), &edit_path))
                .transpose()?;
            if shared.is_cancelled.load(Ordering::Relaxed) {
                return Ok(false);
            }
            if let Some(cover) = cover {
                cover.publish()?;
            }
            if let Err(error) = part.publish() {
                if has_cover {
                    remove_export(&cover_path);
                }
                return Err(error.into());
            }
            if let Some(edit) = edit
                && let Err(error) = edit.publish()
            {
                remove_export(&path);
                if has_cover {
                    remove_export(&cover_path);
                }
                return Err(error.into());
            }
            Ok(true)
        })
    }

    fn spawn(
        path: PathBuf,
        total_frames: i64,
        has_cover: bool,
        has_edit: bool,
        work: impl FnOnce(&Shared) -> Result<bool> + Send + 'static,
    ) -> Result<Self> {
        let shared = Arc::new(Shared {
            done_frames: AtomicI64::new(0),
            total_frames,
            has_cover,
            is_cancelled: AtomicBool::new(false),
            result: Mutex::new(None),
        });

        std::thread::Builder::new().name("export".into()).spawn({
            let shared = shared.clone();
            let path = path.clone();
            move || {
                let worked = work(&shared);
                give_memory_back();
                let lock = || shared.result.lock().unwrap_or_else(PoisonError::into_inner);
                let mut result = lock();
                if shared.is_cancelled.load(Ordering::Relaxed) {
                    if matches!(worked, Ok(true)) {
                        drop(result);
                        remove_export(&path);
                        if has_cover {
                            remove_export(&path.with_extension("cover.jpg"));
                        }
                        if has_edit {
                            remove_export(&path.with_extension("edit.json"));
                        }
                        result = lock();
                    }
                    *result = Some(ExportStatus::Cancelled);
                    return;
                }
                *result = Some(match worked {
                    Ok(_) => ExportStatus::Finished,
                    Err(error) => match error.downcast::<ExportReadFailure>() {
                        Ok(reason) => ExportStatus::ReadFailed(reason),
                        Err(error) => {
                            let failure = ExportFailure::of(&error);
                            tracing::warn!(?failure, "export failed");
                            ExportStatus::Failed(failure)
                        }
                    },
                });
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

    pub fn cancel(&self) -> bool {
        let result = self
            .shared
            .result
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if result.is_some() {
            return false;
        }
        self.shared.is_cancelled.store(true, Ordering::Relaxed);
        true
    }
}

fn copy_part(source: &Path, target: &Path) -> Result<PartFile> {
    let mut part = PartFile::create(target)?;
    io::copy(&mut std::fs::File::open(source)?, part.file())?;
    Ok(part)
}

fn remove_export(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        tracing::warn!(kind = ?error.kind(), "cannot remove an unfinished export");
    }
}

fn still_picture(
    maker: &mut FrameMaker,
    frame: i64,
    settings: &ExportSettings,
) -> Result<(u32, u32, Vec<u8>)> {
    let rate = maker.video()?.frame_rate;
    let RenderedFrame::Bgra {
        width,
        height,
        bytes,
    } = maker
        .make(frame, settings.width, settings.height, Output::Bgra8)
        .map_err(|error| source_at(error, Some(frame), rate))?
    else {
        bail!("the compositor returned a wrong format");
    };
    if maker.missing_overlay.is_some() {
        return Err(anyhow::Error::msg(ExportReadFailure::Overlay));
    }
    Ok((width, height, bytes))
}

fn source_at(error: anyhow::Error, frame: Option<i64>, rate: FrameRate) -> anyhow::Error {
    match error.downcast::<SourceReadError>() {
        Ok(source) => anyhow::Error::msg(ExportReadFailure::Source {
            name: source.name,
            at_ms: frame.map(|frame| rate.frames_to_micros(frame) / MICROS_PER_MILLISECOND),
        }),
        Err(error) => error,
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
) -> Result<bool> {
    let content = settings.content;
    let rate = project
        .video(video_id)
        .context("the video is not in the project")?
        .frame_rate;
    if content.is_still() {
        let mut maker = FrameMaker::new(folder.to_owned(), project, video_id)?;
        maker.requires_masks = true;
        let frame = settings.still_frame.clamp(0, frames.end - 1);
        let (width, height, bytes) = still_picture(&mut maker, frame, settings)?;
        if shared.is_cancelled.load(Ordering::Relaxed) {
            return Ok(false);
        }
        save_still(path, content, width, height, &bytes)?;
        return Ok(true);
    }

    let mut maker = content
        .has_video()
        .then(|| FrameMaker::new(folder.to_owned(), project.clone(), video_id))
        .transpose()?;
    if let Some(maker) = &mut maker {
        maker.requires_masks = true;
    }
    let mut mixer = content
        .has_sound()
        .then(|| AudioMixer::new(folder, project.clone(), video_id))
        .transpose()?;
    let mut exporter = Exporter::create(path, settings)?;
    let output = if settings.is_hdr {
        Output::P010Hlg
    } else {
        Output::Nv12
    };

    let mut leveler = None;
    if let Some(mixer) = mixer.as_mut().filter(|_| settings.is_loudness_even) {
        let first = samples_before(frames.start, settings)?;
        let pairs = (samples_before(frames.end, settings)? - first) / CHANNELS;
        match Leveler::measure(mixer, frames.start, pairs, &shared.is_cancelled) {
            Ok(measured) => leveler = Some(measured),
            Err(_) if shared.is_cancelled.load(Ordering::Relaxed) => return Ok(false),
            Err(error) => return Err(source_at(error, None, rate)),
        }
    }

    if let Some(mixer) = &mut mixer {
        mixer.seek(frames.start)?;
    }
    let mut samples = Vec::new();
    for frame in frames.clone() {
        if shared.is_cancelled.load(Ordering::Relaxed) {
            return Ok(false);
        }

        if let Some(maker) = &mut maker {
            match maker
                .make(frame, settings.width, settings.height, output)
                .map_err(|error| source_at(error, Some(frame), rate))?
            {
                RenderedFrame::Yuv(picture) => exporter.push_video(&picture)?,
                RenderedFrame::Bgra { .. } => bail!("the compositor returned a wrong format"),
            }
        }

        if let Some(mixer) = &mut mixer {
            let next = frame.checked_add(1).context("export frame out of range")?;
            let start = samples_before(frame, settings)?;
            let end = samples_before(next, settings)?;
            let count = usize::try_from(i128::from(end) - i128::from(start))
                .context("export sample count out of range")?;
            samples.resize(count, 0.0);
            mixer
                .fill(&mut samples)
                .map_err(|error| source_at(error, Some(frame), rate))?;
            if let Some(leveler) = &mut leveler {
                leveler.apply(&mut samples);
            }
            exporter.push_audio(&samples)?;
        }

        shared
            .done_frames
            .store(frame + 1 - frames.start, Ordering::Relaxed);
    }

    if shared.is_cancelled.load(Ordering::Relaxed) {
        return Ok(false);
    }
    let cover_path = path.with_extension("cover.jpg");
    if let Some(maker) = maker.as_mut().filter(|_| shared.has_cover) {
        let video = maker.video()?;
        let (width, height, bytes) = if let Some(media_id) = video.cover_media_id {
            let picture = cover_picture(
                folder.to_owned(),
                project,
                media_id,
                settings.width,
                settings.height,
            )
            .map_err(|error| source_at(error, None, rate))?;
            (picture.width, picture.height, picture.bgra)
        } else {
            let cover_ms = video.cover_ms.unwrap_or_default();
            let frame = video
                .frame_rate
                .nearest_frame(cover_ms.saturating_mul(MICROS_PER_MILLISECOND))
                .clamp(0, video.duration().saturating_sub(1));
            still_picture(maker, frame, settings)?
        };
        save_still(&cover_path, Content::Jpeg, width, height, &bytes)?;
    }
    if let Err(error) = exporter.finish() {
        if shared.has_cover {
            remove_export(&cover_path);
        }
        return Err(error);
    }
    Ok(true)
}

/// The first of `name`, `name 2`, … that no file has, so an export never replaces one.
pub fn free_path(folder: &Path, name: &str, extension: &str) -> PathBuf {
    // A link counts as taken, even one that leads nowhere.
    let is_free = |path: &PathBuf| {
        path.symlink_metadata().is_err()
            && path.with_extension("edit.json").symlink_metadata().is_err()
            && (!matches!(extension, ".mp4" | ".webm")
                || path.with_extension("cover.jpg").symlink_metadata().is_err())
    };
    let first = folder.join(format!("{name}{extension}"));
    if is_free(&first) {
        return first;
    }

    (2..)
        .map(|number| folder.join(format!("{name} {number}{extension}")))
        .find(is_free)
        .unwrap_or(first)
}

fn samples_before(frame: i64, settings: &ExportSettings) -> Result<i64> {
    let rate = settings.frame_rate;
    let ticks = i128::from(frame) * i128::from(rate.denominator) * i128::from(SAMPLE_RATE);
    let pairs = ticks
        .checked_div(i128::from(rate.numerator))
        .context("invalid export frame rate")?;
    i64::try_from(pairs * i128::from(CHANNELS)).context("export sample count out of range")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn cancellation_during_publication_removes_the_file() -> Result<()> {
        let path = std::env::temp_dir().join(editor_core::MediaId::new().to_string());
        let target = path.clone();
        let (published, wait) = mpsc::channel();
        let (finished, resume) = mpsc::channel();
        let job = ExportJob::spawn(path.clone(), 1, false, false, move |_| {
            PartFile::create(&target)?.publish()?;
            published.send(())?;
            resume.recv()?;
            Ok(true)
        })?;

        let timeout = Duration::from_secs(2);
        wait.recv_timeout(timeout)?;
        assert!(job.cancel());
        finished.send(())?;
        let start = Instant::now();
        while matches!(job.status(), ExportStatus::Running { .. }) && start.elapsed() < timeout {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(job.status(), ExportStatus::Cancelled);
        assert!(!path.exists());
        Ok(())
    }
}
