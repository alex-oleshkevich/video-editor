use crate::player::DrawFailure;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, anyhow, bail, ensure};
use editor_core::{
    Clip, ClipBackground, ClipId, ColorAdjustment, Effect, Filter, Mask, Media, MediaId, Overlay,
    OverlayId, PlacedClip, Project, TransitionKind, Video, VideoFrame, VideoId, media_path,
};
use editor_media::{Decoder, MaskCache};
use editor_render::{
    ClipFrame, ClipSurround, Compositor, FrameScene, Incoming, MAX_SHOWN_OVERLAYS, Output,
    OverlayFrame, Picture, RenderedFrame, SceneFrames, ScreenColor, clip_ticks, frame_scene,
    needs_surround, overlay_ticks, screen_color, shown_clip, shown_overlays, sticker_frame,
};

/// Neighbour clips and their background images stay open, so playing over a cut never waits for a
/// file.
// A still is taken past the first moment, where a flash is all white.
const SAMPLE_SECONDS: f32 = 0.1;
const MAX_OPEN_DECODERS: usize = 6 + MAX_SHOWN_OVERLAYS;
/// Sources being opened off the preview thread at once.
const MAX_OPENING: usize = MAX_SHOWN_OVERLAYS + 1;

pub struct PreviewFrame {
    pub frame: i64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// The file of an overlay that could not be read and is left out.
    pub missing_overlay: Option<MediaId>,
}

/// Makes any frame of a video. The preview and the export both use it, so they match.
pub struct FrameMaker {
    folder: PathBuf,
    project: Arc<Project>,
    video_id: VideoId,
    compositor: Compositor,
    decoders: HashMap<Source, OpenDecoder>,
    opening: HashMap<Source, JoinHandle<Result<OpenDecoder>>>,
    /// Not opened again on every frame; an edit gives them another chance.
    broken_overlays: HashSet<OverlayId>,
    pub(crate) missing_overlay: Option<MediaId>,
    is_clean: bool,
    uses: u64,
    masks: MaskCache,
    /// An export fails on a missing mask; the preview shows the whole picture until it is made.
    pub(crate) requires_masks: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    // With the media: a clip can be given another file, and its old decoder must not serve it.
    Clip(ClipId, MediaId),
    Overlay(OverlayId),
    Background(MediaId),
}

struct OpenDecoder {
    decoder: Decoder,
    screen: Option<(i64, ScreenColor)>,
    last_use: u64,
}

impl FrameMaker {
    pub fn new(folder: PathBuf, project: Arc<Project>, video_id: VideoId) -> Result<Self> {
        Ok(Self::with_compositor(
            folder,
            project,
            video_id,
            Compositor::new()?,
        ))
    }

    pub(crate) fn with_compositor(
        folder: PathBuf,
        project: Arc<Project>,
        video_id: VideoId,
        compositor: Compositor,
    ) -> Self {
        let masks = MaskCache::of_project(&folder);
        Self {
            masks,
            requires_masks: false,
            folder,
            project,
            video_id,
            compositor,
            decoders: HashMap::new(),
            opening: HashMap::new(),
            broken_overlays: HashSet::new(),
            missing_overlay: None,
            is_clean: false,
            uses: 0,
        }
    }

    pub fn set_project(&mut self, project: Arc<Project>, video_id: VideoId) {
        self.project = project;
        self.video_id = video_id;
        self.broken_overlays.clear();
        self.opening.clear();
    }

    pub fn video(&self) -> Result<&Video> {
        self.project
            .video(self.video_id)
            .context("the video is not in the project")
    }

    pub fn make(
        &mut self,
        frame: i64,
        width: u32,
        height: u32,
        output: Output,
    ) -> Result<RenderedFrame> {
        let project = self.project.clone();
        let video = project
            .video(self.video_id)
            .context("the video is not in the project")?;

        let (shown, transition) = shown_clip(video, frame);
        let frames = SceneFrames {
            clip: shown
                .map(|placed| self.clip_frame(video, placed, frame))
                .transpose()?,
            incoming: transition
                .map(|placed| anyhow::Ok((self.clip_frame(video, placed.to, frame)?, placed)))
                .transpose()?,
            overlays: self.overlay_frames(video, frame, (width, height), output)?,
        };
        let scene = frame_scene(video, frame, width, &frames, self.is_clean);

        self.compositor
            .render(&scene, width, height, output)
            .context(DrawFailure)
    }

    pub fn pictures(
        &mut self,
        frames: &[i64],
        width: u32,
        height: u32,
    ) -> Result<Vec<PreviewFrame>> {
        frames
            .iter()
            .map(|&frame| preview_frame(frame, self.make(frame, width, height, Output::Bgra8)?))
            .collect()
    }

    /// What the cut-out keeps of this source frame.
    fn mask(&self, is_cut_out: bool, media_id: MediaId, ticks: i64) -> Result<Option<Arc<Mask>>> {
        if !is_cut_out {
            return Ok(None);
        }
        let mask = self.masks.load(media_id, ticks);
        ensure!(
            mask.is_some() || !self.requires_masks,
            "the cut-out is not ready"
        );

        Ok(mask.map(Arc::new))
    }

    /// `None` for a clip that fills the frame as it is.
    fn surround(&mut self, clip: &Clip, ticks: i64) -> Result<Option<ClipSurround>> {
        if !needs_surround(clip) {
            return Ok(None);
        }

        let screen = match clip.green_screen {
            Some(_) => self.clip_screen(clip)?,
            None => ScreenColor::default(),
        };
        let image = match clip.background {
            Some(ClipBackground::Image { media_id }) => Some(self.background_image(media_id)?),
            _ => None,
        };

        let mask = self.mask(clip.is_cut_out, clip.media_id, ticks)?;

        Ok(Some(ClipSurround {
            screen,
            image,
            mask,
        }))
    }

    fn clip_screen(&mut self, clip: &Clip) -> Result<ScreenColor> {
        let project = self.project.clone();
        let media = project
            .media(clip.media_id)
            .context("the clip has no media")?;
        let open = self.open_decoder(Source::Clip(clip.clip_id, clip.media_id), media)?;
        open.screen_at(clip.source_start)
    }

    fn background_image(&mut self, media_id: MediaId) -> Result<Arc<VideoFrame>> {
        let project = self.project.clone();
        let media = project
            .media(media_id)
            .context("the background has no media")?;
        self.open_decoder(Source::Background(media_id), media)?
            .decoder
            .frame_at(0)
    }

    /// Opens the next clip and the overlays of the next second before playback gets to them.
    /// Opening a file takes longer than the frames made ahead last, so it runs on its own thread.
    pub fn prepare_ahead(&mut self, frame: i64) {
        let project = self.project.clone();
        let Some(video) = project.video(self.video_id) else {
            return;
        };

        let second = video.frame_rate.micros_to_frames(1_000_000);
        let overlays = video
            .overlays
            .iter()
            .filter(|overlay| (frame..=frame + second).contains(&overlay.start))
            .filter(|overlay| !self.broken_overlays.contains(&overlay.overlay_id))
            .filter(|overlay| overlay.sticker.is_none())
            .filter_map(|overlay| {
                let media = project.media(overlay.media_id)?;
                let ticks = overlay_ticks(video, media, overlay, 0);
                let screen_at = overlay.green_screen.map(|_| 0);
                Some((Source::Overlay(overlay.overlay_id), media, ticks, screen_at))
            });
        let current = video.clip_at(frame);
        // At a cut the clip opened ahead becomes the current one, before anything has used it.
        let reached =
            current.map(|current| Source::Clip(current.clip.clip_id, current.clip.media_id));
        let next_clip = current
            .and_then(|current| video.placed_clips().nth(current.index + 1))
            .and_then(|next| {
                let clip = next.clip;
                let media = project.media(clip.media_id)?;
                let screen_at = clip.green_screen.map(|_| clip.source_start);
                let source = Source::Clip(clip.clip_id, clip.media_id);
                Some((source, media, clip.source_start, screen_at))
            });
        let wanted: Vec<_> = next_clip.into_iter().chain(overlays).collect();

        self.opening.retain(|source, _| {
            Some(*source) == reached || wanted.iter().any(|(wanted, ..)| wanted == source)
        });
        for (source, media, ticks, screen_at) in wanted {
            if self.opening.len() >= MAX_OPENING {
                break;
            }
            if self.decoders.contains_key(&source) || self.opening.contains_key(&source) {
                continue;
            }
            let Some(path) = media_path(&self.folder, &media.file) else {
                continue;
            };
            let spawned = thread::Builder::new()
                .name("open-ahead".into())
                .spawn(move || {
                    let mut open = OpenDecoder::new(source, &path)?;
                    if let Some(at) = screen_at {
                        open.screen_at(at)?;
                    }
                    open.decoder.frame_at(ticks)?;
                    Ok(open)
                });
            // Without a thread the source is opened when it is reached.
            if let Ok(opening) = spawned {
                self.opening.insert(source, opening);
            }
        }
    }

    /// The overlays on the screen. A lost one is left out of the preview and fails an export.
    fn overlay_frames<'a>(
        &mut self,
        video: &'a Video,
        frame: i64,
        size: (u32, u32),
        output: Output,
    ) -> Result<Vec<OverlayFrame<'a>>> {
        let shown = if self.is_clean {
            Vec::new()
        } else {
            shown_overlays(video, frame)
        };

        self.missing_overlay = None;
        let mut frames = Vec::with_capacity(shown.len());
        for overlay in shown {
            if let Some(sticker) = overlay.sticker {
                let drawing = sticker_frame(overlay, sticker, frame - overlay.start, size)?;
                frames.push(OverlayFrame {
                    overlay,
                    frame: Arc::new(drawing),
                    screen: ScreenColor::default(),
                    mask: None,
                });
                continue;
            }
            if output == Output::Bgra8 && self.broken_overlays.contains(&overlay.overlay_id) {
                self.missing_overlay = Some(overlay.media_id);
                continue;
            }
            match self.decode_overlay(video, overlay, frame - overlay.start) {
                Ok((frame, screen, mask)) => frames.push(OverlayFrame {
                    overlay,
                    frame,
                    screen,
                    mask,
                }),
                Err(error) if output == Output::Bgra8 => {
                    tracing::warn!(error = format!("{error:#}"), "an overlay is left out");
                    self.broken_overlays.insert(overlay.overlay_id);
                    self.missing_overlay = Some(overlay.media_id);
                }
                Err(error) => return Err(error),
            }
        }

        Ok(frames)
    }

    fn decode_overlay(
        &mut self,
        video: &Video,
        overlay: &Overlay,
        frames_in: i64,
    ) -> Result<(Arc<VideoFrame>, ScreenColor, Option<Arc<Mask>>)> {
        let project = self.project.clone();
        let media = project
            .media(overlay.media_id)
            .context("the overlay has no media")?;
        let ticks = overlay_ticks(video, media, overlay, frames_in);

        let open = self.open_decoder(Source::Overlay(overlay.overlay_id), media)?;
        let screen = open.screen_at(0)?;
        let decoded = open.decoder.frame_at(ticks)?;
        let mask = self.mask(overlay.is_cut_out, overlay.media_id, decoded.ticks)?;

        Ok((decoded, screen, mask))
    }

    fn clip_frame<'a>(
        &mut self,
        video: &Video,
        placed: PlacedClip<'a>,
        frame: i64,
    ) -> Result<ClipFrame<'a>> {
        let clip = placed.clip;
        let project = self.project.clone();
        let media = project
            .media(clip.media_id)
            .context("the clip has no media")?;
        let ticks = clip_ticks(video, media, clip, frame - placed.start);

        let open = self.open_decoder(Source::Clip(clip.clip_id, clip.media_id), media)?;
        let decoded = open.decoder.frame_at(ticks)?;
        let surround = self.surround(clip, decoded.ticks)?;

        Ok(ClipFrame {
            placed,
            frame: decoded,
            surround,
        })
    }

    fn open_decoder(&mut self, source: Source, media: &Media) -> Result<&mut OpenDecoder> {
        self.uses += 1;
        if !self.decoders.contains_key(&source) {
            let opened = match self.opening.remove(&source) {
                Some(opening) => opening
                    .join()
                    .map_err(|_| anyhow!("opening a source failed"))??,
                None => {
                    let path = media_path(&self.folder, &media.file)
                        .context("the media path leaves the project")?;
                    OpenDecoder::new(source, &path)?
                }
            };

            self.close_oldest_decoder();
            self.decoders.insert(source, opened);
        }

        let open = self
            .decoders
            .get_mut(&source)
            .context("the decoder is not open")?;
        open.last_use = self.uses;
        Ok(open)
    }

    fn close_oldest_decoder(&mut self) {
        if self.decoders.len() < MAX_OPEN_DECODERS {
            return;
        }

        let oldest = self
            .decoders
            .iter()
            .min_by_key(|(_, open)| open.last_use)
            .map(|(source, _)| *source);
        if let Some(source) = oldest {
            self.decoders.remove(&source);
        }
    }
}

impl OpenDecoder {
    fn screen_at(&mut self, ticks: i64) -> Result<ScreenColor> {
        if let Some((sampled_at, screen)) = self.screen
            && sampled_at == ticks
        {
            return Ok(screen);
        }

        let screen = screen_color(&*self.decoder.frame_at(ticks)?);
        self.screen = Some((ticks, screen));
        Ok(screen)
    }

    fn new(source: Source, path: &Path) -> Result<Self> {
        let decoder = match source {
            Source::Overlay(_) => Decoder::open_with_alpha(path),
            Source::Clip(..) | Source::Background(_) => Decoder::open(path),
        }?;

        Ok(Self {
            decoder,
            screen: None,
            last_use: 0,
        })
    }
}

/// Whether the border of the first picture is mostly one green or blue tone.
pub fn has_green_screen(path: &Path) -> Result<bool> {
    let first = Decoder::open_with_alpha(path)?.frame_at(0)?;
    Ok(screen_color(&first).covers_border)
}

/// A frame of a source and how its clip changes it.
#[derive(Clone, PartialEq)]
pub struct ClipPicture {
    pub path: PathBuf,
    pub ticks: i64,
    pub color: ColorAdjustment,
    pub filter: Option<Filter>,
    pub effect: Option<Effect>,
}

/// Finished frames of a video, for places that show them once.
pub fn video_pictures(
    folder: PathBuf,
    project: Arc<Project>,
    video_id: VideoId,
    frames: &[i64],
    width: u32,
    height: u32,
) -> Result<Vec<PreviewFrame>> {
    FrameMaker::new(folder, project, video_id)?.pictures(frames, width, height)
}

pub fn cover_picture(
    folder: PathBuf,
    project: Arc<Project>,
    media_id: MediaId,
    width: u32,
    height: u32,
) -> Result<PreviewFrame> {
    let media = project.media(media_id).context("cover image is missing")?;
    let mut video = Video::vertical(String::new());
    video.width = width;
    video.height = height;
    video.clips.push(Clip::new(media_id, 0, 1));
    let video_id = video.video_id;
    let mut cover = Project::new("");
    cover.videos = vec![video];
    cover.media.push(media.clone());
    let mut maker = FrameMaker::new(folder, Arc::new(cover), video_id)?;
    preview_frame(0, maker.make(0, width, height, Output::Bgra8)?)
}

/// The same without captions, titles and overlays: a picture to generate from.
pub fn clean_video_pictures(
    folder: PathBuf,
    project: Arc<Project>,
    video_id: VideoId,
    frames: &[i64],
    width: u32,
    height: u32,
) -> Result<Vec<PreviewFrame>> {
    let mut maker = FrameMaker::new(folder, project, video_id)?;
    maker.is_clean = true;
    maker.pictures(frames, width, height)
}

/// One frame of a source with each of the looks, to choose from.
pub fn look_samples(
    path: &Path,
    ticks: i64,
    looks: &[(ColorAdjustment, Option<Filter>, Option<Effect>)],
    width: u32,
    height: u32,
) -> Result<Vec<PreviewFrame>> {
    let frame = Decoder::open(path)?.frame_at(ticks)?;
    let mut compositor = Compositor::new()?;

    looks
        .iter()
        .map(|(color, filter, effect)| {
            let picture = Picture {
                frame: &frame,
                color: *color,
                filter: *filter,
                effect: *effect,
                layout: None,
            };
            sample(&mut compositor, picture, None, width, height)
        })
        .collect()
}

/// The transitions between two frames, each at its own progress, to choose from.
pub fn transition_samples(
    leaving: &ClipPicture,
    arriving: &ClipPicture,
    shots: &[(TransitionKind, f32)],
    width: u32,
    height: u32,
) -> Result<Vec<PreviewFrame>> {
    let leaving_frame = Decoder::open(&leaving.path)?.frame_at(leaving.ticks)?;
    let arriving_frame = Decoder::open(&arriving.path)?.frame_at(arriving.ticks)?;
    let mut compositor = Compositor::new()?;

    shots
        .iter()
        .map(|&(kind, progress)| {
            let incoming = Incoming {
                picture: Picture {
                    frame: &arriving_frame,
                    color: arriving.color,
                    filter: arriving.filter,
                    effect: arriving.effect,
                    layout: None,
                },
                kind,
                progress,
            };
            let picture = Picture {
                frame: &leaving_frame,
                color: leaving.color,
                filter: leaving.filter,
                effect: leaving.effect,
                layout: None,
            };
            sample(&mut compositor, picture, Some(incoming), width, height)
        })
        .collect()
}

fn sample(
    compositor: &mut Compositor,
    picture: Picture,
    incoming: Option<Incoming>,
    width: u32,
    height: u32,
) -> Result<PreviewFrame> {
    let scene = FrameScene {
        effect_layers: Vec::new(),
        progress_bar: None,
        picture: Some(picture),
        incoming,
        seconds: SAMPLE_SECONDS,
        overlays: Vec::new(),
        caption: None,
        titles: Vec::new(),
    };

    preview_frame(0, compositor.render(&scene, width, height, Output::Bgra8)?)
}

pub(crate) fn preview_frame(frame: i64, rendered: RenderedFrame) -> Result<PreviewFrame> {
    match rendered {
        RenderedFrame::Bgra {
            width,
            height,
            bytes,
        } => Ok(PreviewFrame {
            frame,
            width,
            height,
            bgra: bytes,
            missing_overlay: None,
        }),
        RenderedFrame::Yuv(_) => bail!("a preview picture must be BGRA"),
    }
}
