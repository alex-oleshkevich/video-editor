use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use editor_agent::{
    ApiError, Confirmation, LedgerError, Submission, Thoroughness, TranscribeRequest, Work,
    dollars, in_background, off_runtime,
};
use editor_core::MessageId;
use editor_engine::{HeardSpeech, RecordFailure, Recording};
use gpui::{
    AppContext, Context, Div, InteractiveElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px,
};

use super::{ChatView, choice, open_models_label, price_up};
use crate::account;
use crate::creation::{Prepared, Problem, prepare};
use crate::editor::created::problem_text;
use crate::editor::voice_tab::failure_text as microphone_text;
use crate::language::tr;
use crate::parts::{icon, plain_button, spinner};
use crate::settings::{Page, Settings};
use crate::theme;

const LOOK_AGAIN: Duration = Duration::from_millis(200);

pub(super) enum Dictation {
    Idle,
    /// The task stops the recording that ended by itself.
    Listening(Recording<Option<HeardSpeech>>, Task<()>),
    Recognizing,
    Unheard,
    NoMicrophone(RecordFailure),
    /// The speech waits, so that nobody has to say it again.
    Unread(Failure, Arc<HeardSpeech>),
}

pub(super) enum Failure {
    /// Above the price from which the app asks.
    Dear(i64),
    OverLimit {
        price: i64,
        left: i64,
    },
    Problem(Problem),
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl From<LedgerError> for Failure {
    fn from(error: LedgerError) -> Self {
        match error {
            LedgerError::NeedsConfirmation {
                estimate_micro_dollars,
                ..
            } => Self::Dear(estimate_micro_dollars),
            LedgerError::OverLimit {
                left_micro_dollars,
                estimate_micro_dollars,
                ..
            } => Self::OverLimit {
                price: estimate_micro_dollars,
                left: left_micro_dollars,
            },
            LedgerError::NoPrice => Problem::NoPrice.into(),
            LedgerError::UnconfirmedPayment => Problem::UnconfirmedPayment.into(),
            _ => Problem::NoBudget.into(),
        }
    }
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::Budget(error) => error.into(),
            error => Problem::from(error).into(),
        }
    }
}

/// `confirmed` is the price the person pressed.
async fn transcribe(
    speech: Arc<HeardSpeech>,
    project_id: String,
    chosen: BTreeMap<String, String>,
    confirmed: Option<i64>,
) -> Result<String, Failure> {
    let (Prepared { client, ledger }, catalog) = off_runtime(|| {
        let prepared = prepare()?;
        // A list saved by an older build holds no price of speech.
        let catalog = account::catalog(&prepared.client)
            .filter(|catalog| catalog.for_work(Work::Transcribe).next().is_some())
            .or_else(|| account::fetch_catalog(&prepared.client).ok())
            .ok_or(Problem::Offline)?;
        Ok::<_, Problem>((prepared, catalog))
    })?;
    let model = account::model_for(&catalog, &chosen, Work::Transcribe, Thoroughness::Normal)
        .ok_or(Problem::NoPrice)?;

    let task_id = MessageId::new().to_string();
    let mut yes = confirmed.map(|price| Confirmation::given_by_the_person(&task_id, price));
    let request = TranscribeRequest {
        wav: &speech.wav,
        seconds: speech.seconds,
    };
    let reserved = ledger.reserve_for(&task_id, &project_id, model, request, yes.as_mut())?;
    let checked = reserved.checked(Submission::default(), catalog.fetched_at);

    Ok(client.transcribe(checked).await?)
}

impl ChatView {
    fn dictate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match std::mem::replace(&mut self.dictation, Dictation::Recognizing) {
            Dictation::Listening(recording, _) => self.finish_listening(recording, window, cx),
            Dictation::Recognizing => {}
            _ => self.listen(window, cx),
        }
        cx.notify();
    }

    fn listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(recording) = Recording::start_speech() else {
            self.dictation = Dictation::NoMicrophone(RecordFailure::Refused);
            return;
        };
        let watch = cx.spawn_in(window, async move |chat, cx| {
            loop {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let is_going = chat.update_in(cx, |chat, window, cx| {
                    let Dictation::Listening(recording, _) = &chat.dictation else {
                        return false;
                    };
                    let is_over = recording.is_over();
                    // The create form hides the button: nobody would see the microphone is on.
                    let is_hidden = chat.create.read(cx).making().is_some();
                    if is_hidden {
                        chat.drop_dictation();
                    } else if is_over {
                        chat.dictate(window, cx);
                    }
                    !is_over && !is_hidden
                });
                if !matches!(is_going, Ok(true)) {
                    return;
                }
            }
        });
        self.dictation = Dictation::Listening(recording, watch);
    }

    fn finish_listening(
        &mut self,
        recording: Recording<Option<HeardSpeech>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let finished = cx.background_spawn(async move { recording.finish() });
        cx.spawn_in(window, async move |chat, cx| {
            let finished = finished.await;
            let _ = chat.update_in(cx, |chat, window, cx| {
                match finished {
                    Ok(Some(speech)) => chat.recognize(Arc::new(speech), None, window, cx),
                    Ok(None) => chat.dictation = Dictation::Unheard,
                    Err(failure) => chat.dictation = Dictation::NoMicrophone(failure),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn recognize(
        &mut self,
        speech: Arc<HeardSpeech>,
        confirmed: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dictation = Dictation::Recognizing;
        let project_id = self.session.read(cx).project().project_id.to_string();
        let chosen = cx.global::<Settings>().models.clone();
        let answer = in_background(transcribe(speech.clone(), project_id, chosen, confirmed));
        cx.spawn_in(window, async move |chat, cx| {
            let answer = answer.await.unwrap_or(Err(Problem::Refused.into()));
            let _ = chat.update_in(cx, |chat, window, cx| {
                chat.dictation = match answer {
                    Ok(text) if text.is_empty() => Dictation::Unheard,
                    Ok(text) => {
                        chat.append(&text, window, cx);
                        Dictation::Idle
                    }
                    Err(failure) => Dictation::Unread(failure, speech),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// After what is typed there, which stays.
    fn append(&mut self, heard: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut text = self.message.read(cx).value().to_string();
        if !text.is_empty() && !text.ends_with(char::is_whitespace) {
            text.push(' ');
        }
        text.push_str(heard);
        self.message
            .update(cx, |message, cx| message.set_value(text, window, cx));
    }

    /// `false` when there was nothing to drop. What is already being paid for goes on.
    pub(super) fn drop_dictation(&mut self) -> bool {
        if matches!(self.dictation, Dictation::Idle | Dictation::Recognizing) {
            return false;
        }
        self.dictation = Dictation::Idle;

        true
    }

    pub(super) fn dictation_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        let is_listening = matches!(self.dictation, Dictation::Listening(..));
        let (label, mark) = if is_listening {
            (tr("Stop recording", "Остановить запись"), theme::accent())
        } else {
            (tr("Dictate", "Надиктовать"), theme::muted())
        };

        plain_button("dictate", label)
            .size(px(28.0))
            .justify_center()
            .rounded(px(14.0))
            .when(is_listening, |button| button.bg(theme::track()))
            .hover(|style| style.bg(theme::track()))
            .on_click(cx.listener(|chat, _, window, cx| {
                // The press took the focus: the next letters would edit the video.
                chat.message
                    .update(cx, |message, cx| message.focus(window, cx));
                chat.dictate(window, cx);
            }))
            .child(icon("mic", px(16.0), mark))
    }

    pub(super) fn dictation_status(&self, cx: &Context<Self>) -> Option<Div> {
        let warning = || icon("warning", px(16.0), theme::text());
        let row = div().px(px(8.0)).pt(px(8.0)).flex().gap(px(8.0));

        let status = match &self.dictation {
            Dictation::Idle => return None,
            Dictation::Listening(..) => row
                .child(icon("mic", px(16.0), theme::accent()))
                .child(tr("Recording", "Идёт запись")),
            Dictation::Recognizing => row
                .child(spinner("recognizing"))
                .child(tr("Recognizing speech", "Распознаю речь")),
            Dictation::Unheard => row
                .child(warning())
                .child(div().flex_1().min_w_0().child(tr(
                    "Nothing was heard. Check the microphone and say it again",
                    "Ничего не слышно. Проверьте микрофон и скажите ещё раз",
                ))),
            Dictation::NoMicrophone(failure) => row
                .child(warning())
                .child(div().flex_1().min_w_0().child(microphone_text(*failure))),
            Dictation::Unread(failure, speech) => row.child(warning()).child(
                div().flex_1().min_w_0().child(failure_text(failure)).child(
                    div()
                        .mt(px(8.0))
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(self.retry_button(failure, speech, cx))
                        .children(self.dictation_settings_button(failure)),
                ),
            ),
        };

        Some(status)
    }

    fn retry_button(
        &self,
        failure: &Failure,
        speech: &Arc<HeardSpeech>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let (label, confirmed) = match failure {
            Failure::Dear(price) => {
                let label = tr("Recognize for", "Распознать за");
                (format!("{label} {}", price_up(*price)), Some(*price))
            }
            _ => (tr("Retry", "Повторить").to_owned(), None),
        };
        let speech = speech.clone();

        choice("dictation-retry", label.clone())
            .on_click(cx.listener(move |chat, _, window, cx| {
                chat.recognize(speech.clone(), confirmed, window, cx);
            }))
            .child(label)
    }

    fn dictation_settings_button(&self, failure: &Failure) -> Option<Stateful<Div>> {
        let (label, page) = match failure {
            Failure::Problem(Problem::NoKey | Problem::KeyRefused) => {
                (tr("Open settings", "Открыть настройки"), Page::Agent)
            }
            Failure::Problem(Problem::NoPrice | Problem::Refused) => {
                (open_models_label(), Page::Models)
            }
            _ => return None,
        };
        let workspace = self.workspace.clone();

        Some(
            choice("dictation-settings", label)
                .on_click(move |_, window, cx| {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.show_settings_page(page, window, cx);
                    });
                })
                .child(label),
        )
    }
}

fn failure_text(failure: &Failure) -> String {
    match failure {
        Failure::Dear(_) => tr(
            "This recording costs more than your limit for asking",
            "Эта запись дороже порога, выше которого приложение спрашивает",
        )
        .to_owned(),
        Failure::OverLimit { price, left } => format!(
            "{} {}, {} {}",
            tr("Recognition costs up to", "Распознавание стоит до"),
            price_up(*price),
            tr("the budget has left", "в бюджете осталось"),
            dollars(*left)
        ),
        Failure::Problem(Problem::Refused) => tr(
            "The speech model did not answer. Retry or choose another model",
            "Модель распознавания не ответила. Повторите или выберите другую модель",
        )
        .to_owned(),
        Failure::Problem(problem) => problem_text(*problem).to_owned(),
    }
}
