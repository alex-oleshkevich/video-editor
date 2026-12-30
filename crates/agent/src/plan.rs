//! A plan the person agrees to before a big edit.

use anyhow::{Result, ensure};
use editor_core::{MediaId, VideoId};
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
    pub length_at_start: i64,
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
    /// `videos` with their length before the agent touched them.
    pub fn new(videos: impl IntoIterator<Item = (VideoId, i64)>) -> Self {
        let start = |(video_id, length_at_start)| {
            let changes = Changes {
                length_at_start,
                clips_added: 0,
            };
            (video_id, changes)
        };

        Self(videos.into_iter().map(start).collect())
    }

    pub fn of(&self, video_id: VideoId) -> Changes {
        let counted = self.0.iter().find(|(counted, _)| *counted == video_id);
        counted.map_or_else(Changes::default, |(_, changes)| *changes)
    }

    pub fn set_start_length(&mut self, video_id: VideoId, length: i64) {
        if let Some((_, changes)) = self.0.iter_mut().find(|(counted, _)| *counted == video_id) {
            changes.length_at_start = length;
        } else {
            self.0.push((
                video_id,
                Changes {
                    length_at_start: length,
                    ..Changes::default()
                },
            ));
        }
    }

    /// A video the agent made during the message starts empty.
    pub fn add_video(&mut self, video_id: VideoId) {
        self.0.push((video_id, Changes::default()));
    }

    pub fn add_clips(&mut self, video_id: VideoId, count: u32) {
        if let Some((_, changes)) = self.0.iter_mut().find(|(counted, _)| *counted == video_id) {
            changes.clips_added = changes.clips_added.saturating_add(count);
        }
    }
}

impl Changes {
    /// Whether the next edit is a big one: clips change their order, more than one is added, or
    /// more than a fifth of the length goes.
    pub fn needs_plan(self, length_after: i64, adds_clip: bool, moves_clip: bool) -> bool {
        moves_clip
            || (adds_clip && self.clips_added > 0)
            || length_after < self.length_at_start - self.length_at_start / 5
    }
}
