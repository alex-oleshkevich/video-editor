use std::collections::HashMap;

use crate::caption::clamp_words;
use crate::operation::{Edge, Operation};
use crate::project::{
    Caption, CaptionId, Clip, ClipId, EffectId, EffectLayer, MusicClip, MusicId, Overlay,
    OverlayId, Title, TitleId, TrackKind, Video,
};

/// One thing on the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Clip(ClipId),
    Overlay(OverlayId),
    Title(TitleId),
    Caption(CaptionId),
    Music(MusicId),
    Effect(EffectId),
}

/// What was copied. The frames are counted from where the earliest of it starts.
#[derive(Clone, Debug, Default)]
pub struct Copied {
    clips: Vec<Clip>,
    overlays: Vec<Overlay>,
    titles: Vec<Title>,
    captions: Vec<Caption>,
    music: Vec<MusicClip>,
    effects: Vec<EffectLayer>,
    /// The sounds that travel with the copied clips, their frames counted from their clip.
    anchored: Vec<MusicClip>,
}

impl Copied {
    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
            && self.overlays.is_empty()
            && self.titles.is_empty()
            && self.captions.is_empty()
            && self.music.is_empty()
            && self.effects.is_empty()
    }
}

impl Video {
    /// Everything on the timeline.
    pub fn items(&self) -> Vec<Item> {
        let clips = self.clips.iter().map(|clip| Item::Clip(clip.clip_id));
        let overlays = self
            .overlays
            .iter()
            .map(|overlay| Item::Overlay(overlay.overlay_id));
        let titles = self.titles.iter().map(|title| Item::Title(title.title_id));
        let captions = self
            .captions
            .iter()
            .map(|caption| Item::Caption(caption.caption_id));
        let music = self.music.iter().map(|music| Item::Music(music.music_id));

        clips
            .chain(overlays)
            .chain(titles)
            .chain(captions)
            .chain(music)
            .chain(
                self.effects
                    .iter()
                    .map(|layer| Item::Effect(layer.effect_id)),
            )
            .collect()
    }

    /// Where one of the items starts and ends.
    pub fn span(&self, item: Item) -> Option<(i64, i64)> {
        let (start, duration) = match item {
            Item::Clip(clip_id) => {
                let placed = self.placed_clip(clip_id)?;
                (placed.start, placed.clip.duration)
            }
            Item::Overlay(id) => {
                let overlay = self.overlays.iter().find(|other| other.overlay_id == id)?;
                (overlay.start, overlay.duration)
            }
            Item::Title(id) => {
                let title = self.titles.iter().find(|other| other.title_id == id)?;
                (title.start, title.duration)
            }
            Item::Caption(id) => {
                let caption = self.captions.iter().find(|other| other.caption_id == id)?;
                (caption.start, caption.duration)
            }
            Item::Music(id) => {
                let music = self.music.iter().find(|other| other.music_id == id)?;
                (music.start, music.duration)
            }
            Item::Effect(effect_id) => {
                let layer = self
                    .effects
                    .iter()
                    .find(|layer| layer.effect_id == effect_id)?;
                (layer.start, layer.duration)
            }
        };

        Some((start, start + duration))
    }

    pub fn duplicate(&self, items: &[Item]) -> Option<(Operation, Vec<Item>)> {
        let spans: Vec<_> = items.iter().filter_map(|item| self.span(*item)).collect();
        let end = spans.iter().map(|(_, end)| *end).max()?;
        let has_clips = items.iter().any(|item| matches!(item, Item::Clip(_)));
        let at = if has_clips || end < self.duration() {
            end
        } else {
            spans.iter().map(|(start, _)| *start).min().unwrap_or(0)
        };
        Some(self.paste(&self.copy(items), at))
    }

    pub fn copy(&self, items: &[Item]) -> Copied {
        let origin = items
            .iter()
            .filter_map(|item| self.span(*item))
            .map(|(start, _)| start)
            .min()
            .unwrap_or(0);
        let anchored: Vec<MusicClip> = self
            .music
            .iter()
            .filter_map(|music| {
                let clip_id = music.anchor_clip_id?;
                if !items.contains(&Item::Clip(clip_id)) {
                    return None;
                }
                let start = music.start - self.placed_clip(clip_id)?.start;
                Some(MusicClip {
                    start,
                    ..music.clone()
                })
            })
            .collect();
        let mut copied = Copied {
            clips: self
                .clips
                .iter()
                .filter(|clip| items.contains(&Item::Clip(clip.clip_id)))
                .cloned()
                .collect(),
            overlays: self
                .overlays
                .iter()
                .filter(|overlay| items.contains(&Item::Overlay(overlay.overlay_id)))
                .cloned()
                .collect(),
            titles: self
                .titles
                .iter()
                .filter(|title| items.contains(&Item::Title(title.title_id)))
                .cloned()
                .collect(),
            captions: self
                .captions
                .iter()
                .filter(|caption| items.contains(&Item::Caption(caption.caption_id)))
                .cloned()
                .collect(),
            music: self
                .music
                .iter()
                .filter(|music| items.contains(&Item::Music(music.music_id)))
                .filter(|music| {
                    anchored
                        .iter()
                        .all(|sound| sound.music_id != music.music_id)
                })
                .cloned()
                .collect(),
            effects: self
                .effects
                .iter()
                .filter(|layer| items.contains(&Item::Effect(layer.effect_id)))
                .cloned()
                .collect(),
            anchored,
        };
        for overlay in &mut copied.overlays {
            overlay.start -= origin;
        }
        for title in &mut copied.titles {
            title.start -= origin;
        }
        for caption in &mut copied.captions {
            caption.start -= origin;
        }
        for music in &mut copied.music {
            music.start -= origin;
        }
        for layer in &mut copied.effects {
            layer.start -= origin;
        }

        copied
    }

    /// Puts the copy at `at` as one step, or at the nearest cut when it has clips. Gives the step
    /// and what it adds.
    pub fn paste(&self, copied: &Copied, at: i64) -> (Operation, Vec<Item>) {
        let video_id = self.video_id;
        let mut operations = Vec::new();
        let mut added = Vec::new();

        let index = self
            .placed_clips()
            .take_while(|placed| placed.start + placed.clip.duration / 2 < at)
            .count();
        let overlays = copied.overlays.iter().map(|one| one.start + one.duration);
        let titles = copied.titles.iter().map(|one| one.start + one.duration);
        let captions = copied.captions.iter().map(|one| one.start + one.duration);
        let effects = copied.effects.iter().map(|one| one.start + one.duration);
        // Sounds are left out: a long one may be cut at the end, and must not pull the rest back.
        let group_end = overlays.chain(titles).chain(captions).chain(effects).max();
        // What was copied with clips stays where it was against them. Without clips, a group that
        // fits into the video starts early enough to keep its lengths and spacing.
        let at = match self.placed_clips().nth(index) {
            _ if copied.clips.is_empty() => group_end
                .filter(|end| *end <= self.duration())
                .map_or(at, |end| at.min(self.duration() - end)),
            Some(placed) => placed.start,
            None => self.duration(),
        };
        let inserted = copied.clips.iter().map(|clip| clip.duration).sum::<i64>();
        let end = self.duration() + inserted;
        // The video as it will be once the clips are in: the titles and sounds after them move along.
        let mut shifted = self.clone();
        for title in &mut shifted.titles {
            if title.start >= at {
                title.start += inserted;
            }
        }
        for music in &mut shifted.music {
            let clip = music.anchor_clip_id.and_then(|id| self.placed_clip(id));
            if clip.is_some_and(|placed| placed.index >= index) {
                music.start += inserted;
            }
        }
        let copied_sounds = copied.anchored.iter().chain(&copied.music);
        let music_ids: HashMap<MusicId, MusicId> = copied_sounds
            .map(|sound| (sound.music_id, MusicId::new()))
            .collect();
        let mut sounds = Vec::new();
        let mut clip_start = at;
        for (offset, clip) in copied.clips.iter().enumerate() {
            let clip_id = ClipId::new();
            for sound in &copied.anchored {
                if sound.anchor_clip_id != Some(clip.clip_id) {
                    continue;
                }
                let start = (clip_start + sound.start).clamp(0, (end - 1).max(0));
                let duration = sound.duration.min(end - start);
                let track =
                    shifted.free_track(TrackKind::Music, sound.track, (start, duration), &[]);
                let sound = MusicClip {
                    music_id: music_ids[&sound.music_id],
                    start,
                    duration,
                    track,
                    anchor_clip_id: Some(clip_id),
                    ..sound.clone()
                };
                shifted.music.push(sound.clone());
                sounds.push(sound);
            }
            clip_start += clip.duration;
            added.push(Item::Clip(clip_id));
            operations.push(Operation::InsertClip {
                video_id,
                index: index + offset,
                clip: Clip {
                    clip_id,
                    ..clip.clone()
                },
            });
        }
        // A sound needs its clip, so they come after all of them.
        for music in sounds {
            added.push(Item::Music(music.music_id));
            operations.push(Operation::AddMusic { video_id, music });
        }

        let place = |offset: i64, duration: i64| {
            let start = (at + offset).clamp(0, (end - 1).max(0));
            (start, duration.min(end - start))
        };
        for overlay in &copied.overlays {
            let (start, duration) = place(overlay.start, overlay.duration);
            let overlay = Overlay {
                overlay_id: OverlayId::new(),
                start,
                duration,
                ..overlay.clone()
            };
            added.push(Item::Overlay(overlay.overlay_id));
            operations.push(Operation::AddOverlay { video_id, overlay });
        }
        for title in &copied.titles {
            let (start, duration) = place(title.start, title.duration);
            let track = shifted.free_track(TrackKind::Text, title.track, (start, duration), &[]);
            let title = Title {
                title_id: TitleId::new(),
                start,
                duration,
                track,
                ..title.clone()
            };
            shifted.titles.push(title.clone());
            added.push(Item::Title(title.title_id));
            operations.push(Operation::AddTitle { video_id, title });
        }
        for caption in &copied.captions {
            let (start, duration) = place(caption.start, caption.duration);
            let mut words = caption.words.clone();
            // A copy cut short by the end of the video keeps its text, as a trim does.
            if duration < caption.duration {
                clamp_words(&mut words, duration);
            }
            let caption = Caption {
                caption_id: CaptionId::new(),
                start,
                duration,
                words,
                // Copied without its sound it stays on the picture.
                anchor_music_id: caption
                    .anchor_music_id
                    .and_then(|music_id| music_ids.get(&music_id).copied()),
                ..caption.clone()
            };
            added.push(Item::Caption(caption.caption_id));
            operations.push(Operation::AddCaption { video_id, caption });
        }
        for music in &copied.music {
            let (start, duration) = place(music.start, music.duration);
            let track = shifted.free_track(TrackKind::Music, music.track, (start, duration), &[]);
            let music = MusicClip {
                music_id: music_ids[&music.music_id],
                start,
                duration,
                track,
                anchor_clip_id: None,
                ..music.clone()
            };
            shifted.music.push(music.clone());
            added.push(Item::Music(music.music_id));
            operations.push(Operation::AddMusic { video_id, music });
        }

        for layer in &copied.effects {
            let (start, duration) = place(layer.start, layer.duration);
            let layer = EffectLayer {
                effect_id: EffectId::new(),
                start,
                duration,
                ..layer.clone()
            };
            added.push(Item::Effect(layer.effect_id));
            operations.push(Operation::AddEffectLayer { video_id, layer });
        }

        (Operation::Batch { operations }, added)
    }

    /// Takes the items away as one step. The clips go last: what leaves with them is gone by then.
    pub fn remove(&self, items: &[Item]) -> Operation {
        let video_id = self.video_id;
        let mut operations: Vec<Operation> = items
            .iter()
            .filter_map(|item| match *item {
                Item::Clip(_) => None,
                Item::Overlay(overlay_id) => Some(Operation::DeleteOverlay {
                    video_id,
                    overlay_id,
                }),
                Item::Title(title_id) => Some(Operation::DeleteTitle { video_id, title_id }),
                Item::Caption(caption_id) => Some(Operation::DeleteCaption {
                    video_id,
                    caption_id,
                }),
                Item::Music(music_id) => Some(Operation::DeleteMusic { video_id, music_id }),
                Item::Effect(effect_id) => Some(Operation::DeleteEffectLayer {
                    video_id,
                    effect_id,
                }),
            })
            .collect();
        operations.extend(items.iter().filter_map(|item| match *item {
            Item::Clip(clip_id) => Some(Operation::DeleteClip { video_id, clip_id }),
            _ => None,
        }));

        Operation::Batch { operations }
    }

    /// Moves the clips together, in their order, so that they start at `to_index` among the others.
    pub fn move_clips(&self, clip_ids: &[ClipId], to_index: usize) -> Operation {
        let video_id = self.video_id;
        let is_moved = |clip: &&Clip| clip_ids.contains(&clip.clip_id);
        let mut order: Vec<ClipId> = self
            .clips
            .iter()
            .filter(|clip| !is_moved(clip))
            .map(|clip| clip.clip_id)
            .collect();
        let at = to_index.min(order.len());
        let moved = self.clips.iter().filter(is_moved).map(|clip| clip.clip_id);
        order.splice(at..at, moved);

        let operations = order
            .into_iter()
            .enumerate()
            .map(|(to_index, clip_id)| Operation::MoveClip {
                video_id,
                clip_id,
                to_index,
            })
            .collect();

        Operation::Batch { operations }
    }

    /// The step that cuts the start or the end of a clip off at `frame`.
    pub fn trim_to(&self, frame: i64, edge: Edge) -> Option<Operation> {
        let placed = self.clip_at(frame)?;
        let by = match edge {
            Edge::Start => frame - placed.start,
            Edge::End => frame - placed.end(),
        };

        (by != 0).then_some(Operation::TrimClip {
            video_id: self.video_id,
            clip_id: placed.clip.clip_id,
            edge,
            by,
        })
    }

    /// The step that cuts the clips at both ends of a range. `None` when both are on cuts.
    pub fn split_at_edges(&self, from: i64, to: i64) -> Option<Operation> {
        // The later edge first: the first piece of a split keeps the id and the start of the clip.
        let operations: Vec<Operation> = [to, from]
            .into_iter()
            .filter_map(|frame| {
                let placed = self.clip_at(frame)?;
                (frame > placed.start).then(|| Operation::SplitClip {
                    video_id: self.video_id,
                    clip_id: placed.clip.clip_id,
                    at: frame - placed.start,
                })
            })
            .collect();

        (!operations.is_empty()).then_some(Operation::Batch { operations })
    }

    /// The cut before or after `frame`, the ends of the video included.
    pub fn next_cut(&self, frame: i64, is_forward: bool) -> i64 {
        let cuts = self
            .placed_clips()
            .map(|placed| placed.start)
            .chain([self.duration()]);
        if is_forward {
            cuts.filter(|cut| *cut > frame).min()
        } else {
            cuts.filter(|cut| *cut < frame).max()
        }
        .unwrap_or(frame)
    }
}
