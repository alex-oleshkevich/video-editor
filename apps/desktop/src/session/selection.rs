use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use editor_core::{
    Caption, CaptionId, CaptionStyle, Clip, ClipId, ColorAdjustment, DEFAULT_MUSIC_VOLUME, Dropped,
    Edge, Item, Landing, Media, MediaId, MediaKind, MusicClip, MusicId, Operation, Pointed,
    Refused, Split, TextLook, Title, TitleId, TitleStyle, TrackKind, Video, VideoId, split_screen,
};
use gpui::{AppContext, Context, Window};

use super::{CaptionSelection, Session, copy_into_project, read_screen, refused_text};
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
    /// Adds a title where `landing` says and selects it. `false` when the edit was refused.
    pub fn add_title(
        &mut self,
        style: TitleStyle,
        landing: Landing,
        center: (i32, i32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let title = new_title(style, landing, center);
        let title_id = title.title_id;
        let video_id = self.video_id;
        self.apply(Operation::AddTitle { video_id, title }, window, cx);
        let is_added = self
            .video()
            .titles
            .iter()
            .any(|title| title.title_id == title_id);
        if is_added {
            self.select_title(title_id, cx);
        }

        is_added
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

    /// A title that the person types right away: where it was shown over the video, or at the
    /// playhead.
    pub fn add_title_to_type(
        &mut self,
        style: TitleStyle,
        shown: Option<Landing>,
        center: (i32, i32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let playhead = self.playback.read(cx).frame();
        let pointed = Pointed {
            frame: playhead,
            track: None,
            is_over_the_video: true,
            is_following: false,
        };
        let title = Dropped::Title {
            is_on_timeline: false,
        };
        let at_playhead = || self.project().landing(self.video(), title, pointed).ok();
        let Some(landing) = shown.or_else(at_playhead) else {
            return;
        };
        if !self.add_title(style, landing, center, window, cx) {
            return;
        }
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

    pub fn picked_clips(&self) -> Vec<ClipId> {
        self.picked()
            .into_iter()
            .filter_map(|item| match item {
                Item::Clip(clip_id) => Some(clip_id),
                _ => None,
            })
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
        let pair = self.picked_clips().try_into().ok()?;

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
                    "The second clip’s color and effects did not carry over. Undo brings them back",
                    "Цвет и эффекты второго клипа не перенеслись. «Отменить» вернёт их",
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

    /// Puts a source of the project where its block was.
    pub fn drop_media(
        &mut self,
        media: Media,
        range: Option<Range<i64>>,
        landing: Landing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let video_id = video.video_id;
        let (source_start, _) = Self::dropped(&media, video.frame_rate, range.as_ref());

        match landing.kind {
            TrackKind::Music => {
                let span = (landing.start, landing.duration, landing.track);
                let music = new_music(media.media_id, source_start, span);
                self.apply(Operation::AddMusic { video_id, music }, window, cx);
            }
            TrackKind::Overlays => self.add_overlay_at(media, landing, true, window, cx),
            _ => {
                let before = video.placed_clips();
                let index = before
                    .take_while(|placed| placed.start < landing.start)
                    .count();
                self.add_source_range(&media, index, range.as_ref(), window, cx);
            }
        }
    }

    /// Imports files, then adds them all as one step. A library file keeps its name and goes where
    /// its block was (`shown`).
    pub fn drop_files(
        &mut self,
        files_dropped: Vec<(PathBuf, Option<(String, bool)>)>,
        place: Pointed,
        shown: Option<Landing>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.folder.clone();
        self.message = None;
        let stop = self.start_import(cx);
        // The person may open another video while the files are copied.
        let video_id = self.video_id;
        // An undo during the copy moves the frames, so the drop on the video track keeps its clip.
        let video = self.video();
        let before = video.clips.get(video.cut_near(place.frame));
        let before = before.map(|clip| clip.clip_id);

        cx.spawn_in(window, async move |session, cx| {
            let mut refused = Vec::new();
            let mut files = Vec::new();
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
                let original = path.clone();
                let imported =
                    copy_into_project(&session, folder.clone(), path, name, stop.clone(), cx).await;

                match imported {
                    Ok(mut media) => {
                        media.is_generated |= is_generated;
                        // In the sources before the next file is looked up, so two equal files
                        // are copied once.
                        let _ = session.update_in(cx, |session, window, cx| {
                            session.add_source(&media, window, cx)
                        });
                        // Only what goes over the video is keyed.
                        let is_keyed = place.is_over_the_video && media.kind != MediaKind::Audio;
                        let known = session.read_with(cx, |session, _| {
                            session
                                .green_screen(&original)
                                .or_else(|| session.green_screen(&media.file))
                        });
                        let has_screen = match known.ok().flatten() {
                            _ if !is_keyed => None,
                            Some(known) => Some(known),
                            None => {
                                let file = media.file.clone();
                                let read = cx
                                    .background_spawn(async move { read_screen(&folder, &file) })
                                    .await;
                                read.inspect_err(|error| {
                                    let error = format!("{error:#}");
                                    tracing::info!(error, "overlay refused");
                                })
                                .ok()
                            }
                        };
                        files.push((media, has_screen));
                    }
                    Err(error) => {
                        tracing::info!(error = format!("{error:#}"), "import refused");
                        refused.push(file_name);
                    }
                }
            }

            let _ = session.update_in(cx, |session, window, cx| {
                session.place_files(files, (video_id, before), place, shown, window, cx);
                session.end_import(cx);
                if !refused.is_empty() {
                    session.message = Some(refused_text(&refused));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The files join the media and go where they were dropped, all in one step of the history.
    fn place_files(
        &mut self,
        mut files: Vec<(Media, Option<bool>)>,
        (video_id, before): (VideoId, Option<ClipId>),
        place: Pointed,
        shown: Option<Landing>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.video_id != video_id {
            let message = tr(
                "Another video was opened, so the files are in Media. Add them from there",
                "Открыто другое видео, поэтому файлы лежат в «Медиа». Добавьте их оттуда",
            );
            self.message = Some(message.into());
            cx.notify();
            return;
        }

        // Music is cut to the length of the video, so sounds go after the pictures.
        files.sort_by_key(|(media, _)| media.kind == MediaKind::Audio);
        // Joined one by one: at its limit the history does not grow, so steps cannot be counted.
        let mut step = None;
        // Where the last picture and the last sound of the drop end. The first sound starts where
        // the files were dropped, not after the pictures.
        let (mut picture_end, mut sound_end) = (None, None);
        let mut left_out = Vec::new();
        for (media, has_screen) in files {
            let rate = self.video().frame_rate;
            let end = if media.kind == MediaKind::Audio {
                &mut sound_end
            } else {
                &mut picture_end
            };
            let at = Pointed {
                frame: end.unwrap_or(place.frame),
                is_following: end.is_some(),
                ..place
            };
            let (_, dropped) = Self::dropped(&media, rate, None);
            let dropped = dropped.with_green_screen(has_screen);
            let found = || self.project().landing(self.video(), dropped, at);
            let mut landing = match shown.map_or_else(found, Ok) {
                Ok(landing) => landing,
                Err(Refused::NoRoom) => {
                    left_out.push(media.name);
                    continue;
                }
                Err(refused) => {
                    self.message = Some(self.refused_drop(refused));
                    continue;
                }
            };
            if landing.kind == TrackKind::Main {
                let video = self.video();
                let start = match before {
                    Some(clip_id) => video.placed_clip(clip_id).map(|placed| placed.start),
                    None => Some(video.duration()),
                };
                landing.start = start.unwrap_or(landing.start);
            }
            let is_placed = if landing.kind != TrackKind::Overlays {
                self.join_step(&mut step, video_id, cx, |session, cx| {
                    session.drop_media(media, None, landing, window, cx)
                })
            } else if let Some(has_screen) = has_screen {
                self.join_step(&mut step, video_id, cx, |session, cx| {
                    session.insert_overlay(&media, landing, (has_screen, None), window, cx)
                })
            } else {
                left_out.push(media.name);
                false
            };
            // The next file of its sort follows this one.
            if is_placed {
                *end = Some(landing.start + landing.duration);
            }
        }

        if !left_out.is_empty() {
            let reason = tr(
                "In Media only, not added to the video",
                "Только в «Медиа», на видео не добавлено",
            );
            self.message = Some(format!("{reason}: {}", left_out.join(", ")));
            cx.notify();
        }
    }
}
