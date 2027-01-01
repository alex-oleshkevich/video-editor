use std::collections::{HashMap, HashSet};

use crate::group::Item;
use crate::project::{Clip, ClipId, Media, MediaId, MediaKind, PlacedClip, TransitionKind, Video};
use crate::time::{FrameRate, TimeBase};

/// One thing that is different on the timeline. Frames are of the video after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemChange {
    pub item: Item,
    pub kind: ChangeKind,
    /// Where the item is, or where a removed one would begin now.
    pub span: (i64, i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    New,
    /// `from` is where the item was in the video before.
    Moved {
        from: (i64, i64),
    },
    /// `from` is what the item would take up now with nothing trimmed off it.
    Trimmed {
        from: (i64, i64),
    },
    /// Something between two pieces of a clip is gone. A split takes out nothing.
    Cut {
        at: i64,
        length: i64,
    },
    /// The track it was on.
    Removed {
        track: u32,
    },
    Transition {
        at: i64,
        kind: Option<TransitionKind>,
    },
    Changed,
}

/// An old clip or a part of it that is still there.
struct Kept {
    old_index: usize,
    old_start: i64,
    old_duration: i64,
    start: i64,
    duration: i64,
}

/// Where the frames of the video before are now.
struct Landed {
    /// In the order of the video before.
    kept: Vec<Kept>,
    old: Vec<(i64, i64)>,
}

impl Landed {
    /// What was at a frame that is gone begins where the frames around it meet.
    fn frame(&self, frame: i64) -> i64 {
        let next = self.kept.partition_point(|kept| kept.old_start <= frame);
        let before = next.checked_sub(1).map(|index| &self.kept[index]);
        if let Some(kept) = before
            && frame < kept.old_start + kept.old_duration
        {
            return kept.start + (frame - kept.old_start) * kept.duration / kept.old_duration;
        }

        let clip = self.old.partition_point(|(start, _)| *start <= frame);
        let after = self
            .kept
            .get(next)
            .filter(|kept| before.is_none() || kept.old_index + 1 == clip);
        match (after, before) {
            (Some(after), _) => after.start,
            (None, Some(before)) => {
                let end = self.old.last().map_or(0, |(_, end)| *end);
                before.start + before.duration + (frame - end).max(0)
            }
            (None, None) => frame,
        }
    }
}

/// A new clip that is an old one or a piece of it.
#[derive(Clone, Copy)]
struct Piece {
    index: usize,
    /// How far into the old clip it starts. Less than zero when the start was moved out.
    offset: i64,
    /// How long it was in the old clip, and how many frames of that its own speed rounds away.
    length: i64,
    rounding: i64,
}

impl Video {
    /// What happened to the items since `before`. An item that only slid because clips before it
    /// changed is no change. `media` is that of the project, for the time base of each source.
    pub fn changes_since(&self, before: &Self, media: &[Media]) -> Vec<ItemChange> {
        let mut changes = Vec::new();
        let landed = self.clip_changes(before, media, &mut changes);
        // A length in a source rounds to a frame.
        let slack = i64::from(before.clips != self.clips);

        item_changes(
            (&before.titles, &self.titles),
            |title| Lying {
                item: Item::Title(title.title_id),
                track: title.track,
                start: title.start,
                duration: title.duration,
            },
            |old, new| (old.start, old.duration) = (new.start, new.duration),
            (|title| landed.frame(title.start), slack),
            &mut changes,
        );
        item_changes(
            (&before.captions, &self.captions),
            |caption| Lying {
                item: Item::Caption(caption.caption_id),
                track: 0,
                start: caption.start,
                duration: caption.duration,
            },
            |old, new| (old.start, old.duration) = (new.start, new.duration),
            (
                // A caption made for a sound goes where the sound goes.
                |caption| {
                    let start_in = |video: &Self| {
                        let mut music = video.music.iter();
                        let sound =
                            music.find(|music| Some(music.music_id) == caption.anchor_music_id);
                        sound.map(|sound| sound.start)
                    };
                    match (start_in(before), start_in(self)) {
                        (Some(was), Some(now)) => caption.start + now - was,
                        _ => landed.frame(caption.start),
                    }
                },
                slack,
            ),
            &mut changes,
        );
        item_changes(
            (&before.overlays, &self.overlays),
            |overlay| Lying {
                item: Item::Overlay(overlay.overlay_id),
                track: 0,
                start: overlay.start,
                duration: overlay.duration,
            },
            |old, new| {
                (old.start, old.duration) = (new.start, new.duration);
                old.source_start = new.source_start;
            },
            (|overlay| landed.frame(overlay.start), slack),
            &mut changes,
        );
        item_changes(
            (&before.music, &self.music),
            |music| Lying {
                item: Item::Music(music.music_id),
                track: music.track,
                start: music.start,
                duration: music.duration,
            },
            |old, new| {
                (old.start, old.duration) = (new.start, new.duration);
                old.source_start = new.source_start;
            },
            (
                // A sound on its own stays; one of a clip keeps its distance to it.
                |music| {
                    let clip_in = |video: &Self| {
                        let clip = video.placed_clip(music.anchor_clip_id?)?;
                        Some(clip.start..clip.end())
                    };
                    match (clip_in(before), clip_in(self)) {
                        (None, _) => music.start,
                        (Some(was), Some(now)) if !was.contains(&music.start) => {
                            music.start + now.start - was.start
                        }
                        _ => landed.frame(music.start),
                    }
                },
                slack,
            ),
            &mut changes,
        );
        item_changes(
            (&before.effects, &self.effects),
            |layer| Lying {
                item: Item::Effect(layer.effect_id),
                track: 0,
                start: layer.start,
                duration: layer.duration,
            },
            |old, new| (old.start, old.duration) = (new.start, new.duration),
            (|layer| landed.frame(layer.start), slack),
            &mut changes,
        );
        self.restyled_captions(before, &mut changes);

        changes
    }

    /// Lists the changes of the clips and says where their old frames are now.
    fn clip_changes(
        &self,
        before: &Self,
        media: &[Media],
        changes: &mut Vec<ItemChange>,
    ) -> Landed {
        if self.clips == before.clips {
            return Landed {
                kept: Vec::new(),
                old: Vec::new(),
            };
        }
        let old: Vec<PlacedClip> = before.placed_clips().collect();
        let new: Vec<PlacedClip> = self.placed_clips().collect();
        let sources = Sources {
            media,
            frame_rate: self.frame_rate,
        };
        let pieces = pieces_of(&old, &new, &sources);
        let joined = joined_clips(&old, &new, &pieces, &sources);
        let landed = landed(&old, &new, &pieces, &joined, &sources);

        let used: HashSet<usize> = pieces.iter().flatten().map(|piece| piece.index).collect();
        for (_, placed) in new
            .iter()
            .enumerate()
            .filter(|(index, _)| !used.contains(index))
        {
            changes.push(ItemChange {
                item: Item::Clip(placed.clip.clip_id),
                kind: ChangeKind::New,
                span: (placed.start, placed.end()),
            });
        }

        // The pieces as they come now, numbered as they came before; the longest run still in order
        // did not move.
        let mut ordered: Vec<(usize, (usize, Piece))> = pieces
            .iter()
            .enumerate()
            .flat_map(|(old_index, pieces)| pieces.iter().map(move |piece| (old_index, *piece)))
            .enumerate()
            .collect();
        ordered.sort_by_key(|(_, (_, piece))| piece.index);
        let stayed = longest_increasing(ordered.iter().map(|(number, _)| *number));
        let moved = ordered
            .into_iter()
            .zip(stayed)
            .filter_map(|((_, piece), stayed)| (!stayed).then_some(piece));
        for (old_index, piece) in moved {
            let (was, now) = (&old[old_index], &new[piece.index]);
            let from = if pieces[old_index].len() > 1 {
                let start = was.start + piece.offset;
                (start, start + now.clip.duration)
            } else {
                (was.start, was.end())
            };
            changes.push(ItemChange {
                item: Item::Clip(now.clip.clip_id),
                kind: ChangeKind::Moved { from },
                span: (now.start, now.end()),
            });
        }

        for (old_index, (was, pieces)) in old.iter().zip(&pieces).enumerate() {
            let clip = was.clip;
            let (Some(&first), Some(&last)) = (pieces.first(), pieces.last()) else {
                if !joined.contains_key(&old_index) {
                    let start = landed.frame(was.start);
                    changes.push(ItemChange {
                        item: Item::Clip(clip.clip_id),
                        kind: ChangeKind::Removed { track: 0 },
                        span: (start, start + clip.duration),
                    });
                }
                continue;
            };
            let now = &new[first.index];
            let is_cut = pieces.len() > 1 || now.clip.clip_id != clip.clip_id;
            let is_trimmed = |piece: &Clip| {
                (piece.source_start, piece.duration) != (clip.source_start, clip.duration)
                    && (piece.media_id, piece.speed_percent) == (clip.media_id, clip.speed_percent)
            };
            let took_in = joined.values().any(|index| *index == first.index);

            if is_cut {
                for (index, at, length) in seams(clip, pieces, &new) {
                    changes.push(ItemChange {
                        item: Item::Clip(new[index].clip.clip_id),
                        kind: ChangeKind::Cut { at, length },
                        span: (new[index].start, new[index].end()),
                    });
                }
            } else if took_in {
                changes.push(ItemChange {
                    item: Item::Clip(clip.clip_id),
                    kind: ChangeKind::Changed,
                    span: (now.start, now.end()),
                });
            } else if is_trimmed(now.clip) {
                let start = now.start - first.offset;
                changes.push(ItemChange {
                    item: Item::Clip(clip.clip_id),
                    kind: ChangeKind::Trimmed {
                        from: (start, start + clip.duration),
                    },
                    span: (now.start, now.end()),
                });
            }

            let end = &new[last.index];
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
            for piece in pieces {
                let piece = &new[piece.index];
                let is_retimed = is_cut || is_trimmed(piece.clip);
                if !took_in && differs(clip, piece.clip, is_retimed) {
                    changes.push(ItemChange {
                        item: Item::Clip(piece.clip.clip_id),
                        kind: ChangeKind::Changed,
                        span: (piece.start, piece.end()),
                    });
                }
            }
        }

        landed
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

/// What tells the place of a clip in its source.
struct Sources<'a> {
    media: &'a [Media],
    frame_rate: FrameRate,
}

impl Sources<'_> {
    /// A photo has no time of its own: all its pieces show the same. Nor has a frozen frame.
    fn time_base(&self, clip: &Clip) -> Option<TimeBase> {
        let mut media = self.media.iter();
        media
            .find(|media| media.media_id == clip.media_id && media.kind != MediaKind::Image)
            .filter(|_| !clip.is_frozen)
            .map(|media| media.time_base)
    }

    /// The part of its source a clip shows, in ticks.
    fn range(&self, clip: &Clip) -> (i64, i64) {
        let end = self.time_base(clip).map_or(clip.source_start, |time_base| {
            clip.source_ticks_at(clip.duration, self.frame_rate, time_base)
        });
        (clip.source_start, end)
    }

    /// Each split rounds to a tick, and ticks can be coarse: less than half a frame is no distance.
    fn slack(&self, clip: &Clip) -> i64 {
        self.time_base(clip).map_or(0, |time_base| {
            (time_base.ticks_of_frames(1, self.frame_rate, clip.speed_percent) - 1) / 2
        })
    }

    /// Whether `part` shows a part of what `whole` shows.
    fn holds(&self, whole: &Clip, part: &Clip) -> bool {
        let ((from, to), (start, end)) = (self.range(whole), self.range(part));
        let slack = self.slack(whole).max(self.slack(part));
        let source = |clip: &Clip| (clip.media_id, clip.is_frozen);

        source(whole) == source(part) && from <= start + slack && end <= to + slack
    }

    fn overlap(&self, one: &Clip, other: &Clip) -> bool {
        let ((from, to), (start, end)) = (self.range(one), self.range(other));
        let slack = self.slack(one).min(self.slack(other));
        one.media_id == other.media_id && to.min(end) - from.max(start) > slack
    }

    /// How many frames after the start of `whole` its source is at this tick.
    fn offset(&self, whole: &Clip, tick: i64) -> Option<i64> {
        let time_base = self.time_base(whole)?;
        let ticks = tick - whole.source_start;
        let micros = time_base.ticks_to_micros(ticks.abs()) * 100;
        let frames = self
            .frame_rate
            .nearest_frame(micros / i64::from(whole.speed_percent.max(1)));

        Some(frames * ticks.signum())
    }
}

/// For each old clip, the new ones made of it, in the order of its source: the one with its id and
/// the pieces that were cut off it.
fn pieces_of(old: &[PlacedClip], new: &[PlacedClip], sources: &Sources) -> Vec<Vec<Piece>> {
    let ids: HashMap<ClipId, usize> = old
        .iter()
        .enumerate()
        .map(|(index, placed)| (placed.clip.clip_id, index))
        .collect();
    let kept: HashMap<usize, &Clip> = new
        .iter()
        .filter_map(|placed| Some((*ids.get(&placed.clip.clip_id)?, placed.clip)))
        .collect();
    let mut by_source: HashMap<MediaId, Vec<usize>> = HashMap::new();
    for (index, placed) in old.iter().enumerate() {
        by_source
            .entry(placed.clip.media_id)
            .or_default()
            .push(index);
    }

    // A copy of what is all still there is a new clip, not a piece.
    let piece_of = |piece: &Clip| {
        let mut clips = by_source.get(&piece.media_id)?.iter().copied();
        clips.find(|&index| {
            let whole = old[index].clip;
            let shown = |clip: &Clip| clip.duration * i64::from(clip.speed_percent);
            let is_taken = kept
                .get(&index)
                .is_some_and(|clip| shown(clip) >= shown(whole) || sources.overlap(clip, piece));
            !is_taken && sources.holds(whole, piece)
        })
    };

    let mut pieces = vec![Vec::new(); old.len()];
    for (index, placed) in new.iter().enumerate() {
        let origin = ids.get(&placed.clip.clip_id).copied();
        if let Some(origin) = origin.or_else(|| piece_of(placed.clip)) {
            pieces[origin].push(index);
        }
    }

    let place = |(whole, indexes): (&PlacedClip, Vec<usize>)| {
        let whole = whole.clip;
        // What was cut out of a photo is taken to be after its first piece.
        let shown: i64 = indexes.iter().map(|&index| new[index].clip.duration).sum();
        let mut passed = 0;
        let mut pieces: Vec<Piece> = indexes
            .into_iter()
            .map(|index| {
                let clip = new[index].clip;
                let at = |tick| {
                    let offset = sources.offset(whole, tick);
                    offset.filter(|_| clip.media_id == whole.media_id)
                };
                let (from, to) = sources.range(clip);
                let offset = at(from).unwrap_or(passed);
                if passed == 0 {
                    passed = (whole.duration - shown).max(0);
                }
                passed += clip.duration;

                let is_same_speed = clip.speed_percent == whole.speed_percent;
                let length = match at(to) {
                    Some(end) if !is_same_speed => end - offset,
                    None if clip.media_id != whole.media_id => whole.duration,
                    _ => clip.duration,
                };
                // The length of a clip is in whole frames of the video, at any speed.
                let rounding = if is_same_speed {
                    0
                } else {
                    i64::from(clip.speed_percent / whole.speed_percent.max(1)) + 1
                };
                Piece {
                    index,
                    offset,
                    length: length.max(1),
                    rounding,
                }
            })
            .collect();
        pieces.sort_by_key(|piece| piece.offset);
        pieces
    };

    old.iter().zip(pieces).map(place).collect()
}

/// The old clips that went back into the clip they had been cut off, each with the new index of
/// that clip.
fn joined_clips(
    old: &[PlacedClip],
    new: &[PlacedClip],
    pieces: &[Vec<Piece>],
    sources: &Sources,
) -> HashMap<usize, usize> {
    let grown: Vec<(&Clip, usize)> = old
        .iter()
        .zip(pieces)
        .filter_map(|(was, pieces)| Some((was.clip, pieces.first()?.index)))
        .filter(|(was, index)| new[*index].clip.duration > was.duration)
        .collect();

    old.iter()
        .zip(pieces)
        .enumerate()
        .filter(|(_, (_, pieces))| pieces.is_empty())
        .filter_map(|(old_index, (gone, _))| {
            let (_, index) = grown.iter().find(|(was, index)| {
                sources.holds(new[*index].clip, gone.clip) && !sources.overlap(was, gone.clip)
            })?;
            Some((old_index, *index))
        })
        .collect()
}

fn landed(
    old: &[PlacedClip],
    new: &[PlacedClip],
    pieces: &[Vec<Piece>],
    joined: &HashMap<usize, usize>,
    sources: &Sources,
) -> Landed {
    let mut kept = Vec::new();
    for (old_index, was) in old.iter().enumerate() {
        for piece in &pieces[old_index] {
            let now = &new[piece.index];
            let from = piece.offset.max(0);
            let to = (piece.offset + piece.length).min(was.clip.duration);
            let now_long = |frames: i64| frames * now.clip.duration / piece.length;
            if from < to {
                kept.push(Kept {
                    old_index,
                    old_start: was.start + from,
                    old_duration: to - from,
                    start: now.start + now_long(from - piece.offset),
                    duration: now_long(to - from),
                });
            }
        }
        if let Some(index) = joined.get(&old_index) {
            let now = &new[*index];
            kept.push(Kept {
                old_index,
                old_start: was.start,
                old_duration: was.clip.duration,
                start: now.start + sources.offset(now.clip, was.clip.source_start).unwrap_or(0),
                duration: was.clip.duration,
            });
        }
    }

    Landed {
        kept,
        old: old.iter().map(|was| (was.start, was.end())).collect(),
    }
}

/// Where the pieces of a clip meet and what is gone there: the new clip, the frame and the length.
/// Pieces that something else now stands between only show what is gone.
fn seams(clip: &Clip, pieces: &[Piece], new: &[PlacedClip]) -> Vec<(usize, i64, i64)> {
    let mut seams = Vec::new();
    let gap = |from: i64, to: i64, rounding| Some(to - from).filter(|gap| *gap > rounding);
    let (mut shown_to, mut rounding) = (0, 0);
    let mut previous = None;
    for piece in pieces {
        let now = &new[piece.index];
        let length = gap(shown_to, piece.offset, rounding).unwrap_or(0);
        let is_next = previous.is_some_and(|index: usize| index + 1 == piece.index);
        if is_next || length > 0 {
            seams.push((piece.index, now.start, length));
        }
        shown_to = piece.offset + piece.length;
        rounding = piece.rounding;
        previous = Some(piece.index);
    }
    if let Some((last, length)) = previous.zip(gap(shown_to, clip.duration, rounding)) {
        seams.push((last, new[last].end(), length));
    }

    seams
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

/// An item that has a place of its own.
struct Lying {
    item: Item,
    track: u32,
    start: i64,
    duration: i64,
}

/// The changes of one kind of item. `place_like` puts an old one where the new one is. `slides` is
/// where the clips would take an old one, and how many frames beside that still count as there.
fn item_changes<T: Clone + PartialEq>(
    (before, after): (&[T], &[T]),
    lying: impl Fn(&T) -> Lying,
    place_like: impl Fn(&mut T, &T),
    slides: (impl Fn(&T) -> i64, i64),
    changes: &mut Vec<ItemChange>,
) {
    let (slid_start, slack) = slides;
    let mut gone: HashMap<Item, &T> = before.iter().map(|old| (lying(old).item, old)).collect();
    for new in after {
        let now = lying(new);
        let span = (now.start, now.start + now.duration);
        let Some(old) = gone.remove(&now.item) else {
            changes.push(ItemChange {
                item: now.item,
                kind: ChangeKind::New,
                span,
            });
            continue;
        };
        if old == new {
            continue;
        }

        let was = lying(old);
        let slid = slid_start(old);
        let mut same = old.clone();
        place_like(&mut same, new);
        let kind = if same != *new {
            ChangeKind::Changed
        } else if was.duration != now.duration {
            ChangeKind::Trimmed {
                from: (slid, slid + was.duration),
            }
        } else if was.start == now.start {
            ChangeKind::Changed
        } else if (now.start - slid).abs() <= slack {
            continue;
        } else {
            ChangeKind::Moved {
                from: (was.start, was.start + was.duration),
            }
        };
        changes.push(ItemChange {
            item: now.item,
            kind,
            span,
        });
    }

    for old in before {
        let was = lying(old);
        if gone.contains_key(&was.item) {
            let start = slid_start(old);
            changes.push(ItemChange {
                item: was.item,
                kind: ChangeKind::Removed { track: was.track },
                span: (start, start + was.duration),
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
