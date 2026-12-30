use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use editor_core::{
    Clip, ClipId, ColorAdjustment, DEFAULT_MUSIC_VOLUME, Edge, Item, Media, MediaKind, MusicClip,
    MusicId, Operation, Split, TrackKind, VideoId, split_screen,
};
use gpui::{Context, Window};

use super::{CaptionSelection, Session, copy_into_project, cut_near, media_frames, refused_text};
use crate::language::tr;

/// Where a dragged file is let go on the timeline.
#[derive(Clone, Copy)]
pub struct DropPlace {
    pub frame: i64,
    pub is_over_the_video: bool,
    /// The sound track under the pointer.
    pub track: Option<u32>,
}

impl Session {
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

    /// Puts a source of the project where it was dropped.
    pub fn drop_media(
        &mut self,
        media: Media,
        range: Option<Range<i64>>,
        place: DropPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let video_id = video.video_id;
        let (source_start, length) = Self::source_range(&media, video.frame_rate, range.as_ref());

        if media.kind == MediaKind::Audio {
            let (start, duration, track) = video.place_for_music(place.frame, length);
            let track = place.track.map_or(track, |wanted| {
                video.free_track(TrackKind::Music, wanted, (start, duration), &[])
            });
            let music = MusicClip {
                music_id: MusicId::new(),
                media_id: media.media_id,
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
            };
            self.apply(Operation::AddMusic { video_id, music }, window, cx);
        } else if range.is_none() && place.is_over_the_video && video.duration() > 0 {
            self.add_overlay_at(media, place.frame, true, window, cx);
        } else {
            let index = cut_near(video, place.frame);
            self.add_source_range(&media, index, range.as_ref(), window, cx);
        }
    }

    /// Imports files and puts them where they were dropped. A library file keeps its name.
    pub fn drop_files(
        &mut self,
        files_dropped: Vec<(PathBuf, Option<(String, bool)>)>,
        place: DropPlace,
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
                let is_from_library = name.is_some();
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
                        let _ = session.update_in(cx, |session, window, cx| {
                            // A library meme lies over the video, as its insert button does.
                            let landing = DropPlace {
                                is_over_the_video: place.is_over_the_video || is_from_library,
                                ..place
                            };
                            match session.drop_file(media, video_id, landing, &mut step, window, cx)
                            {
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
                    match session.drop_file(media, video_id, sound_place, &mut step, window, cx) {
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
                            "Another video was opened, so the files are in Media. Add them from there",
                            "Открыто другое видео, поэтому файлы лежат в «Медиа». Добавьте их оттуда",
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
        video_id: VideoId,
        place: DropPlace,
        step: &mut Option<SystemTime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<i64> {
        self.add_source(&media, window, cx);
        if self.video_id != video_id {
            return None;
        }
        let length = media_frames(&media, self.video().frame_rate);
        self.join_step(step, video_id, cx, |session, cx| {
            session.drop_media(media, None, place, window, cx);
        });

        Some(length)
    }
}
