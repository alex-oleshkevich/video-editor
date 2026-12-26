use crate::operation::{Edge, Operation};
use crate::project::{
    Caption, CaptionId, Clip, ClipId, MusicClip, MusicId, Overlay, OverlayId, Title, TitleId, Video,
};

/// One thing on the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Clip(ClipId),
    Overlay(OverlayId),
    Title(TitleId),
    Caption(CaptionId),
    Music(MusicId),
}

/// What was copied. The frames are counted from where the earliest of it starts.
#[derive(Clone, Debug, Default)]
pub struct Copied {
    clips: Vec<Clip>,
    overlays: Vec<Overlay>,
    titles: Vec<Title>,
    captions: Vec<Caption>,
    music: Vec<MusicClip>,
}

impl Copied {
    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
            && self.overlays.is_empty()
            && self.titles.is_empty()
            && self.captions.is_empty()
            && self.music.is_empty()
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
        };

        Some((start, start + duration))
    }

    pub fn copy(&self, items: &[Item]) -> Copied {
        let origin = items
            .iter()
            .filter_map(|item| self.span(*item))
            .map(|(start, _)| start)
            .min()
            .unwrap_or(0);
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
                .cloned()
                .collect(),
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
        // What was copied with clips stays where it was against them.
        let at = match self.placed_clips().nth(index) {
            _ if copied.clips.is_empty() => at,
            Some(placed) => placed.start,
            None => self.duration(),
        };
        for (offset, clip) in copied.clips.iter().enumerate() {
            let clip = Clip {
                clip_id: ClipId::new(),
                ..clip.clone()
            };
            added.push(Item::Clip(clip.clip_id));
            operations.push(Operation::InsertClip {
                video_id,
                index: index + offset,
                clip,
            });
        }

        let end = self.duration() + copied.clips.iter().map(|clip| clip.duration).sum::<i64>();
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
            let title = Title {
                title_id: TitleId::new(),
                start,
                duration,
                ..title.clone()
            };
            added.push(Item::Title(title.title_id));
            operations.push(Operation::AddTitle { video_id, title });
        }
        for caption in &copied.captions {
            let (start, duration) = place(caption.start, caption.duration);
            let caption = Caption {
                caption_id: CaptionId::new(),
                start,
                duration,
                ..caption.clone()
            };
            added.push(Item::Caption(caption.caption_id));
            operations.push(Operation::AddCaption { video_id, caption });
        }
        for music in &copied.music {
            let (start, duration) = place(music.start, music.duration);
            let music = MusicClip {
                music_id: MusicId::new(),
                start,
                duration,
                ..music.clone()
            };
            added.push(Item::Music(music.music_id));
            operations.push(Operation::AddMusic { video_id, music });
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
