use std::collections::{HashMap, HashSet};

use crate::group::Item;
use crate::project::{Clip, ClipId, Media, MediaId, MediaKind, PlacedClip, TransitionKind, Video};
use crate::time::TimeBase;

/// One thing that is different on the timeline. Frames are of the video after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemChange {
    pub item: Item,
    pub kind: ChangeKind,
    /// Where the item is, or where a removed one was.
    pub span: (i64, i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    New,
    Moved {
        from: (i64, i64),
    },
    Trimmed {
        from: (i64, i64),
    },
    /// Something between two pieces of a clip is gone. A split takes out nothing.
    Cut {
        at: i64,
        length: i64,
    },
    Removed,
    Transition {
        at: i64,
        kind: Option<TransitionKind>,
    },
    Changed,
}

impl Video {
    /// What happened to the items since `before`. An item that only slid because clips before it
    /// changed is no change. `media` is that of the project, for the time base of each source.
    pub fn changes_since(&self, before: &Self, media: &[Media]) -> Vec<ItemChange> {
        let mut changes = Vec::new();
        self.clip_changes(before, media, &mut changes);

        let layout = |video: &Self| -> Vec<(ClipId, i64)> {
            let clips = video.clips.iter();
            clips.map(|clip| (clip.clip_id, clip.duration)).collect()
        };
        let can_slide = layout(before) != layout(self);

        item_changes(
            (&before.titles, &self.titles),
            |title| (Item::Title(title.title_id), title.start, title.duration),
            |old, new| (old.start, old.duration) = (new.start, new.duration),
            can_slide,
            &mut changes,
        );
        item_changes(
            (&before.captions, &self.captions),
            |caption| {
                (
                    Item::Caption(caption.caption_id),
                    caption.start,
                    caption.duration,
                )
            },
            |old, new| (old.start, old.duration) = (new.start, new.duration),
            can_slide,
            &mut changes,
        );
        item_changes(
            (&before.overlays, &self.overlays),
            |overlay| {
                (
                    Item::Overlay(overlay.overlay_id),
                    overlay.start,
                    overlay.duration,
                )
            },
            |old, new| {
                (old.start, old.duration) = (new.start, new.duration);
                old.source_start = new.source_start;
            },
            can_slide,
            &mut changes,
        );
        item_changes(
            (&before.music, &self.music),
            |music| (Item::Music(music.music_id), music.start, music.duration),
            |old, new| {
                (old.start, old.duration) = (new.start, new.duration);
                old.source_start = new.source_start;
            },
            can_slide,
            &mut changes,
        );
        item_changes(
            (&before.effects, &self.effects),
            |layer| (Item::Effect(layer.effect_id), layer.start, layer.duration),
            |old, new| (old.start, old.duration) = (new.start, new.duration),
            can_slide,
            &mut changes,
        );
        self.restyled_captions(before, &mut changes);

        changes
    }

    fn clip_changes(&self, before: &Self, media: &[Media], changes: &mut Vec<ItemChange>) {
        if self.clips == before.clips {
            return;
        }
        let old: Vec<PlacedClip> = before.placed_clips().collect();
        let new: Vec<PlacedClip> = self.placed_clips().collect();
        let pieces = pieces_of(&old, &new, media, self);

        let mut origins = vec![None; new.len()];
        for (old_index, indexes) in pieces.iter().enumerate() {
            for &index in indexes {
                origins[index] = Some(old_index);
            }
        }
        for (placed, _) in new
            .iter()
            .zip(&origins)
            .filter(|(_, origin)| origin.is_none())
        {
            changes.push(ItemChange {
                item: Item::Clip(placed.clip.clip_id),
                kind: ChangeKind::New,
                span: (placed.start, placed.end()),
            });
        }

        // The order in which the old clips come now; the longest run still in order did not move.
        let mut seen = HashSet::new();
        let order: Vec<(usize, usize)> = origins
            .iter()
            .enumerate()
            .filter_map(|(index, origin)| Some(((*origin)?, index)))
            .filter(|(old_index, _)| seen.insert(*old_index))
            .collect();
        let stayed = longest_increasing(order.iter().map(|(old_index, _)| *old_index));
        for (&(old_index, index), stayed) in order.iter().zip(stayed) {
            if !stayed {
                let (was, now) = (&old[old_index], &new[index]);
                changes.push(ItemChange {
                    item: Item::Clip(now.clip.clip_id),
                    kind: ChangeKind::Moved {
                        from: (was.start, was.end()),
                    },
                    span: (now.start, now.end()),
                });
            }
        }

        for (was, indexes) in old.iter().zip(&pieces) {
            let (Some(&first), Some(&last)) = (indexes.first(), indexes.last()) else {
                changes.push(ItemChange {
                    item: Item::Clip(was.clip.clip_id),
                    kind: ChangeKind::Removed,
                    span: (was.start, was.end()),
                });
                continue;
            };
            let clip = was.clip;
            let time_base = time_base(media, clip.media_id);
            let is_cut = indexes.len() > 1 || new[first].clip.clip_id != clip.clip_id;
            let is_trimmed = |piece: &Clip| {
                (piece.source_start, piece.duration) != (clip.source_start, clip.duration)
                    && (piece.media_id, piece.speed_percent) == (clip.media_id, clip.speed_percent)
            };

            if is_cut {
                let source_end = |clip: &Clip| {
                    time_base.map_or(clip.source_start, |time_base| {
                        clip.source_ticks_at(clip.duration, self.frame_rate, time_base)
                    })
                };
                let frames = |ticks: i64| {
                    time_base.map_or(0, |time_base| {
                        let micros = time_base.ticks_to_micros(ticks.max(0));
                        let micros = micros * 100 / i64::from(clip.speed_percent.max(1));
                        self.frame_rate.nearest_frame(micros)
                    })
                };
                // Before the first piece, between two, and after the last.
                let mut kept_to = clip.source_start;
                let mut seams = Vec::new();
                for (nth, &index) in indexes.iter().enumerate() {
                    let piece = new[index].clip;
                    let length = frames(piece.source_start - kept_to);
                    if nth > 0 || length > 0 {
                        seams.push((index, new[index].start, length));
                    }
                    kept_to = source_end(piece);
                }
                let tail = frames(source_end(clip) - kept_to);
                if tail > 0 {
                    seams.push((last, new[last].end(), tail));
                }
                for (index, at, length) in seams {
                    changes.push(ItemChange {
                        item: Item::Clip(new[index].clip.clip_id),
                        kind: ChangeKind::Cut { at, length },
                        span: (new[index].start, new[index].end()),
                    });
                }
            } else if is_trimmed(new[first].clip) {
                changes.push(ItemChange {
                    item: Item::Clip(clip.clip_id),
                    kind: ChangeKind::Trimmed {
                        from: (was.start, was.end()),
                    },
                    span: (new[first].start, new[first].end()),
                });
            }

            let end = &new[last];
            if end.clip.transition != clip.transition {
                changes.push(ItemChange {
                    item: Item::Clip(end.clip.clip_id),
                    kind: ChangeKind::Transition {
                        at: end.end(),
                        kind: end.clip.transition.map(|transition| transition.kind),
                    },
                    span: (end.start, end.end()),
                });
            }
            for &index in indexes {
                let piece = &new[index];
                if differs(clip, piece.clip, is_cut || is_trimmed(piece.clip)) {
                    changes.push(ItemChange {
                        item: Item::Clip(piece.clip.clip_id),
                        kind: ChangeKind::Changed,
                        span: (piece.start, piece.end()),
                    });
                }
            }
        }
    }

    /// The look of the whole track is not in any phrase, and changes them all.
    fn restyled_captions(&self, before: &Self, changes: &mut Vec<ItemChange>) {
        let look = |video: &Self| {
            (
                video.caption_style,
                video.caption_look.clone(),
                video.words_per_line,
                video.caption_center_y,
                video.caption_key_look.clone(),
            )
        };
        if look(before) == look(self) {
            return;
        }
        let listed: HashSet<Item> = changes.iter().map(|change| change.item).collect();
        let others = self
            .captions
            .iter()
            .map(|caption| ItemChange {
                item: Item::Caption(caption.caption_id),
                kind: ChangeKind::Changed,
                span: (caption.start, caption.start + caption.duration),
            })
            .filter(|change| !listed.contains(&change.item));
        changes.extend(others);
    }
}

/// For each old clip, the new ones made of it, in their order: the one with its id and the pieces
/// that were cut off it.
fn pieces_of(
    old: &[PlacedClip],
    new: &[PlacedClip],
    media: &[Media],
    video: &Video,
) -> Vec<Vec<usize>> {
    let ids: HashMap<ClipId, usize> = old
        .iter()
        .enumerate()
        .map(|(index, placed)| (placed.clip.clip_id, index))
        .collect();
    let kept: HashMap<usize, &Clip> = new
        .iter()
        .filter_map(|placed| Some((*ids.get(&placed.clip.clip_id)?, placed.clip)))
        .collect();
    let mut by_source: HashMap<MediaId, Vec<(i64, usize)>> = HashMap::new();
    for (index, placed) in old.iter().enumerate() {
        let clips = by_source.entry(placed.clip.media_id).or_default();
        clips.push((placed.clip.source_start, index));
    }
    for clips in by_source.values_mut() {
        clips.sort_unstable();
    }

    let range = |clip: &Clip| {
        let end = time_base(media, clip.media_id).map_or(clip.source_start, |time_base| {
            clip.source_ticks_at(clip.duration, video.frame_rate, time_base)
        });
        (clip.source_start, end)
    };
    // A copy of a clip that is all still there is a new one, not a piece of it.
    let piece_of = |piece: &Clip| {
        let clips = by_source.get(&piece.media_id)?;
        let at = clips.partition_point(|(start, _)| *start <= piece.source_start);
        let (_, index) = *clips.get(at.checked_sub(1)?)?;
        let whole = old[index].clip;
        let ((from, to), (start, end)) = (range(whole), range(piece));
        let is_taken = kept.get(&index).is_some_and(|clip| {
            let (kept_from, kept_to) = range(clip);
            clip.duration >= whole.duration || (start < kept_to && kept_from < end)
        });
        (whole.speed_percent == piece.speed_percent && from <= start && end <= to && !is_taken)
            .then_some(index)
    };

    let mut pieces = vec![Vec::new(); old.len()];
    for (index, placed) in new.iter().enumerate() {
        let origin = ids.get(&placed.clip.clip_id).copied();
        if let Some(origin) = origin.or_else(|| piece_of(placed.clip)) {
            pieces[origin].push(index);
        }
    }

    pieces
}

/// A photo has no time of its own: all its pieces show the same.
fn time_base(media: &[Media], media_id: MediaId) -> Option<TimeBase> {
    media
        .iter()
        .find(|media| media.media_id == media_id && media.kind != MediaKind::Image)
        .map(|media| media.time_base)
}

/// Whether two clips differ in more than where they are cut and what follows them. A cut retimes
/// what is counted in the frames of the clip.
fn differs(old: &Clip, new: &Clip, is_retimed: bool) -> bool {
    if old == new {
        return false;
    }
    let mut same = old.clone();
    same.clip_id = new.clip_id;
    same.transition = new.transition;
    if is_retimed {
        same.source_start = new.source_start;
        same.duration = new.duration;
        same.fade_in = new.fade_in;
        same.fade_out = new.fade_out;
        same.keyframes.clone_from(&new.keyframes);
        same.camera.clone_from(&new.camera);
    }

    same != *new
}

/// The changes of one kind of item that has a place of its own. `item` names it and its start and
/// length; `place_like` puts an old one where the new one is.
fn item_changes<T: Clone + PartialEq>(
    (before, after): (&[T], &[T]),
    item: impl Fn(&T) -> (Item, i64, i64),
    place_like: impl Fn(&mut T, &T),
    can_slide: bool,
    changes: &mut Vec<ItemChange>,
) {
    let mut gone: HashMap<Item, &T> = before.iter().map(|old| (item(old).0, old)).collect();
    for new in after {
        let (name, start, duration) = item(new);
        let span = (start, start + duration);
        let Some(old) = gone.remove(&name) else {
            changes.push(ItemChange {
                item: name,
                kind: ChangeKind::New,
                span,
            });
            continue;
        };
        if old == new {
            continue;
        }

        let (_, old_start, old_duration) = item(old);
        let from = (old_start, old_start + old_duration);
        let mut same = old.clone();
        place_like(&mut same, new);
        let kind = if same != *new {
            ChangeKind::Changed
        } else if old_duration != duration {
            ChangeKind::Trimmed { from }
        } else if old_start == start {
            ChangeKind::Changed
        } else if can_slide {
            continue;
        } else {
            ChangeKind::Moved { from }
        };
        changes.push(ItemChange {
            item: name,
            kind,
            span,
        });
    }

    for old in before {
        let (name, start, duration) = item(old);
        if gone.contains_key(&name) {
            changes.push(ItemChange {
                item: name,
                kind: ChangeKind::Removed,
                span: (start, start + duration),
            });
        }
    }
}

/// Which of the numbers belong to one longest increasing run through them.
fn longest_increasing(numbers: impl Iterator<Item = usize>) -> Vec<bool> {
    let numbers: Vec<usize> = numbers.collect();
    // The place of the smallest end of a run of each length, and the place before each in its run.
    let mut ends: Vec<usize> = Vec::new();
    let mut previous = vec![None; numbers.len()];
    for (place, &number) in numbers.iter().enumerate() {
        let length = ends.partition_point(|&end| numbers[end] < number);
        previous[place] = length.checked_sub(1).map(|before| ends[before]);
        match ends.get_mut(length) {
            Some(end) => *end = place,
            None => ends.push(place),
        }
    }

    let mut is_in_run = vec![false; numbers.len()];
    let mut place = ends.last().copied();
    while let Some(at) = place {
        is_in_run[at] = true;
        place = previous[at];
    }

    is_in_run
}
