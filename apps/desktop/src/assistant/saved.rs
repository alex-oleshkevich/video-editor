use std::sync::atomic::Ordering;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use editor_agent::{ChangesByVideo, Screen, Selected, Thoroughness, saved_steps};
use editor_core::{ChatMessage, ChatPlan, ChatPlanState, ChatTurn, MessageId, write_chat};
use gpui::{AppContext, Context};

use super::{Assistant, Exchange, Plan, PlanState, TurnState};
use crate::settings::AgentKind;

// One write at a time, so that an older chat never lands over a newer one.
static WRITING: Mutex<()> = Mutex::new(());

impl Exchange {
    /// Text to read: nothing runs, and there are no edits of it to undo.
    pub(super) fn restored(saved: ChatMessage, agent: AgentKind) -> Self {
        let plan = saved.plan.map(|plan| Plan {
            steps: saved_steps(plan.steps),
            thoroughness: Thoroughness::Normal,
            prices: [None; 3],
            state: match plan.state {
                ChatPlanState::Waiting => PlanState::Shown,
                ChatPlanState::Agreed => PlanState::Agreed,
                ChatPlanState::Declined => PlanState::Declined,
            },
        });
        let message_id = MessageId::new();

        Self {
            message_id,
            task_id: message_id.to_string(),
            creations: Vec::new(),
            creation_quotes: Vec::new(),
            outside_cost: 0,
            video_id: saved.video_id,
            agent,
            answered_by: None,
            question: saved.question.into(),
            unseen: None,
            request: String::new(),
            thoroughness: None,
            started_at: Instant::now(),
            worked_seconds: 0,
            pause: None,
            is_stale: false,
            run: 0,
            reply: saved.reply,
            steps: Vec::new(),
            shown_failures: 0,
            permissions: Vec::new(),
            refused: None,
            skips_questions: None,
            turned_down: Vec::new(),
            turned_down_count: 0,
            state: match saved.turn {
                ChatTurn::Stopped => TurnState::Cancelled,
                ChatTurn::Done => TurnState::Done,
                ChatTurn::Failed => TurnState::Failed,
            },
            problem: None,
            spent_micro_dollars: 0,
            spent_read: None,
            cost_before: 0,
            edited: Vec::new(),
            has_undone: false,
            is_writing: false,
            is_slow: false,
            watching: None,
            watch_reply_len: 0,
            plan,
            suggestions: Vec::new(),
            shots: Vec::new(),
            export_notices: Vec::new(),
            review: None,
            changes: ChangesByVideo::default(),
            plan_waits: false,
            is_agreed: false,
            is_restored: true,
            yes: None,
            is_answer: false,
            is_on_cheaper_model: false,
            screen: Screen {
                selected: Selected::Items(Vec::new()),
                playhead: 0,
                left_panel: None,
                chosen_media_id: None,
                previewed: None,
                open: None,
            },
        }
    }

    fn saved(&self) -> ChatMessage {
        ChatMessage {
            video_id: self.video_id,
            question: self.question.to_string(),
            reply: self.reply.clone(),
            turn: match self.state {
                TurnState::Running | TurnState::Cancelling | TurnState::Cancelled => {
                    ChatTurn::Stopped
                }
                TurnState::Done => ChatTurn::Done,
                TurnState::Failed | TurnState::Stopped(_) => ChatTurn::Failed,
            },
            plan: self.plan.as_ref().map(|plan| ChatPlan {
                steps: plan.steps.iter().map(|step| step.text.clone()).collect(),
                state: match plan.state {
                    PlanState::Shown => ChatPlanState::Waiting,
                    PlanState::Agreed => ChatPlanState::Agreed,
                    PlanState::Declined => ChatPlanState::Declined,
                },
            }),
        }
    }
}

impl Assistant {
    pub(super) fn turns(&self) -> Vec<(TurnState, Option<PlanState>)> {
        self.exchanges
            .iter()
            .map(|exchange| {
                let plan = exchange.plan.as_ref().map(|plan| plan.state);
                (exchange.state, plan)
            })
            .collect()
    }

    /// The chat for an agent that starts now. A new message is not in it; one that goes on is,
    /// with what was answered before the stop.
    pub(super) fn earlier_chat(&self) -> Vec<ChatMessage> {
        self.exchanges
            .iter()
            .enumerate()
            .filter(|(index, exchange)| index + 1 < self.exchanges.len() || exchange.run > 0)
            .map(|(_, exchange)| exchange.saved())
            .collect()
    }

    /// Writes the chat when a turn starts or ends or a plan is answered, not on every token.
    pub(super) fn save_chat(&mut self, cx: &mut Context<Self>) {
        let turns = self.turns();
        if turns == self.saved_turns {
            return;
        }
        self.saved_turns = turns;
        let messages: Vec<ChatMessage> = self.exchanges.iter().map(Exchange::saved).collect();
        let folder = self.session.read(cx).folder().to_owned();
        let newest = self.chat_revision.clone();
        let revision = newest.fetch_add(1, Ordering::SeqCst) + 1;

        cx.background_spawn(async move {
            let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
            if newest.load(Ordering::SeqCst) != revision {
                return;
            }
            // Without a word to the person: a full or read-only disk already shows on the project.
            if let Err(error) = write_chat(&folder, &messages) {
                tracing::warn!(%error, "cannot save the chat");
            }
        })
        .detach();
    }
}
