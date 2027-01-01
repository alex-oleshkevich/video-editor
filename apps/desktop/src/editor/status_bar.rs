use std::path::Path;

use editor_agent::dollars;
use gpui::{
    Action, AnyElement, App, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, accesskit::Toggled, div, prelude::*,
    px,
};
use gpui_component::tooltip::Tooltip;

use super::chat::{ChatView, stop_button};
use super::commands::{AGENT_KEYS, MATERIALS_KEYS, PROPERTIES_KEYS, TIMELINE_KEYS, shown_keys};
use super::{ToggleAgent, ToggleMaterials, ToggleProperties, ToggleTimeline, is_timeline_shown};
use crate::agent_layer::Turn;
use crate::assistant::{Assistant, Problem, TurnState, Watching};
use crate::creation::{self, Job};
use crate::language::{spent_dollars, tr};
use crate::parts::{clock_text, icon, plain_button, spinner};
use crate::session::Session;
use crate::settings::{AgentKind, Settings};
use crate::theme;

const BUTTON_HEIGHT: f32 = 22.0;

/// The buttons that turn each area of the window on and off.
pub struct StatusBar {
    session: Entity<Session>,
    chat: Entity<ChatView>,
    assistant: Entity<Assistant>,
    _changed: [Subscription; 5],
}

#[derive(Clone, Copy)]
pub(super) enum Activity {
    Working,
    Waiting,
}

pub(super) fn activity(assistant: &Assistant, folder: &Path, cx: &App) -> Option<Activity> {
    let is_waiting = assistant.exchanges.last().is_some_and(|exchange| {
        let asks_money = matches!(
            exchange.problem,
            Some(Problem::Ask { .. } | Problem::OverLimit { .. } | Problem::CostIncreased { .. })
        );
        asks_money
            || assistant.paused().is_some()
            || !exchange.permissions.is_empty()
            || creation::jobs(cx)
                .read(cx)
                .of_task(folder, &exchange.task_id())
                .any(Job::asks)
            || (exchange.is_busy()
                && matches!(
                    exchange.watching,
                    Some(Watching::Offered(_) | Watching::Short { .. })
                ))
    });

    if is_waiting {
        Some(Activity::Waiting)
    } else {
        assistant.is_busy().then_some(Activity::Working)
    }
}

/// How far the newest turn is, for what is drawn of the agent over the editor.
pub(super) fn turn(assistant: &Assistant, folder: &Path, cx: &App) -> Turn {
    match (activity(assistant, folder, cx), assistant.exchanges.last()) {
        (Some(Activity::Working), _) => Turn::Working,
        (Some(Activity::Waiting), _) => Turn::Halted,
        (None, Some(exchange)) if exchange.state == TurnState::Done => {
            Turn::Done(exchange.message_id())
        }
        (None, Some(_)) => Turn::Halted,
        (None, None) => Turn::Idle,
    }
}

/// What the last task and the whole project cost so far, each with its limit.
fn spent_text(assistant: &Assistant, agent_kind: AgentKind) -> Option<String> {
    let task = assistant
        .exchanges
        .last()
        .filter(|task| !task.is_restored)
        .filter(|task| agent_kind == AgentKind::BuiltIn && task.agent == AgentKind::BuiltIn);
    let of_limit = |sum: i64, limit: Option<i64>| {
        let limit = limit.map(|limit| {
            let limit = dollars(limit);
            format!(" {} {}", tr("of", "из"), limit.trim_end_matches(".00"))
        });
        spent_dollars(sum) + &limit.unwrap_or_default()
    };
    // Each sum is named: the last request alone reads as all that was spent.
    let request = task
        .filter(|task| task.spent_micro_dollars > 0)
        .map(|task| {
            let sum = of_limit(task.spent_micro_dollars, assistant.task_limit);
            format!("{} {sum}", tr("request", "запрос"))
        });
    if request.is_none() && assistant.is_on_subscription() {
        return Some(tr("On your subscription", "По подписке").to_owned());
    }
    let project = assistant
        .project_spending
        .filter(|&(sum, _)| sum > 0)
        .map(|(sum, limit)| format!("{} {}", tr("project", "проект"), of_limit(sum, limit)));
    let sums: Vec<String> = [request, project].into_iter().flatten().collect();

    (!sums.is_empty()).then(|| format!("{} {}", tr("Spent:", "Потрачено:"), sums.join(" · ")))
}

impl StatusBar {
    pub fn new(session: Entity<Session>, chat: Entity<ChatView>, cx: &mut Context<Self>) -> Self {
        let assistant = chat.read(cx).assistant().clone();
        Self {
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.observe(&assistant, |_, _, cx| cx.notify()),
                // The first request waits in the chat alone, before the assistant knows of it.
                cx.observe(&chat, |_, _, cx| cx.notify()),
                cx.observe(&creation::jobs(cx), |_, _, cx| cx.notify()),
                cx.observe_global::<Settings>(|_, cx| cx.notify()),
            ],
            session,
            chat,
            assistant,
        }
    }
}

fn toggle(
    mark: AnyElement,
    name: &'static str,
    is_on: bool,
    keys: &'static [&'static str],
    action: impl Action,
) -> impl IntoElement {
    let color = if is_on { theme::text() } else { theme::muted() };

    plain_button(name, name)
        .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
        .h(px(BUTTON_HEIGHT))
        .px(px(8.0))
        .gap(px(6.0))
        .rounded(px(5.0))
        .text_color(color)
        .when(is_on, |button| button.bg(theme::raised()))
        .hover(|style| style.bg(theme::raised()))
        .tooltip(move |window, cx| {
            let keys = shown_keys(keys, cx);
            Tooltip::new(format!("{name}  {keys}")).build(window, cx)
        })
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        .child(mark)
        .child(name)
}

impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let left = self.session.read(cx).left();
        let settings = cx.global::<Settings>();
        let has_timeline = is_timeline_shown(cx);
        let has_agent = !settings.is_agent_hidden;
        let mark = |name: &str, is_on: bool| {
            let color = if is_on { theme::text() } else { theme::muted() };
            icon(name, px(14.0), color).into_any_element()
        };
        let folder = self.session.read(cx).folder();
        let assistant = self.assistant.read(cx);
        let is_payment_unanswered = creation::jobs(cx).read(cx).unanswered.is_some();
        // A shown plan waits for "Build".
        let agent_activity = if is_payment_unanswered || assistant.shown_plan(cx).is_some() {
            Some(Activity::Waiting)
        } else {
            activity(assistant, folder, cx)
        };
        // With the chat open its own bar says this.
        let work = (!has_agent).then(|| self.chat.read(cx).work(cx)).flatten();
        // An order of the person that asks has no other sign while the chat is hidden.
        let project_id = self.session.read(cx).project().project_id.to_string();
        let asks_unseen = !has_agent
            && creation::jobs(cx).read(cx).list.iter().any(|job| {
                job.folder == folder
                    && job.belongs_to(&project_id)
                    && !job.is_asked_by_agent()
                    && job.asks()
            });
        let (agent_mark, agent_name) = match agent_activity {
            _ if asks_unseen => (
                mark("warning", true),
                tr("Waiting for your answer", "Жду вашего ответа"),
            ),
            Some(Activity::Working) if work.is_none() => (
                spinner("agent-works").into_any_element(),
                tr("Agent", "Агент"),
            ),
            Some(Activity::Waiting) => (
                mark("warning", true),
                tr("Agent is waiting for you", "Агент ждёт вас"),
            ),
            Some(Activity::Working) | None => (mark("chat", has_agent), tr("Agent", "Агент")),
        };
        let work = work.map(|work| {
            let said = (!work.waits).then(|| {
                let time = work.seconds.map_or_else(String::new, |seconds| {
                    format!(", {}", clock_text(seconds as i64))
                });
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(spinner("status-work"))
                    .child(format!("{}{time}", work.text))
            });
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .mr(px(8.0))
                .children(said)
                .child(
                    stop_button("status-stop", px(BUTTON_HEIGHT)).on_click(cx.listener(
                        |bar, _, window, cx| {
                            bar.chat.update(cx, |chat, cx| chat.stop(window, cx));
                        },
                    )),
                )
        });

        let money = spent_text(self.assistant.read(cx), settings.agent.kind());

        div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(2.0))
            .px(px(8.0))
            .border_t_1()
            .border_color(theme::line())
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .child(toggle(
                mark("panel-left", left.has_materials()),
                tr("Materials", "Материалы"),
                left.has_materials(),
                MATERIALS_KEYS,
                ToggleMaterials,
            ))
            .child(toggle(
                mark("sliders", left.has_properties()),
                tr("Properties", "Свойства"),
                left.has_properties(),
                PROPERTIES_KEYS,
                ToggleProperties,
            ))
            .child(toggle(
                mark("panel-bottom", has_timeline),
                tr("Timeline", "Таймлайн"),
                has_timeline,
                TIMELINE_KEYS,
                ToggleTimeline,
            ))
            .child(div().flex_1())
            .children(work)
            .children(money.map(|money| div().mr(px(8.0)).text_color(theme::muted()).child(money)))
            .child(toggle(
                agent_mark,
                agent_name,
                has_agent,
                AGENT_KEYS,
                ToggleAgent,
            ))
    }
}
