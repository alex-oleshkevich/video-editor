use crate::player::DrawFailure;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, anyhow, bail};
use editor_core::{
    Clip, ClipBackground, ClipId, ColorAdjustment, Effect, Filter, FrameRate, Media, MediaId,
    MediaKind, Overlay, OverlayId, PlacedClip, Pose, Project, Property, TrackKind, TransitionKind,
    Video, VideoFrame, VideoId, media_path,
};
use editor_media::Decoder;
use editor_render::{
    Backdrop, CaptionLayer, ClipLayout, Compositor, FrameScene, Incoming, MAX_SHOWN_OVERLAYS,
    Output, OverlayPicture, Picture, RenderedFrame, ScreenColor, screen_color,
};

/// Neighbour clips and their background images stay open, so playing over a cut never waits for a
/// file.
// A still is taken past the first moment, where a flash is all white.
const SAMPLE_SECONDS: f32 = 0.1;
const MAX_OPEN_DECODERS: usize = 6 + MAX_SHOWN_OVERLAYS;
/// Sources being opened off the preview thread at once.
const MAX_OPENING: usize = MAX_SHOWN_OVERLAYS + 1;
const MICROS_PER_SECOND: f32 = 1_000_000.0;
/// A small number of seconds keeps the noise exact in a 32-bit float.
const NOISE_LOOP_MICROS: i64 = 60_000_000;

pub struct PreviewFrame {
    pub frame: i64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// The file of an overlay that could not be read and is left out.
    pub missing_overlay: Option<MediaId>,
}

pub fn caption_layer(video: &Video, frame: i64) -> Option<CaptionLayer<'_>> {
    video.caption_at(frame).map(|caption| CaptionLayer {
        text: &caption.text,
        style: video.caption_style,
        look: video.caption_look_of(caption),
        progress_percent: ((frame - caption.start) * 100 / caption.duration) as u32,
        words_said: (!caption.words.is_empty()).then(|| {
            let into = frame - caption.start;
            caption
                .words
                .iter()
                .filter(|word| word.start <= into)
                .count()
        }),
        words_per_line: video.words_per_line,
    })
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
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    // With the media: a clip can be given another file, and its old decoder must not serve it.
    Clip(ClipId, MediaId),
    Overlay(OverlayId),
    Background(MediaId),
}

/// What a clip needs beside its own picture when it does not simply fill the frame.
struct ClipSurround {
    screen: ScreenColor,
    image: Option<Arc<VideoFrame>>,
}

struct OpenDecoder {
    decoder: Decoder,
    /// Measured once on the first picture of an overlay.
    screen: Option<ScreenColor>,
    last_use: u64,
}

impl FrameMaker {
    pub fn new(folder: PathBuf, project: Arc<Project>, video_id: VideoId) -> Result<Self> {
        Ok(Self {
            folder,
            project,
            video_id,
            compositor: Compositor::new()?,
            decoders: HashMap::new(),
            opening: HashMap::new(),
            broken_overlays: HashSet::new(),
            missing_overlay: None,
            is_clean: false,
            uses: 0,
        })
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

        let is_main_shown = !video.tracks.main.is_hidden;
        let transition = video
            .placed_transitions()
            .find(|placed| is_main_shown && placed.contains(frame));
        let shown = transition
            .map(|placed| placed.from)
            .or_else(|| video.clip_at(frame).filter(|_| is_main_shown));
        let mut decode = |placed: PlacedClip| self.decode(video, placed, frame - placed.start);
        let shown_frame = shown.map(&mut decode).transpose()?;
        let next_frame = transition.map(|placed| decode(placed.to)).transpose()?;
        let shown_around = shown.map(|placed| self.surround(placed.clip)).transpose()?;
        let next_around = transition
            .map(|placed| self.surround(placed.to.clip))
            .transpose()?;

        let overlays = self.overlay_pictures(video, frame, output)?;

        let into = |placed: PlacedClip| frame - placed.start;
        let seconds = video.frame_rate.frames_to_micros(frame) % NOISE_LOOP_MICROS;
        let scene = FrameScene {
            picture: shown_frame.as_deref().zip(shown).map(|(frame, placed)| {
                clip_picture(
                    frame,
                    placed.clip,
                    shown_around.as_ref().and_then(Option::as_ref),
                    (into(placed), video.frame_rate),
                )
            }),
            incoming: next_frame
                .as_deref()
                .zip(transition)
                .map(|(next, placed)| Incoming {
                    picture: clip_picture(
                        next,
                        placed.to.clip,
                        next_around.as_ref().and_then(Option::as_ref),
                        (into(placed.to), video.frame_rate),
                    ),
                    kind: placed.transition.kind,
                    progress: placed.progress(frame),
                }),
            seconds: seconds as f32 / MICROS_PER_SECOND,
            overlays: overlays
                .iter()
                .map(|(overlay, picture, screen)| OverlayPicture {
                    overlay,
                    pose: overlay.pose_at(frame - overlay.start),
                    frame: picture,
                    screen: *screen,
                })
                .collect(),
            caption: caption_layer(video, frame)
                .filter(|_| !self.is_clean && !video.tracks.captions.is_hidden),
            titles: video
                .titles_by_track()
                .into_iter()
                .filter(|title| !video.tracks.get(TrackKind::Text, title.track).is_hidden)
                .filter(|_| !self.is_clean)
                .filter(|title| (title.start..title.start + title.duration).contains(&frame))
                .map(|title| (title, title.pose_at(frame - title.start, video.frame_rate)))
                .collect(),
        };

        self.compositor
            .render(&scene, width, height, output)
            .context(DrawFailure)
    }

    fn pictures(&mut self, frames: &[i64], width: u32, height: u32) -> Result<Vec<PreviewFrame>> {
        frames
            .iter()
            .map(|&frame| preview_frame(frame, self.make(frame, width, height, Output::Bgra8)?))
            .collect()
    }

    /// `None` for a clip that fills the frame as it is.
    fn surround(&mut self, clip: &Clip) -> Result<Option<ClipSurround>> {
        let is_moved = clip.camera.is_some()
            || clip.keyframes.iter().any(|keyframe| {
                matches!(
                    keyframe.property,
                    Property::CenterX
                        | Property::CenterY
                        | Property::ScalePercent
                        | Property::RotationDegrees
                        | Property::OpacityPercent
                )
            });
        if clip.placement.is_none() && clip.green_screen.is_none() && !is_moved {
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

        Ok(Some(ClipSurround { screen, image }))
    }

    fn clip_screen(&mut self, clip: &Clip) -> Result<ScreenColor> {
        let project = self.project.clone();
        let media = project
            .media(clip.media_id)
            .context("the clip has no media")?;
        let open = self.open_decoder(Source::Clip(clip.clip_id, clip.media_id), media)?;
        if let Some(screen) = open.screen {
            return Ok(screen);
        }

        let first = open.decoder.frame_at(clip.source_start)?;
        Ok(*open.screen.insert(screen_color(&first)))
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
                        open.screen = Some(screen_color(&*open.decoder.frame_at(at)?));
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
    fn overlay_pictures<'a>(
        &mut self,
        video: &'a Video,
        frame: i64,
        output: Output,
    ) -> Result<Vec<(&'a Overlay, Arc<VideoFrame>, ScreenColor)>> {
        let shown: Vec<&Overlay> = video
            .overlays
            .iter()
            .filter(|_| !video.tracks.overlays.is_hidden && !self.is_clean)
            .filter(|overlay| (overlay.start..overlay.start + overlay.duration).contains(&frame))
            .collect();
        let top = &shown[shown.len().saturating_sub(MAX_SHOWN_OVERLAYS)..];

        self.missing_overlay = None;
        let mut pictures = Vec::with_capacity(top.len());
        for &overlay in top {
            if output == Output::Bgra8 && self.broken_overlays.contains(&overlay.overlay_id) {
                self.missing_overlay = Some(overlay.media_id);
                continue;
            }
            match self.decode_overlay(video, overlay, frame - overlay.start) {
                Ok((picture, screen)) => pictures.push((overlay, picture, screen)),
                Err(error) if output == Output::Bgra8 => {
                    tracing::warn!(error = format!("{error:#}"), "an overlay is left out");
                    self.broken_overlays.insert(overlay.overlay_id);
                    self.missing_overlay = Some(overlay.media_id);
                }
                Err(error) => return Err(error),
            }
        }

        Ok(pictures)
    }

    fn decode_overlay(
        &mut self,
        video: &Video,
        overlay: &Overlay,
        frames_in: i64,
    ) -> Result<(Arc<VideoFrame>, ScreenColor)> {
        let project = self.project.clone();
        let media = project
            .media(overlay.media_id)
            .context("the overlay has no media")?;
        let ticks = overlay_ticks(video, media, overlay, frames_in);

        let open = self.open_decoder(Source::Overlay(overlay.overlay_id), media)?;
        let screen = match open.screen {
            Some(screen) => screen,
            None => *open
                .screen
                .insert(screen_color(&*open.decoder.frame_at(0)?)),
        };
        Ok((open.decoder.frame_at(ticks)?, screen))
    }

    fn decode(
        &mut self,
        video: &Video,
        placed: PlacedClip,
        frames_into_clip: i64,
    ) -> Result<Arc<VideoFrame>> {
        let clip = placed.clip;
        let media = self
            .project
            .media(clip.media_id)
            .context("the clip has no media")?;
        let mut ticks = clip.source_ticks_at(frames_into_clip, video.frame_rate, media.time_base)
            + media.time_base.slack();
        // Under a transition a clip goes past its cut; where the source ends, its last frame stays.
        if media.kind == MediaKind::Video {
            ticks = ticks.clamp(0, (media.duration - 1).max(0));
        }

        let project = self.project.clone();
        let media = project
            .media(clip.media_id)
            .context("the clip has no media")?;
        let open = self.open_decoder(Source::Clip(clip.clip_id, clip.media_id), media)?;
        open.decoder.frame_at(ticks)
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

fn clip_layout<'a>(clip: &Clip, around: &'a ClipSurround, pose: Pose) -> ClipLayout<'a> {
    let backdrop = match (clip.background, &around.image) {
        (Some(ClipBackground::Blur), _) => Backdrop::Blur,
        (Some(ClipBackground::Color { color }), _) => Backdrop::Color(color),
        (Some(ClipBackground::Image { .. }), Some(image)) => Backdrop::Image(image),
        _ => Backdrop::Black,
    };

    ClipLayout {
        placement: clip.placement.unwrap_or_default(),
        pose,
        green_screen: clip.green_screen,
        screen: around.screen,
        backdrop,
    }
}

/// The clip as it looks `at` frames after its start.
fn clip_picture<'a>(
    frame: &'a VideoFrame,
    clip: &Clip,
    around: Option<&'a ClipSurround>,
    (at, frame_rate): (i64, FrameRate),
) -> Picture<'a> {
    Picture {
        frame,
        color: clip.color_at(at),
        filter: clip.filter,
        effect: clip.effect,
        layout: around.map(|around| clip_layout(clip, around, clip.pose_at(at, frame_rate))),
    }
}

impl OpenDecoder {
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

/// An animation starts over; anything else stays on its last picture.
fn overlay_ticks(video: &Video, media: &Media, overlay: &Overlay, frames_in: i64) -> i64 {
    if media.kind == MediaKind::Image {
        return 0;
    }

    let played = media
        .time_base
        .ticks_of_frames(frames_in, video.frame_rate, 100);
    let ticks = overlay
        .source_start
        .saturating_add(played + media.time_base.slack());
    if media.is_loop() {
        ticks % media.duration.max(1)
    } else {
        ticks.clamp(0, (media.duration - 1).max(0))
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
