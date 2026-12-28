use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use editor_core::{
    Clip, ClipBackground, FrameRate, Media, MediaId, MediaKind, PlacedClip, Project, Video,
    VideoFrame, load_project, media_path,
};
use editor_render::{
    ClipFrame, ClipSurround, Compositor, Output, OverlayFrame, RenderedFrame, SceneFrames,
    ScreenColor, clip_ticks, frame_scene, needs_surround, overlay_ticks, screen_color, shown_clip,
    shown_overlays, sticker_frame,
};
use serde::{Deserialize, Serialize};

/// One picture of a source file: the last one that is not after `ticks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Moment {
    pub media_id: MediaId,
    pub ticks: i64,
    /// An overlay shows what is behind its clear parts, a clip does not.
    pub keeps_alpha: bool,
}

/// A picture for the app to decode with the phone's own decoder.
#[derive(Debug, Serialize)]
pub struct Wanted {
    pub moment: Moment,
    pub path: PathBuf,
    pub is_image: bool,
    /// The time of the picture from the first one of the file.
    pub micros: i64,
}

/// What the app needs to know to show the first video of a project.
#[derive(Debug, Serialize)]
pub struct ProjectInfo {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub frame_count: i64,
    pub frame_rate: FrameRate,
}

/// An open project that draws its frames from pictures it is given.
pub struct Session {
    folder: PathBuf,
    project: Project,
    compositor: Compositor,
    pictures: HashMap<Moment, Arc<VideoFrame>>,
    screens: HashMap<Moment, ScreenColor>,
}

impl Session {
    pub fn open(folder: &Path) -> Result<Self> {
        Ok(Self {
            folder: folder.to_owned(),
            project: load_project(folder)?,
            compositor: Compositor::new_for_preview()?,
            pictures: HashMap::new(),
            screens: HashMap::new(),
        })
    }

    pub fn info(&self) -> Result<ProjectInfo> {
        let video = first_video(&self.project)?;

        Ok(ProjectInfo {
            name: self.project.name.clone(),
            width: video.width,
            height: video.height,
            frame_count: video.duration(),
            frame_rate: video.frame_rate,
        })
    }

    /// The pictures that a frame needs and that were not given yet. Those it does not need are
    /// forgotten.
    pub fn wanted(&mut self, frame: i64) -> Result<Vec<Wanted>> {
        let needed = needed(&self.project, frame)?;
        self.pictures.retain(|moment, _| {
            needed.pictures.contains(moment) || needed.screens.contains(moment)
        });

        let mut missing: Vec<Moment> = Vec::new();
        let screens = needed
            .screens
            .into_iter()
            .filter(|moment| !self.screens.contains_key(moment));
        for moment in needed.pictures.into_iter().chain(screens) {
            if !self.pictures.contains_key(&moment) && !missing.contains(&moment) {
                missing.push(moment);
            }
        }

        missing
            .into_iter()
            .map(|moment| {
                let media = media(&self.project, moment.media_id)?;
                Ok(Wanted {
                    moment,
                    path: media_path(&self.folder, &media.file)
                        .context("the media path leaves the project")?,
                    is_image: media.kind == MediaKind::Image,
                    micros: media.time_base.ticks_to_micros(moment.ticks),
                })
            })
            .collect()
    }

    pub fn put(&mut self, moment: Moment, picture: VideoFrame) {
        self.pictures.insert(moment, Arc::new(picture));
    }

    /// Draws a frame from the pictures `wanted` asked for. An overlay without its picture is left
    /// out, as in the desktop preview.
    pub fn draw(
        &mut self,
        frame: i64,
        width: u32,
        height: u32,
        output: Output,
    ) -> Result<RenderedFrame> {
        for moment in needed(&self.project, frame)?.screens {
            if let Some(picture) = self.pictures.get(&moment) {
                self.screens
                    .entry(moment)
                    .or_insert_with(|| screen_color(picture));
            }
        }

        let video = first_video(&self.project)?;
        let (shown, transition) = shown_clip(video, frame);
        let frames = SceneFrames {
            clip: shown
                .map(|placed| self.clip_frame(video, placed, frame))
                .transpose()?,
            incoming: transition
                .map(|placed| anyhow::Ok((self.clip_frame(video, placed.to, frame)?, placed)))
                .transpose()?,
            overlays: shown_overlays(video, frame)
                .into_iter()
                .filter_map(|overlay| {
                    if let Some(sticker) = overlay.sticker {
                        let frames_in = frame - overlay.start;
                        let drawing =
                            sticker_frame(overlay, sticker, frames_in, (width, height)).ok()?;
                        return Some(OverlayFrame {
                            overlay,
                            frame: Arc::new(drawing),
                            screen: ScreenColor::default(),
                            mask: None,
                        });
                    }
                    let media = self.project.media(overlay.media_id)?;
                    let ticks = overlay_ticks(video, media, overlay, frame - overlay.start);
                    let picture = self.pictures.get(&of_overlay(media, ticks))?;
                    let screen = self.screens.get(&of_overlay(media, 0));
                    Some(OverlayFrame {
                        overlay,
                        frame: picture.clone(),
                        screen: screen.copied().unwrap_or_default(),
                        mask: None,
                    })
                })
                .collect(),
        };
        let scene = frame_scene(video, frame, width, &frames, false);

        self.compositor.render(&scene, width, height, output)
    }

    fn clip_frame<'a>(
        &self,
        video: &Video,
        placed: PlacedClip<'a>,
        frame: i64,
    ) -> Result<ClipFrame<'a>> {
        let clip = placed.clip;
        let media = media(&self.project, clip.media_id)?;
        let ticks = clip_ticks(video, media, clip, frame - placed.start);

        Ok(ClipFrame {
            placed,
            frame: self.picture(of_clip(media, ticks))?,
            surround: needs_surround(clip)
                .then(|| self.surround(clip, media))
                .transpose()?,
        })
    }

    fn surround(&self, clip: &Clip, media: &Media) -> Result<ClipSurround> {
        let screen = self.screens.get(&of_clip(media, clip.source_start));

        Ok(ClipSurround {
            screen: screen.copied().unwrap_or_default(),
            // Cut-out masks are made on the desktop.
            mask: None,
            image: match clip.background {
                Some(ClipBackground::Image { media_id }) => {
                    Some(self.picture(of_background(media_id))?)
                }
                _ => None,
            },
        })
    }

    fn picture(&self, moment: Moment) -> Result<Arc<VideoFrame>> {
        self.pictures
            .get(&moment)
            .cloned()
            .context("a picture of the frame was not given")
    }
}

struct Needed {
    pictures: Vec<Moment>,
    /// Where the color of a green screen is taken from.
    screens: Vec<Moment>,
}

fn needed(project: &Project, frame: i64) -> Result<Needed> {
    let video = first_video(project)?;
    let (shown, transition) = shown_clip(video, frame);
    let mut needed = Needed {
        pictures: Vec::new(),
        screens: Vec::new(),
    };

    for placed in shown.into_iter().chain(transition.map(|placed| placed.to)) {
        let clip = placed.clip;
        let media = media(project, clip.media_id)?;
        let ticks = clip_ticks(video, media, clip, frame - placed.start);
        needed.pictures.push(of_clip(media, ticks));
        if clip.green_screen.is_some() {
            needed.screens.push(of_clip(media, clip.source_start));
        }
        if let Some(ClipBackground::Image { media_id }) = clip.background
            && needs_surround(clip)
        {
            needed.pictures.push(of_background(media_id));
        }
    }
    for overlay in shown_overlays(video, frame) {
        // A sticker is drawn here, not decoded.
        if overlay.sticker.is_some() {
            continue;
        }
        let media = media(project, overlay.media_id)?;
        let ticks = overlay_ticks(video, media, overlay, frame - overlay.start);
        needed.pictures.push(of_overlay(media, ticks));
        if overlay.green_screen.is_some() {
            needed.screens.push(of_overlay(media, 0));
        }
    }

    Ok(needed)
}

fn of_clip(media: &Media, ticks: i64) -> Moment {
    Moment {
        media_id: media.media_id,
        // A photo is the same at every moment.
        ticks: if media.kind == MediaKind::Image {
            0
        } else {
            ticks
        },
        keeps_alpha: false,
    }
}

fn of_overlay(media: &Media, ticks: i64) -> Moment {
    Moment {
        media_id: media.media_id,
        ticks,
        keeps_alpha: true,
    }
}

fn of_background(media_id: MediaId) -> Moment {
    Moment {
        media_id,
        ticks: 0,
        keeps_alpha: false,
    }
}

fn media(project: &Project, media_id: MediaId) -> Result<&Media> {
    project
        .media(media_id)
        .context("a media of the frame is not in the project")
}

fn first_video(project: &Project) -> Result<&Video> {
    project.videos.first().context("the project has no video")
}
