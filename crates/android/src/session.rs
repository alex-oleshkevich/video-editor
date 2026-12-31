use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use editor_core::{
    Caption, CaptionId, CaptionStyle, Clip, ClipBackground, ClipId, Edge, Editor, FrameRate, Media,
    MediaId, MediaKind, Operation, OperationError, PlacedClip, Platform, PlatformTable, Project,
    ProjectHold, Rgb, SaveQueue, SpokenWord, Video, VideoFrame, VideoId, add_caption,
    captions_from_speech, find_key_words, media_path, parts,
};
use editor_render::{
    ClipFrame, ClipSurround, Compositor, Output, OverlayFrame, RenderedFrame, SceneFrames,
    ScreenColor, clip_ticks, frame_scene, needs_surround, overlay_ticks, screen_color, shown_clip,
    shown_overlays, sticker_frame,
};
use editor_sound::{AudioMixer, SoundFile};
use serde::{Deserialize, Serialize};

use crate::create::{Source, insert_sources};
use crate::speech::HeardPart;

const MICROS_PER_SECOND: i64 = 1_000_000;
const YOUTUBE: &str = "YouTube";
const WHITE: Rgb = 0xFF_FFFF;
/// In the order of the panel. The outline is offered only while the video has it.
const CAPTION_STYLES: [CaptionStyle; 9] = [
    CaptionStyle::Marker,
    CaptionStyle::Accent,
    CaptionStyle::CurrentWord,
    CaptionStyle::OneWord,
    CaptionStyle::Plate,
    CaptionStyle::Typewriter,
    CaptionStyle::Handwriting,
    CaptionStyle::Plain,
    CaptionStyle::Outline,
];

static SAVES: SaveQueue = SaveQueue::new();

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
    pub video_id: VideoId,
    pub clips: Vec<ShownClip>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub platforms: Vec<ShownPlatform>,
    pub captions: Vec<ShownCaption>,
    pub caption_style: CaptionStyle,
    pub caption_styles: Vec<ShownStyle>,
}

/// A style that the captions can have.
#[derive(Debug, Serialize)]
pub struct ShownStyle {
    pub style: CaptionStyle,
    pub key_color: Rgb,
    /// The color is behind the key words, not in their letters.
    pub is_key_marked: bool,
}

/// A phrase of the captions. Its place is in frames.
#[derive(Debug, Serialize)]
pub struct ShownCaption {
    pub caption_id: CaptionId,
    pub start: i64,
    pub duration: i64,
    pub text: String,
    pub words: Vec<ShownWord>,
}

#[derive(Debug, Serialize)]
pub struct ShownWord {
    pub text: String,
    pub is_key: bool,
}

/// A place to publish the video.
#[derive(Debug, Serialize)]
pub struct ShownPlatform {
    pub name: &'static str,
    /// The project was made for it.
    pub is_own: bool,
    /// The longest video it takes, when this one is longer.
    pub exceeded_seconds: Option<u32>,
    pub parts: Vec<ShownPart>,
}

/// The frames of one file.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ShownPart {
    pub start: i64,
    pub end: i64,
}

/// A clip on the timeline of the app.
#[derive(Debug, Serialize)]
pub struct ShownClip {
    pub clip_id: ClipId,
    pub path: PathBuf,
    pub is_image: bool,
    pub start: i64,
    pub duration: i64,
    /// The part of the source it shows.
    pub from_micros: i64,
    pub to_micros: i64,
    pub speed_percent: u32,
    pub has_sound: bool,
    pub volume_percent: u32,
    /// In frames.
    pub fade_in: i64,
    pub fade_out: i64,
    pub is_denoised: bool,
    pub is_muted: bool,
}

/// An open project that draws its frames from pictures it is given, and that can be edited.
pub struct Session {
    folder: PathBuf,
    editor: Editor,
    /// Nobody else writes the project while it is open.
    hold: Arc<ProjectHold>,
    compositor: Compositor,
    pictures: HashMap<Moment, Arc<VideoFrame>>,
    screens: HashMap<Moment, ScreenColor>,
}

impl Session {
    pub fn open(folder: &Path) -> Result<Self> {
        let opened = SAVES.open(folder)?;

        Ok(Self {
            folder: folder.to_owned(),
            editor: opened.editor,
            hold: opened.hold,
            compositor: Compositor::new_for_preview()?,
            pictures: HashMap::new(),
            screens: HashMap::new(),
        })
    }

    /// The sound of the video as it is now, from a frame on.
    pub fn sound<F: SoundFile>(&self, from_frame: i64) -> Result<AudioMixer<F>> {
        let project = self.editor.project();
        let video_id = first_video(project)?.video_id;
        let mut mixer = AudioMixer::new(&self.folder, project.clone(), video_id)?;
        mixer.seek(from_frame)?;

        Ok(mixer)
    }

    pub fn info(&self) -> Result<ProjectInfo> {
        let project = self.editor.project();
        let video = first_video(project)?;
        let clips = video.placed_clips().map(|placed| {
            let clip = placed.clip;
            let media = media(project, clip.media_id)?;
            let micros = |frames| {
                let ticks = clip.source_ticks_at(frames, video.frame_rate, media.time_base);
                media.time_base.ticks_to_micros(ticks)
            };

            Ok(ShownClip {
                clip_id: clip.clip_id,
                path: self.path(media)?,
                is_image: media.kind == MediaKind::Image,
                start: placed.start,
                duration: clip.duration,
                from_micros: micros(0),
                to_micros: micros(clip.duration),
                speed_percent: clip.speed_percent,
                has_sound: media.has_audio,
                volume_percent: clip.volume_percent,
                fade_in: clip.fade_in,
                fade_out: clip.fade_out,
                is_denoised: clip.is_denoised,
                is_muted: clip.is_muted,
            })
        });

        Ok(ProjectInfo {
            name: project.name.clone(),
            width: video.width,
            height: video.height,
            frame_count: video.duration(),
            frame_rate: video.frame_rate,
            video_id: video.video_id,
            clips: clips.collect::<Result<_>>()?,
            can_undo: self.editor.can_undo(video.video_id),
            can_redo: self.editor.can_redo(video.video_id),
            platforms: platforms(video),
            captions: video.captions.iter().map(shown_caption).collect(),
            caption_style: video.caption_style,
            caption_styles: caption_styles(video),
        })
    }

    /// The video as it is now, for an export. Later edits do not change it.
    pub fn snapshot(&self) -> Result<Self> {
        Ok(Self {
            folder: self.folder.clone(),
            editor: self.editor.clone(),
            hold: self.hold.clone(),
            compositor: Compositor::new()?,
            pictures: HashMap::new(),
            screens: HashMap::new(),
        })
    }

    /// All steps of a drag after the first come with `is_same_drag` and become one step of the
    /// history.
    pub fn apply(&mut self, operation: Operation, is_same_drag: bool) -> Result<()> {
        if is_same_drag {
            self.editor.replace_last(operation)?;
        } else {
            self.editor.apply(operation)?;
        }
        self.keep();
        Ok(())
    }

    /// Moves an edge by so many frames from where the drag found it. The edge stops where the
    /// source ends, also when the finger jumped over that point.
    pub fn trim(&mut self, clip_id: ClipId, edge: Edge, by: i64, is_same_drag: bool) -> Result<()> {
        let video_id = first_video(self.editor.project())?.video_id;
        let trimmed = |by| {
            let mut editor = self.editor.clone();
            let operation = Operation::TrimClip {
                video_id,
                clip_id,
                edge,
                by,
            };
            if is_same_drag {
                editor.replace_last(operation)?;
            } else {
                editor.apply(operation)?;
            }
            Ok(editor)
        };

        let mut nearest = trimmed(by);
        if matches!(nearest, Err(OperationError::OutOfRange(_))) {
            let (mut fits, mut too_far) = (0, by);
            while (too_far - fits).abs() > 1 {
                let middle = fits + (too_far - fits) / 2;
                if trimmed(middle).is_ok() {
                    fits = middle;
                } else {
                    too_far = middle;
                }
            }
            nearest = trimmed(fits);
        }
        self.editor = nearest?;
        self.keep();
        Ok(())
    }

    /// Adds files already copied into the project, from the clip `index` on.
    pub fn insert(&mut self, index: usize, sources: Vec<Source>) -> Result<()> {
        insert_sources(&mut self.editor, index, sources)?;
        self.keep();
        Ok(())
    }

    /// What to listen to for the captions: each source once, from the first moment that is heard
    /// in the video to the last one.
    pub fn heard_parts(&self) -> Result<Vec<HeardPart>> {
        let project = self.editor.project();
        let video = first_video(project)?;
        let mut parts: Vec<HeardPart> = Vec::new();
        for clip in video
            .clips
            .iter()
            .filter(|clip| video.is_clip_audible(clip))
        {
            let media = media(project, clip.media_id)?;
            if !media.has_audio {
                continue;
            }
            let micros = |frames| {
                let ticks = clip.source_ticks_at(frames, video.frame_rate, media.time_base);
                media.time_base.ticks_to_micros(ticks)
            };
            let (from_micros, to_micros) = (micros(0), micros(clip.duration));
            let known = parts.iter_mut().find(|part| part.media_id == clip.media_id);
            if let Some(part) = known {
                part.from_micros = part.from_micros.min(from_micros);
                part.to_micros = part.to_micros.max(to_micros);
            } else {
                parts.push(HeardPart {
                    media_id: clip.media_id,
                    path: self.path(media)?,
                    from_micros,
                    to_micros,
                });
            }
        }

        Ok(parts)
    }

    /// Puts captions made from the words of each source in place of the old ones. Returns `false`
    /// and changes nothing when there are no words.
    pub fn put_captions(&mut self, heard: &HashMap<MediaId, Vec<SpokenWord>>) -> Result<bool> {
        let project = self.editor.project();
        let video = first_video(project)?;
        let captions = captions_from_speech(project, video, heard);
        if captions.is_empty() {
            return Ok(false);
        }

        let operation = video.replace_captions(captions);
        self.apply(operation, false)?;
        Ok(true)
    }

    /// Adds a phrase written by hand. `None` when there is no room for it.
    pub fn add_caption(&mut self, frame: i64, text: &str) -> Result<Option<CaptionId>> {
        let project = self.editor.project();
        let video = first_video(project)?;
        let Some((caption_id, operation)) = add_caption(project, video, frame, text) else {
            return Ok(None);
        };

        self.apply(operation, false)?;
        Ok(Some(caption_id))
    }

    /// The words that stay keep their times.
    pub fn type_caption(
        &mut self,
        caption_id: CaptionId,
        text: &str,
        is_same_drag: bool,
    ) -> Result<()> {
        let caption = self.caption(caption_id)?.with_text(text);
        self.update_captions(vec![caption], is_same_drag)
    }

    /// Makes a word a key word, or a plain one again.
    pub fn mark_word(&mut self, caption_id: CaptionId, index: usize) -> Result<()> {
        let caption = self.caption(caption_id)?;
        let mut keys = caption.key_words();
        match keys.iter().position(|&key| key == index) {
            Some(at) => {
                keys.remove(at);
            }
            None => keys.push(index),
        }
        self.update_captions(vec![caption.with_key_words(&keys)], false)
    }

    /// Returns `false` when there are no new key words.
    pub fn find_key_words(&mut self) -> Result<bool> {
        let changed = find_key_words(&first_video(self.editor.project())?.captions);
        if changed.is_empty() {
            return Ok(false);
        }

        self.update_captions(changed, false)?;
        Ok(true)
    }

    fn update_captions(&mut self, captions: Vec<Caption>, is_same_drag: bool) -> Result<()> {
        let video_id = first_video(self.editor.project())?.video_id;
        let operations = captions
            .into_iter()
            .map(|caption| Operation::UpdateCaption { video_id, caption })
            .collect();
        self.apply(Operation::Batch { operations }, is_same_drag)
    }

    fn caption(&self, caption_id: CaptionId) -> Result<&Caption> {
        let mut captions = first_video(self.editor.project())?.captions.iter();
        captions
            .find(|caption| caption.caption_id == caption_id)
            .context("the caption is not in the video")
    }

    pub fn undo(&mut self) -> Result<()> {
        let video_id = first_video(self.editor.project())?.video_id;
        self.editor.undo(video_id);
        self.keep();
        Ok(())
    }

    pub fn redo(&mut self) -> Result<()> {
        let video_id = first_video(self.editor.project())?.video_id;
        self.editor.redo(video_id);
        self.keep();
        Ok(())
    }

    /// The change waits for `save`, which is slow and needs no open session.
    fn keep(&self) {
        SAVES.put_editor(self.folder.clone(), self.editor.clone());
    }

    fn path(&self, media: &Media) -> Result<PathBuf> {
        media_path(&self.folder, &media.file).context("the media path leaves the project")
    }

    /// The pictures that a frame needs and that were not given yet. Those it does not need are
    /// forgotten.
    pub fn wanted(&mut self, frame: i64) -> Result<Vec<Wanted>> {
        let needed = needed(self.editor.project(), frame)?;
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
                let media = media(self.editor.project(), moment.media_id)?;
                Ok(Wanted {
                    moment,
                    path: self.path(media)?,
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
        // The project is shared, so this copies no data.
        let project = self.editor.project().clone();
        for moment in needed(&project, frame)?.screens {
            if let Some(picture) = self.pictures.get(&moment) {
                self.screens
                    .entry(moment)
                    .or_insert_with(|| screen_color(picture));
            }
        }

        let video = first_video(&project)?;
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
                    let media = project.media(overlay.media_id)?;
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
        let media = media(self.editor.project(), clip.media_id)?;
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

/// Writes the edits of all projects that still wait for it.
pub fn save() -> Result<()> {
    match SAVES.write().into_iter().next() {
        Some((_, error)) => Err(error.into()),
        None => Ok(()),
    }
}

fn caption_styles(video: &Video) -> Vec<ShownStyle> {
    CAPTION_STYLES
        .into_iter()
        .filter(|&style| style != CaptionStyle::Outline || style == video.caption_style)
        .map(|style| {
            let key = if style == video.caption_style {
                video.shown_key_look()
            } else {
                style.key_look()
            };
            let background = key.background.map(|background| background.color);

            ShownStyle {
                style,
                key_color: background.or(key.color).unwrap_or(WHITE),
                is_key_marked: background.is_some(),
            }
        })
        .collect()
}

fn shown_caption(caption: &Caption) -> ShownCaption {
    let keys = caption.key_words();
    let words = caption.text.split_whitespace().enumerate();

    ShownCaption {
        caption_id: caption.caption_id,
        start: caption.start,
        duration: caption.duration,
        text: caption.text.clone(),
        words: words
            .map(|(index, text)| ShownWord {
                text: text.to_owned(),
                is_key: keys.contains(&index),
            })
            .collect(),
    }
}

/// A wide video is for YouTube only, as on the desktop.
fn platforms(video: &Video) -> Vec<ShownPlatform> {
    let whole = vec![ShownPart {
        start: 0,
        end: video.duration(),
    }];
    let youtube = ShownPlatform {
        name: YOUTUBE,
        is_own: video.is_wide(),
        exceeded_seconds: None,
        parts: whole.clone(),
    };
    if video.is_wide() {
        return vec![youtube];
    }

    let table = PlatformTable::default();
    let mut platforms: Vec<_> = Platform::ALL
        .into_iter()
        .map(|platform| ShownPlatform {
            name: platform.name(),
            is_own: video.active_platform() == Some(platform),
            exceeded_seconds: table.exceeded_export_limit(platform, video),
            parts: match platform {
                Platform::Stories => story_parts(video, table.rules(platform).max_seconds),
                _ => whole.clone(),
            },
        })
        .collect();
    platforms.push(youtube);

    platforms
}

/// Stories take a long video in parts.
fn story_parts(video: &Video, max_seconds: u32) -> Vec<ShownPart> {
    let longest = i64::from(max_seconds) * MICROS_PER_SECOND;
    let boundaries: Vec<i64> = video.placed_clips().map(|placed| placed.start).collect();
    let parts = parts(
        video.duration(),
        video.frame_rate.micros_to_frames(longest),
        &[],
        &[],
        &[],
        &boundaries,
    );

    parts
        .into_iter()
        .map(|part| ShownPart {
            start: part.start,
            end: part.end,
        })
        .collect()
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

pub(crate) fn first_video(project: &Project) -> Result<&Video> {
    project.videos.first().context("the project has no video")
}
