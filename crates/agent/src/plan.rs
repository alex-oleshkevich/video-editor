//! A plan the person agrees to before a big edit.

use anyhow::{Result, ensure};
use editor_core::MediaId;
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
            "a step is a short line of text"
        );
        ensure!(
            self.estimated_cost.unwrap_or(0) <= MAX_STATED_CENTS,
            "the cost is out of range"
        );

        Ok(())
    }
}

/// How far the agent has changed the video for one message.
#[derive(Clone, Copy, Debug, Default)]
pub struct Changes {
    pub length_at_start: i64,
    pub clips_added: u32,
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
