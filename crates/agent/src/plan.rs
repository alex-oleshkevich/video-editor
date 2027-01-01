//! A plan the person agrees to before a big edit.

use std::collections::HashSet;
use std::iter;

use anyhow::{Result, ensure};
use editor_core::{
    Clip, ClipId, EffectId, MediaId, MusicId, OverlayId, Project, TitleId, Video, VideoId,
};
use schemars::JsonSchema;
use serde::Deserialize;

const MAX_STEPS: usize = 12;
const MAX_STEP_CHARS: usize = 120;
// $100; a plan that says more is not believed.
const MAX_STATED_CENTS: u64 = 10_000;

/// One line of a plan, with the picture it is about.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanStep {
    #[schemars(
        length(max = 120),
        description = "What happens, in the person's language"
    )]
    pub text: String,
    #[schemars(with = "Option<String>")]
    pub media_id: Option<MediaId>,
    /// The time in the source to show, ms.
    pub at_ms: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProposePlan {
    #[schemars(length(min = 1, max = 12))]
    pub(crate) steps: Vec<PlanStep>,
    /// What its paid steps would cost, in US cents.
    pub(crate) estimated_cost: Option<u64>,
}

impl ProposePlan {
    pub(crate) fn check(&self) -> Result<()> {
        ensure!(
            (1..=MAX_STEPS).contains(&self.steps.len()),
            "give from 1 to {MAX_STEPS} steps"
        );
        ensure!(
            self.steps
                .iter()
                .all(|step| (1..=MAX_STEP_CHARS).contains(&step.text.chars().count())),
            "Give each step 1 to {MAX_STEP_CHARS} characters"
        );
        ensure!(
            self.estimated_cost.unwrap_or(0) <= MAX_STATED_CENTS,
            "estimated_cost is too high: give US cents, at most {MAX_STATED_CENTS}"
        );

        Ok(())
    }
}

/// Steps read back from a saved chat, cut to what a new plan may hold: the file may be anyone's.
pub fn saved_steps(texts: Vec<String>) -> Vec<PlanStep> {
    texts
        .into_iter()
        .take(MAX_STEPS)
        .map(|text| PlanStep {
            text: text.chars().take(MAX_STEP_CHARS).collect(),
            media_id: None,
            at_ms: None,
        })
        .collect()
}

/// How far the agent has changed the video for one message.
#[derive(Clone, Copy, Debug, Default)]
pub struct Changes {
    pub clips_added: u32,
}

/// The switch "advice only", and the yeses of the person that let changes through it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Advice {
    is_on: bool,
    turned_on: u64,
}

/// Holds until the switch is turned on after it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Yes(u64);

impl Advice {
    pub const fn new() -> Self {
        Self {
            is_on: false,
            turned_on: 0,
        }
    }

    pub fn set(&mut self, is_on: bool) {
        if is_on && !self.is_on {
            self.turned_on += 1;
        }
        self.is_on = is_on;
    }

    /// The person pressed a button that asks for a change.
    pub fn yes(self) -> Yes {
        Yes(self.turned_on)
    }

    pub fn refuses(self, yes: Option<Yes>) -> bool {
        self.is_on && yes != Some(self.yes())
    }
}

/// The counts of each video for one message: looking at another video starts none of them again.
#[derive(Clone, Debug, Default)]
pub struct ChangesByVideo(Vec<(VideoId, Changes)>);

impl ChangesByVideo {
    pub fn of(&self, video_id: VideoId) -> Changes {
        let counted = self.0.iter().find(|(counted, _)| *counted == video_id);
        counted.map_or_else(Changes::default, |(_, changes)| *changes)
    }

    pub fn add_clips(&mut self, video_id: VideoId, count: u32) {
        if let Some((_, changes)) = self.0.iter_mut().find(|(counted, _)| *counted == video_id) {
            changes.clips_added = changes.clips_added.saturating_add(count);
        } else {
            self.0.push((video_id, Changes { clips_added: count }));
        }
    }
}

impl Changes {
    /// Whether the next edit is a big one: clips change their order, more than one is added, or
    /// more than a fifth of the length goes.
    pub fn needs_plan(
        self,
        length_before: i64,
        length_after: i64,
        adds_clip: bool,
        moves_clip: bool,
    ) -> bool {
        moves_clip
            || (adds_clip && self.clips_added > 0)
            || length_after < length_before - length_before / 5
    }
}

/// Something of a video that is there or not.
#[derive(PartialEq, Eq, Hash)]
enum Part {
    ClipEffect(ClipId),
    ClipFilter(ClipId),
    Title(TitleId),
    Sound(MusicId),
    Overlay(OverlayId),
    Layer(EffectId),
    LayerEffect(EffectId),
    LayerFilter(EffectId),
}

/// Whether the video lacks something in `after` that it has in `before`: a part of the footage of
/// a clip, words of its captions, or a text, a sound, an overlay, an effect or a filter.
pub fn removes_material(before: &Project, after: &Project, video_id: VideoId) -> bool {
    let (Some(old), Some(new)) = (before.video(video_id), after.video(video_id)) else {
        return true;
    };
    let old_ids: HashSet<ClipId> = old.clips.iter().map(|clip| clip.clip_id).collect();

    old.clips
        .iter()
        .any(|clip| !keeps_footage(before, (old, clip), new, &old_ids))
        || caption_words(new) < caption_words(old)
        || !parts(old).is_subset(&parts(new))
}

/// Whether the clip is there and still shows all of its source range, alone or with the new clips
/// right after it: a split puts what it takes from the clip there, under a new id.
fn keeps_footage(
    project: &Project,
    (old, clip): (&Video, &Clip),
    new: &Video,
    old_ids: &HashSet<ClipId>,
) -> bool {
    let index = new.clips.iter().position(|it| it.clip_id == clip.clip_id);
    let (Some(index), Some(media)) = (index, project.media(clip.media_id)) else {
        return false;
    };
    let same = &new.clips[index];
    let added = new.clips[index + 1..]
        .iter()
        .take_while(|piece| !old_ids.contains(&piece.clip_id));
    let pieces: Vec<&Clip> = iter::once(same)
        .chain(added)
        .filter(|piece| piece.media_id == clip.media_id && piece.is_frozen == clip.is_frozen)
        .collect();
    if clip.is_frozen {
        let held = pieces
            .iter()
            .filter(|piece| piece.source_start == clip.source_start);
        return held.map(|piece| piece.duration).sum::<i64>() >= clip.duration;
    }

    // Frames of the source, in hundredths. A new speed drops what does not fill a whole frame.
    let amount = |clip: &Clip| clip.duration * i64::from(clip.speed_percent);
    let is_retimed = same.speed_percent != clip.speed_percent;
    let dropped = if is_retimed {
        amount(clip) % i64::from(same.speed_percent)
    } else {
        0
    };
    if pieces.iter().map(|piece| amount(piece)).sum::<i64>() + dropped < amount(clip) {
        return false;
    }

    // Ticks are whole, so a split or a new speed can move an edge by one.
    let tick = i64::from(is_retimed || pieces.len() > 1);
    let dropped_ticks = media.time_base.ticks_of_frames(dropped, new.frame_rate, 1);
    let mut ranges: Vec<(i64, i64)> = pieces
        .iter()
        .map(|piece| {
            let end = piece.source_ticks_at(piece.duration, new.frame_rate, media.time_base);
            (piece.source_start, end)
        })
        .collect();
    ranges.sort_unstable();

    let mut shown_to = clip.source_start;
    for (from, to) in ranges {
        if from <= shown_to + tick {
            shown_to = shown_to.max(to);
        }
    }

    shown_to + tick + dropped_ticks
        >= clip.source_ticks_at(clip.duration, old.frame_rate, media.time_base)
}

fn parts(video: &Video) -> HashSet<Part> {
    let mut parts = HashSet::new();
    for clip in &video.clips {
        parts.extend(clip.effect.map(|_| Part::ClipEffect(clip.clip_id)));
        parts.extend(clip.filter.map(|_| Part::ClipFilter(clip.clip_id)));
    }
    for layer in &video.effects {
        parts.insert(Part::Layer(layer.effect_id));
        parts.extend(layer.kind.map(|_| Part::LayerEffect(layer.effect_id)));
        parts.extend(layer.filter.map(|_| Part::LayerFilter(layer.effect_id)));
    }
    parts.extend(video.titles.iter().map(|title| Part::Title(title.title_id)));
    parts.extend(video.music.iter().map(|music| Part::Sound(music.music_id)));
    let overlays = video.overlays.iter();
    parts.extend(overlays.map(|overlay| Part::Overlay(overlay.overlay_id)));

    parts
}

fn caption_words(video: &Video) -> usize {
    let captions = video.captions.iter();
    captions
        .map(|caption| caption.text.split_whitespace().count())
        .sum()
}
