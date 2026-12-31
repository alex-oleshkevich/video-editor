//! A plan the person agrees to before a big edit.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use anyhow::{Result, ensure};
use editor_core::{MediaId, Video, VideoId};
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
            "the cost is out of range"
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

/// Whether `after` lacks something that `before` shows or plays: a part of its footage, a phrase
/// of its captions, or a text, a sound, an overlay or an effect.
pub fn removes_material(before: &Video, after: &Video) -> bool {
    // A new speed rounds the length of its clip down to whole frames.
    let speeds = after.clips.iter().map(|clip| clip.speed_percent);
    let rounding = i64::from(speeds.max().unwrap_or(1)) - 1;
    let left = footage(after);
    let is_cut = footage(before)
        .iter()
        .any(|(media_id, amount)| left.get(media_id).unwrap_or(&0) + rounding < *amount);

    is_cut
        || caption_words(after) < caption_words(before)
        || is_any_gone(&before.titles, &after.titles, |title| title.title_id)
        || is_any_gone(&before.music, &after.music, |music| music.music_id)
        || is_any_gone(&before.overlays, &after.overlays, |it| it.overlay_id)
        || is_any_gone(&before.effects, &after.effects, |layer| layer.effect_id)
}

/// How much of each source the main track plays. A split, a move and a new speed keep it.
fn footage(video: &Video) -> HashMap<MediaId, i64> {
    let mut amounts: HashMap<MediaId, i64> = HashMap::new();
    for clip in &video.clips {
        *amounts.entry(clip.media_id).or_default() += clip.duration * i64::from(clip.speed_percent);
    }
    amounts
}

fn caption_words(video: &Video) -> usize {
    let captions = video.captions.iter();
    captions
        .map(|caption| caption.text.split_whitespace().count())
        .sum()
}

fn is_any_gone<T, Id: Eq + Hash>(before: &[T], after: &[T], id: impl Fn(&T) -> Id) -> bool {
    let kept: HashSet<Id> = after.iter().map(&id).collect();
    before.iter().any(|item| !kept.contains(&id(item)))
}
