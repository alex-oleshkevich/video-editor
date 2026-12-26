use std::path::PathBuf;

use editor_core::{
    Clip, DEFAULT_MUSIC_VOLUME, Edge, Item, Media, MediaKind, MusicClip, MusicId, Operation,
    TrackKind,
};
use gpui::{Context, Window};

use super::{CaptionSelection, Session, copy_into_project, media_frames, refused_text};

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
    pub fn pick_all(&mut self, cx: &mut Context<Self>) {
        let items = self.video().items();
        self.pick(items, cx);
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
        let items = self.picked();
        let video = self.video();
        let spans: Vec<(i64, i64)> = items.iter().filter_map(|item| video.span(*item)).collect();
        let Some(end) = spans.iter().map(|(_, end)| *end).max() else {
            return;
        };
        let has_clips = items.iter().any(|item| matches!(item, Item::Clip(_)));
        // With no room after it, a copy lies over its original.
        let at = if has_clips || end < video.duration() {
            end
        } else {
            spans.iter().map(|(start, _)| *start).min().unwrap_or(0)
        };

        let copied = video.copy(&items);
        let kept = std::mem::replace(&mut self.copied, copied);
        self.paste_at(at, window, cx);
        self.copied = kept;
    }

    fn paste_at(&mut self, at: i64, window: &mut Window, cx: &mut Context<Self>) {
        let (operation, added) = self.video().paste(&self.copied, at);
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
        place: DropPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let video_id = video.video_id;
        let length = media_frames(&media, video.frame_rate);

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
                source_start: 0,
                volume_percent: DEFAULT_MUSIC_VOLUME,
                fade_in: 0,
                fade_out: 0,
                track,
            };
            self.apply(Operation::AddMusic { video_id, music }, window, cx);
        } else if place.is_over_the_video && video.duration() > 0 {
            self.add_overlay_at(media, place.frame, window, cx);
        } else {
            let index = video
                .placed_clips()
                .take_while(|placed| placed.start + placed.clip.duration / 2 < place.frame)
                .count();
            self.add_to_timeline(&media, index, window, cx);
        }
    }

    /// Imports files and puts them where they were dropped. A library file keeps its name.
    pub fn drop_files(
        &mut self,
        files_dropped: Vec<(PathBuf, Option<String>)>,
        place: DropPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.folder.clone();

        cx.spawn_in(window, async move |session, cx| {
            let mut refused = Vec::new();
            let mut place = place;
            for (path, name) in files_dropped {
                let folder = folder.clone();
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let is_from_library = name.is_some();
                let imported = copy_into_project(&session, folder, path, name, cx).await;

                match imported {
                    Ok(media) => {
                        let _ = session.update_in(cx, |session, window, cx| {
                            session.analyse(&media, cx);
                            let added = Operation::AddMedia {
                                media: media.clone(),
                            };
                            session.apply(added, window, cx);
                            let length = media_frames(&media, session.video().frame_rate);
                            // A library meme lies over the video, as its insert button does.
                            let landing = DropPlace {
                                is_over_the_video: place.is_over_the_video || is_from_library,
                                ..place
                            };
                            session.drop_media(media, landing, window, cx);
                            // The next file follows this one.
                            place.frame += length;
                        });
                    }
                    Err(error) => {
                        tracing::info!(error = format!("{error:#}"), "import refused");
                        refused.push(file_name);
                    }
                }
            }

            let _ = session.update(cx, |session, cx| {
                session.show_import(None, cx);
                if !refused.is_empty() {
                    session.message = Some(refused_text(&refused));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
