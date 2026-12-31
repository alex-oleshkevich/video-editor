//! The agent at work: the bar above the input, the pause card and what a stop leaves.

use gpui::{
    App, Context, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::ChatView;
use crate::assistant::{Change, Exchange, Pause, PlanState, StepKind, TurnState, Watching};
use crate::editor::status_bar::{Activity, activity};
use crate::language::{Language, tr};
use crate::parts::{
    BUTTON_SIZE, clock_text, icon, plain_button, primary_button, raised_button, spinner,
};
use crate::projects::plural;
use crate::theme;

const MICROS_PER_SECOND: i64 = 1_000_000;

/// What the run bar and the status bar say about the work now.
pub(in crate::editor) struct Work {
    pub text: &'static str,
    pub seconds: Option<u64>,
    pub waits: bool,
}

/// The place above the input and under a row of a reply.
fn card() -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(12.0))
        .rounded(px(12.0))
        .bg(theme::surface())
}

fn title(text: &'static str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text)
}

fn buttons() -> Div {
    div().mt(px(8.0)).flex().flex_wrap().gap(px(8.0))
}

fn second_button(id: impl Into<ElementId>, label: &'static str) -> Stateful<Div> {
    raised_button(id, label).px(px(12.0))
}

pub(in crate::editor) fn stop_button(id: &'static str, height: Pixels) -> Stateful<Div> {
    let label = tr("Stop", "Остановить");

    plain_button(id, label)
        .h(height)
        .px(px(8.0))
        .gap(px(6.0))
        .bg(theme::raised())
        .hover(|style| style.bg(theme::track()))
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().size(px(8.0)).rounded(px(2.0)).bg(theme::text()))
        .child(label)
}

impl ChatView {
    pub(in crate::editor) fn work(&self, cx: &App) -> Option<Work> {
        let assistant = self.assistant.read(cx);
        if !assistant.is_busy() {
            return self.first.is_some().then(|| Work {
                text: tr("Copying files", "Копирует файлы"),
                seconds: None,
                waits: false,
            });
        }
        let exchange = assistant.exchanges.last()?;
        let session = self.session.read(cx);
        let is_stopping = exchange.state == TurnState::Cancelling;
        let waits = !is_stopping
            && matches!(
                activity(assistant, session.folder(), cx),
                Some(Activity::Waiting)
            );
        let is_watching = matches!(
            exchange.watching,
            Some(Watching::Preparing | Watching::Looking(_))
        ) || exchange.steps.iter().any(|step| {
            step.running > 0
                && !step.is_cut
                && matches!(
                    step.kind,
                    StepKind::Frames | StepKind::Media | StepKind::Search
                )
        });

        let text = if is_stopping {
            tr("Stopping", "Останавливаю")
        } else if waits {
            tr("Waiting for you", "Ждёт вас")
        } else if exchange.has_changed(session) {
            let length_before = session
                .editor()
                .length_before_reply(exchange.video_id, exchange.message_id());
            if length_before == 0 {
                tr("Assembling the video", "Собирает ролик")
            } else {
                tr("Editing the video", "Меняет ролик")
            }
        } else if is_watching {
            tr("Watching the footage", "Смотрит видео")
        } else if exchange.is_slow {
            tr("Still waiting for an answer", "Всё ещё ждёт ответа")
        } else {
            tr("Thinking", "Думает")
        };

        Some(Work {
            text,
            seconds: Some(exchange.worked_seconds),
            waits,
        })
    }

    /// Above the input: the card of a pause, else the bar of the work that goes on.
    pub(super) fn docked(&self, cx: &Context<Self>) -> Option<Div> {
        if let Some(exchange) = self.assistant.read(cx).paused() {
            return Some(self.pause_card(exchange, cx).mt(px(16.0)));
        }
        let work = self.work(cx)?;
        let mark = if work.waits {
            icon("warning", px(16.0), theme::text()).into_any_element()
        } else {
            spinner("run-bar").into_any_element()
        };
        let time = work.seconds.map(|seconds| {
            div()
                .flex_none()
                .text_color(theme::muted())
                .child(clock_text(seconds as i64))
        });

        Some(
            card()
                .mt(px(16.0))
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(mark)
                .child(title(work.text).flex_1().min_w_0().truncate())
                .children(time)
                .child(
                    stop_button("run-stop", BUTTON_SIZE)
                        .on_click(cx.listener(|chat, _, window, cx| chat.stop(window, cx))),
                ),
        )
    }

    fn pause_card(&self, exchange: &Exchange, cx: &Context<Self>) -> Div {
        // A deleted video has nothing to go on with.
        let can_go_on = self
            .session
            .read(cx)
            .project()
            .video(exchange.video_id)
            .is_some();
        let go_on = can_go_on.then(|| {
            primary_button("pause-go-on", tr("Continue", "Продолжить"))
                .on_click(cx.listener(|chat, _, window, cx| chat.go_on(window, cx)))
        });
        let leave = second_button("pause-leave", tr("I'll go on myself", "Дальше сам")).on_click(
            cx.listener(|chat, _, _, cx| {
                chat.assistant
                    .update(cx, |assistant, cx| assistant.leave_paused(cx));
            }),
        );

        card()
            .child(title(tr("The agent will wait", "Агент подождёт")))
            .child(div().text_color(theme::muted()).child(tr(
                "It will go on from your version and keep your edits.",
                "Продолжит с вашей версии, правки не перепишет.",
            )))
            .child(buttons().children(go_on).child(leave))
    }

    fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.returning = None;
        self.scroll.scroll_to_bottom();
        self.assistant
            .update(cx, |assistant, cx| assistant.go_on(window, cx));
    }

    /// In place of the reply's end when it was stopped. None when the card asks, or when the
    /// changes were put back and their row says so.
    pub(super) fn stopped_row(
        &self,
        index: usize,
        exchange: &Exchange,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if exchange.state != TurnState::Cancelled {
            return None;
        }
        let assistant = self.assistant.read(cx);
        let can_act = index + 1 == assistant.exchanges.len() && !exchange.is_restored;
        if can_act && exchange.pause == Some(Pause::Asked) {
            return None;
        }
        let session = self.session.read(cx);
        let change = assistant.change(exchange, session);
        if change.is_some_and(|change| change.is_undone && !change.is_applied) {
            return None;
        }

        let video = session.video();
        let clips = video.clips.len() as u64;
        let text: SharedString = if can_act && session.video_id() == exchange.video_id && clips > 0
        {
            let micros = video.frame_rate.frames_to_micros(video.duration());
            let length = clock_text(micros / MICROS_PER_SECOND);
            match Language::current() {
                Language::English => {
                    let unit = if clips == 1 { "clip" } else { "clips" };
                    format!("Stopped. {clips} {unit} on the timeline, {length}.")
                }
                Language::Russian => {
                    let unit = plural(clips, ["клип", "клипа", "клипов"]);
                    format!("Остановлено. На таймлайне {clips} {unit}, {length}.")
                }
            }
            .into()
        } else {
            tr("Stopped", "Остановлено").into()
        };
        let row = div().mt(px(20.0)).child(text);
        if !can_act {
            return Some(row.text_color(theme::muted()));
        }

        // A plan on the screen is answered with its own buttons.
        let has_plan = exchange
            .plan
            .as_ref()
            .is_some_and(|plan| plan.state == PlanState::Shown);
        let has_video = session.project().video(exchange.video_id).is_some();
        let go_on = (has_video && !has_plan).then(|| {
            primary_button(("go-on", index), tr("Continue", "Продолжить"))
                .on_click(cx.listener(|chat, _, window, cx| chat.go_on(window, cx)))
        });
        let put_back = change.filter(|change| change.is_applied).map(|change| {
            second_button(("put-back", index), tr("Put it back", "Вернуть как было")).on_click(
                cx.listener(move |chat, _, window, cx| {
                    chat.ask_to_return(index, change, window, cx);
                }),
            )
        });

        Some(row.child(buttons().children(go_on).children(put_back)))
    }

    /// Returns at once when nothing came after the reply, else asks first.
    pub(super) fn ask_to_return(
        &mut self,
        index: usize,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if change.by_person + change.by_agent == 0 {
            self.assistant.update(cx, |assistant, cx| {
                assistant.undo(index, change, window, cx);
            });
        } else {
            self.returning = Some(index);
            cx.notify();
        }
    }

    /// The card goes when there is nothing left that it would ask about.
    pub(super) fn forget_return(&mut self, cx: &App) {
        let Some(index) = self.returning else {
            return;
        };
        let assistant = self.assistant.read(cx);
        let change = assistant
            .exchanges
            .get(index)
            .and_then(|exchange| assistant.change(exchange, self.session.read(cx)));
        if !change.is_some_and(|change| change.is_applied && change.by_person + change.by_agent > 0)
        {
            self.returning = None;
        }
    }

    pub(super) fn return_card(
        &self,
        index: usize,
        exchange: &Exchange,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if self.returning != Some(index) {
            return None;
        }
        let change = self
            .assistant
            .read(cx)
            .change(exchange, self.session.read(cx))?;
        let more = (change.by_person + change.by_agent) as u64;
        let is_only_mine = change.by_agent == 0;
        let after = match Language::current() {
            Language::English if is_only_mine => {
                let unit = if more == 1 { "edit" } else { "edits" };
                format!("You made {more} {unit} after it.")
            }
            Language::English if more == 1 => "There is 1 change after it.".to_owned(),
            Language::English => format!("There are {more} changes after it."),
            Language::Russian if is_only_mine => {
                let unit = plural(more, ["правку", "правки", "правок"]);
                format!("После него вы сделали {more} {unit}.")
            }
            Language::Russian => {
                let unit = plural(more, ["изменение", "изменения", "изменений"]);
                format!("После него есть {more} {unit}.")
            }
        };
        let history = tr(
            "The current version stays in History.",
            "Нынешняя версия останется в истории.",
        );
        let put_back = primary_button(("return", index), tr("Put it back", "Вернуть")).on_click(
            cx.listener(move |chat, _, window, cx| {
                chat.returning = None;
                chat.assistant.update(cx, |assistant, cx| {
                    assistant.undo(index, change, window, cx);
                });
            }),
        );
        let keep = second_button(("keep", index), tr("Keep", "Оставить")).on_click(cx.listener(
            |chat, _, _, cx| {
                chat.returning = None;
                cx.notify();
            },
        ));

        Some(
            card()
                .mt(px(8.0))
                .child(title(tr(
                    "Put the video back to before this reply?",
                    "Вернуть ролик до этого ответа?",
                )))
                .child(
                    div()
                        .text_color(theme::muted())
                        .child(format!("{after} {history}")),
                )
                .child(buttons().child(put_back).child(keep)),
        )
    }
}
