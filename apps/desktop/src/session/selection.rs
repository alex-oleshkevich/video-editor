use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use editor_core::{
    Caption, CaptionId, CaptionStyle, Clip, ClipId, ColorAdjustment, DEFAULT_MUSIC_VOLUME, Dropped,
    Edge, Item, Landing, Media, MediaId, MediaKind, MusicClip, MusicId, Operation, Pointed, Split,
    TextLook, Title, TitleId, TitleStyle, TrackKind, Video, VideoId, split_screen,
};
use editor_engine::has_green_screen;
use gpui::{AppContext, Context, Window};

use super::{CaptionSelection, Session, copy_into_project, media_frames, refused_text};
use crate::language::tr;

/// The middle of the frame, where a new title goes unless it is put elsewhere.
pub const TITLE_CENTER: (i32, i32) = (500, 500);

/// The phrase takes this style and drops its own look, so that it looks as the style does.
pub fn phrase_in_style(video: &Video, caption: Caption, style: CaptionStyle) -> Operation {
    Operation::UpdateCaption {
        video_id: video.video_id,
        caption: Caption {
            style: (style != video.caption_style).then_some(style),
            look: None,
            ..caption
        },
    }
}

/// A sound on the timeline as a hand puts it there.
pub fn new_music(
    media_id: MediaId,
    source_start: i64,
    (start, duration, track): (i64, i64, u32),
) -> MusicClip {
    MusicClip {
        music_id: MusicId::new(),
        media_id,
        start,
        duration,
        source_start,
        volume_percent: DEFAULT_MUSIC_VOLUME,
        fade_in: 0,
        fade_out: 0,
        track,
        is_ducked: true,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    }
}

/// A title of this style where `landing` says, with its middle at `center`.
pub fn new_title(style: TitleStyle, landing: Landing, (center_x, center_y): (i32, i32)) -> Title {
    let text = if style == TitleStyle::Step {
        tr("Subtitle\nText", "Подзаголовок\nТекст")
    } else {
        tr("Text", "Текст")
    };

    Title {
        title_id: TitleId::new(),
        start: landing.start,
        duration: landing.duration,
        text: text.into(),
        style,
        center_x,
        center_y,
        scale_percent: 100,
        look: TextLook::default(),
        track: landing.track,
        animation: Default::default(),
    }
}

impl Session {
    /// Adds a title where it is pointed on the timeline and selects it.
    pub fn add_title(
        &mut self,
        style: TitleStyle,
        pointed: Pointed,
        center: (i32, i32),
        is_on_timeline: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Landing> {
        let video = self.video();
        let title = Dropped::Title { is_on_timeline };
        let landing = self.project().landing(video, title, pointed).ok()?;
        let title = new_title(style, landing, center);
        let title_id = title.title_id;
        let video_id = video.video_id;
        self.apply(Operation::AddTitle { video_id, title }, window, cx);
        self.select_title(title_id, cx);

        Some(landing)
    }

    /// Gives one phrase this style. With no phrase the whole track takes it.
    pub fn set_caption_style(
        &mut self,
        style: CaptionStyle,
        phrase: Option<CaptionId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let video_id = video.video_id;
        let (operation, selection) = match phrase {
            Some(phrase) => {
                let mut captions = video.captions.iter();
                // Gone since the style was picked up, so nothing else may take it.
                let Some(caption) = captions.find(|caption| caption.caption_id == phrase) else {
                    return;
                };
                let operation = phrase_in_style(video, caption.clone(), style);
                (operation, CaptionSelection::Phrase(phrase))
            }
            None => (
                Operation::SetCaptionStyle {
                    video_id,
                    style,
                    look: TextLook::default(),
                },
                CaptionSelection::Track,
            ),
        };
        self.apply(operation, window, cx);
        self.select_captions(selection, cx);
    }

    /// A title at the playhead that the person types right away.
    pub fn add_title_to_type(
        &mut self,
        style: TitleStyle,
        center: (i32, i32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let playhead = self.playback.read(cx).frame();
        let pointed = Pointed {
            frame: playhead,
            track: None,
            is_over_the_video: true,
        };
        let Some(landing) = self.add_title(style, pointed, center, false, window, cx) else {
            return;
        };
        // The person types on the picture, so the playhead has to rest on the title.
        let end = self.video().duration();
        self.playback.update(cx, |playback, cx| {
            playback.seek(playhead.clamp(landing.start, end - 1), window, cx);
        });
        self.is_typing_requested = true;
    }

    /// Everything selected: the one the properties show, then the others.
    pub fn picked(&self) -> Vec<Item> {
        let primary = self
            .selected_clip
            .map(Item::Clip)
            .or(self.selected_overlay.map(Item::Overlay))
            .or(self.selected_title.map(Item::Title))
            .or(self.selected_music.map(Item::Music))
            .or(self.selected_effect.map(Item::Effect))
            .or(match self.selected_captions {
                Some(CaptionSelection::Phrase(caption_id)) => Some(Item::Caption(caption_id)),
                _ => None,
            });

        primary
            .into_iter()
            .chain(self.also.iter().copied())
            .collect()
    }

    pub fn select_item(&mut self, item: Item, cx: &mut Context<Self>) {
        match item {
            Item::Clip(clip_id) => self.select(Some(clip_id), cx),
            Item::Overlay(overlay_id) => self.select_overlay(overlay_id, cx),
            Item::Title(title_id) => self.select_title(title_id, cx),
            Item::Caption(caption_id) => {
                self.select_captions(CaptionSelection::Phrase(caption_id), cx)
            }
            Item::Music(music_id) => self.select_music(music_id, cx),
            Item::Effect(effect_id) => self.select_effect(effect_id, cx),
        }
    }

    pub fn pick(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        if items == self.picked() {
            return;
        }
        match items.split_first() {
            Some((first, rest)) => {
                self.select_item(*first, cx);
                self.also = rest.to_vec();
            }
            None => self.select(None, cx),
        }
        cx.notify();
    }

    /// A Shift or Ctrl click adds to the selection, or takes out of it.
    pub fn toggle_pick(&mut self, item: Item, cx: &mut Context<Self>) {
        let mut items = self.picked();
        match items.iter().position(|picked| *picked == item) {
            Some(at) => {
                items.remove(at);
            }
            None => items.push(item),
        }
        self.pick(items, cx);
    }

    pub fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.picked();
        if !items.is_empty() {
            let operation = self.video().remove(&items);
            self.apply(operation, window, cx);
        }
    }

    /// Turns the sound of the selected clips off, or back on when all of them are silent.
    pub fn has_copied(&self) -> bool {
        !self.copied.is_empty()
    }

    pub fn pick_all(&mut self, cx: &mut Context<Self>) {
        let items = self.video().items();
        self.pick(items, cx);
    }

    fn split_operation(&self, split: Split) -> Option<Operation> {
        let clip_ids: Vec<ClipId> = self
            .picked()
            .iter()
            .filter_map(|item| match item {
                Item::Clip(clip_id) => Some(*clip_id),
                _ => None,
            })
            .collect();
        let pair = clip_ids.try_into().ok()?;

        split_screen(self.project(), self.video_id, pair, split).ok()
    }

    pub fn can_split_screen(&self) -> bool {
        self.split_operation(Split::Stacked).is_some()
    }

    pub fn split_screen(&mut self, split: Split, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operation) = self.split_operation(split) else {
            return;
        };
        // The later of the two becomes an overlay, which has no color or effects of its own.
        let picked = self.picked();
        let is_look_dropped = self
            .video()
            .clips
            .iter()
            .rev()
            .find(|clip| picked.contains(&Item::Clip(clip.clip_id)))
            .is_some_and(|clip| {
                clip.color != ColorAdjustment::default()
                    || clip.filter.is_some()
                    || clip.effect.is_some()
            });

        self.apply(operation, window, cx);
        if is_look_dropped {
            self.message = Some(
                tr(
                    "The second clip’s color and effects do not carry over",
                    "Цвет и эффекты второго клипа не переносятся",
                )
                .to_owned(),
            );
        }
    }

    pub fn mute_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let video = self.video();
        let clips: Vec<&Clip> = self
            .picked()
            .into_iter()
            .filter_map(|item| match item {
                Item::Clip(clip_id) => video.placed_clip(clip_id).map(|placed| placed.clip),
                _ => None,
            })
            .collect();
        if clips.is_empty() {
            return;
        }

        let is_muted = clips.iter().any(|clip| !clip.is_muted);
        let operations = clips
            .iter()
            .map(|clip| Operation::SetClipMuted {
                video_id: video.video_id,
                clip_id: clip.clip_id,
                is_muted,
            })
            .collect();
        self.apply(Operation::Batch { operations }, window, cx);
    }

    pub fn copy_selected(&mut self) {
        let copied = self.video().copy(&self.picked());
        if !copied.is_empty() {
            self.copied = copied;
        }
    }

    pub fn cut_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_selected();
        self.delete_selected(window, cx);
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.copied.is_empty() {
            return;
        }
        let at = self.playback.read(cx).frame();
        self.paste_at(at, window, cx);
    }

    pub fn duplicate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((operation, added)) = self.video().duplicate(&self.picked()) {
            self.apply_paste(operation, added, window, cx);
        }
    }

    fn paste_at(&mut self, at: i64, window: &mut Window, cx: &mut Context<Self>) {
        let (operation, added) = self.video().paste(&self.copied, at);
        self.apply_paste(operation, added, window, cx);
    }

    fn apply_paste(
        &mut self,
        operation: Operation,
        added: Vec<Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply(operation, window, cx);
        let video = self.video();
        let added: Vec<Item> = added
            .into_iter()
            .filter(|item| video.span(*item).is_some())
            .collect();
        if !added.is_empty() {
            self.pick(added, cx);
        }
    }

    /// Cuts what is before or after the playhead off the clip under it.
    pub fn trim_to_playhead(&mut self, edge: Edge, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.playback.read(cx).frame();
        if let Some(layer) = self.selected_effect() {
            if layer.start < frame && frame < layer.end() {
                let layer = match edge {
                    Edge::Start => layer.with_span(frame, layer.end() - frame, frame - layer.start),
                    Edge::End => layer.with_span(layer.start, frame - layer.start, 0),
                };
                self.apply(
                    Operation::SetEffectLayer {
                        video_id: self.video_id(),
                        layer,
                    },
                    window,
                    cx,
                );
            }
            return;
        }
        let video = self.video();
        let start = video.clip_at(frame).map(|placed| placed.start);
        if let Some(operation) = video.trim_to(frame, edge) {
            self.apply(operation, window, cx);
            // What is left of the clip starts at the old cut, and the playhead goes with it.
            if let (Edge::Start, Some(start)) = (edge, start) {
                self.playback
                    .update(cx, |playback, cx| playback.seek(start, window, cx));
            }
        }
    }

    pub fn toggle_marker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.playback.read(cx).frame();
        let video = self.video();
        let mut markers = video.markers.clone();
        match markers.iter().position(|marked| *marked == frame) {
            Some(at) => {
                markers.remove(at);
            }
            None => markers.push(frame),
        }
        let operation = Operation::SetMarkers {
            video_id: video.video_id,
            markers,
        };
        self.apply(operation, window, cx);
    }

    /// Puts a source of the project where it was dropped.
    pub fn drop_media(
        &mut self,
        media: Media,
        range: Option<Range<i64>>,
        place: Pointed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let video_id = video.video_id;
        let (source_start, dropped) = Self::dropped(&media, video.frame_rate, range.as_ref());
        let landing = match self.project().landing(video, dropped, place) {
            Ok(landing) => landing,
            Err(refused) => {
                self.message = Some(self.refused_drop(refused));
                cx.notify();
                return;
            }
        };

        match landing.kind {
            TrackKind::Music => {
                let span = (landing.start, landing.duration, landing.track);
                let music = new_music(media.media_id, source_start, span);
                self.apply(Operation::AddMusic { video_id, music }, window, cx);
            }
            TrackKind::Overlays => self.add_overlay_at(media, place.frame, true, window, cx),
            _ => {
                let index = video.cut_near(place.frame);
                self.add_source_range(&media, index, range.as_ref(), window, cx);
            }
        }
    }

    /// Imports files and puts them where they were dropped. A library file keeps its name.
    pub fn drop_files(
        &mut self,
        files_dropped: Vec<(PathBuf, Option<(String, bool)>)>,
        place: Pointed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.folder.clone();
        self.message = None;
        let stop = self.start_import(cx);
        // The person may open another video while the files are copied.
        let video_id = self.video_id;

        cx.spawn_in(window, async move |session, cx| {
            let mut refused = Vec::new();
            let mut place = place;
            // The first sound starts where the files were dropped, not after the pictures.
            let mut sound_place = place;
            let mut step = None;
            // Music is cut to the length of the video, so sounds wait for the pictures.
            let mut sounds = Vec::new();
            let mut is_left_in_media = false;
            for (path, name) in files_dropped {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let folder = folder.clone();
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let (name, is_generated) = match name {
                    Some((name, is_generated)) => (Some(name), is_generated),
                    None => (None, false),
                };
                let imported =
                    copy_into_project(&session, folder, path, name, stop.clone(), cx).await;

                match imported {
                    Ok(mut media) => {
                        media.is_generated |= is_generated;
                        if media.kind == MediaKind::Audio {
                            sounds.push(media);
                            continue;
                        }
                        // Read before the step, so that the files of one drop stay one step.
                        let file = session
                            .read_with(cx, |session, _| session.overlay_file(&media, place))
                            .ok()
                            .flatten();
                        let has_screen = match file {
                            Some(file) => Some(
                                cx.background_spawn(async move { has_green_screen(&file) })
                                    .await,
                            ),
                            None => None,
                        };
                        let has_screen = match has_screen.transpose() {
                            Ok(has_screen) => has_screen,
                            Err(error) => {
                                tracing::info!(error = format!("{error:#}"), "overlay refused");
                                refused.push(file_name);
                                continue;
                            }
                        };
                        let _ = session.update_in(cx, |session, window, cx| {
                            let added = session.drop_file(
                                media, has_screen, video_id, place, &mut step, window, cx,
                            );
                            match added {
                                // The next file follows this one.
                                Some(length) => place.frame += length,
                                None => is_left_in_media = true,
                            }
                        });
                    }
                    Err(error) => {
                        tracing::info!(error = format!("{error:#}"), "import refused");
                        refused.push(file_name);
                    }
                }
            }

            let _ = session.update_in(cx, |session, window, cx| {
                for media in sounds {
                    let added = session.drop_file(
                        media,
                        None,
                        video_id,
                        sound_place,
                        &mut step,
                        window,
                        cx,
                    );
                    match added {
                        Some(length) => sound_place.frame += length,
                        None => is_left_in_media = true,
                    }
                }
            });
            let _ = session.update(cx, |session, cx| {
                session.end_import(cx);
                if !refused.is_empty() {
                    session.message = Some(refused_text(&refused));
                    cx.notify();
                } else if is_left_in_media {
                    session.message = Some(
                        tr(
                            "Another video was opened, so the files are in Media",
                            "Открыто другое видео, поэтому файлы лежат в «Медиа»",
                        )
                        .into(),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The file joins the media and goes where it was dropped. Returns its length in frames, or
    /// `None` when another video is open now and the file stays in the media only.
    fn drop_file(
        &mut self,
        media: Media,
        has_screen: Option<bool>,
        video_id: VideoId,
        place: Pointed,
        step: &mut Option<SystemTime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<i64> {
        self.add_source(&media, window, cx);
        if self.video_id != video_id {
            return None;
        }
        let length = media_frames(&media, self.video().frame_rate);
        self.join_step(step, video_id, cx, |session, cx| match has_screen {
            Some(has_screen) => {
                let measured = (has_screen, None);
                session.insert_overlay(&media, place.frame, measured, true, window, cx);
            }
            None => session.drop_media(media, None, place, window, cx),
        });

        Some(length)
    }
}
