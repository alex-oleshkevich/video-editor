use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use editor_agent::{
    ApiError, AudioReceiver, CancelReceiver, CancelSender, Confirmation, Dictated, LedgerError,
    Submission, Thoroughness, TranscribeRequest, Work, audio_channel, cancel_channel, dollars,
    in_background, off_runtime,
};
use editor_core::MessageId;
use editor_engine::{MAX_SPEECH_SECONDS, RecordFailure, Recording};
use gpui::{
    Context, Div, HighlightStyle, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::input::TextDecoration;

use super::{ChatView, choice, open_models_label, price_up};
use crate::account;
use crate::creation::{Prepared, Problem, prepare};
use crate::editor::created::problem_text;
use crate::editor::voice_tab::failure_text as microphone_text;
use crate::language::tr;
use crate::parts::{icon, plain_button, spinner};
use crate::settings::{Page, Settings};
use crate::theme;

// The connection outlives the microphone: a session dearer than its hold would stop all paid calls.
const HELD_SECONDS: u32 = MAX_SPEECH_SECONDS + 15;
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// The height of each bar of the level indicator at full level.
const LEVEL_BARS: [f32; 6] = [5.0, 9.0, 14.0, 8.0, 12.0, 6.0];
const LEVEL_BAR_WIDTH: f32 = 2.0;
/// Speech peaks far below full scale.
const LEVEL_GAIN: f32 = 4.0;
const STOP_MARK: f32 = 8.0;

pub(super) enum Dictation {
    Idle,
    Listening(Live, Recording),
    /// Stopped: the last words are on the way.
    Finishing(Live),
    Unheard,
    NoMicrophone(RecordFailure),
    Failed(Failure),
}

impl Dictation {
    fn live(&mut self) -> Option<&mut Live> {
        match self {
            Self::Listening(live, _) | Self::Finishing(live) => Some(live),
            _ => None,
        }
    }
}

/// A session whose words go into the input.
pub(super) struct Live {
    heard: Arc<Mutex<Dictated>>,
    /// The dictated end of the input, as it was last written.
    written: String,
    started: Instant,
    _watch: Task<()>,
    _cancel: CancelSender,
}

pub(super) enum Failure {
    /// Above the price from which the app asks.
    Dear(i64),
    OverLimit {
        price: i64,
        left: i64,
    },
    /// The connection broke after it was made.
    Lost,
    /// The key has no access to live speech.
    NoAccess,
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
            ApiError::Disconnected => Self::Lost,
            ApiError::NoLiveAccess => Self::NoAccess,
            error => Problem::from(error).into(),
        }
    }
}

/// `confirmed` is the price the person pressed.
async fn dictate(
    audio: AudioReceiver,
    cancelled: CancelReceiver,
    heard: Arc<Mutex<Dictated>>,
    project_id: String,
    chosen: BTreeMap<String, String>,
    confirmed: Option<i64>,
) -> Result<(), Failure> {
    let (Prepared { client, ledger }, catalog) = off_runtime(|| {
        let prepared = prepare()?;
        // A list saved by an older build holds no live speech model.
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
        seconds: HELD_SECONDS,
    };
    let reserved = ledger
        .after_sounds(|| ledger.reserve_for(&task_id, &project_id, model, request, yes.as_mut()))
        .await?;
    let checked = reserved.checked(Submission::default(), catalog.fetched_at);
    let on_heard = move |new: &Dictated| {
        *heard.lock().unwrap_or_else(PoisonError::into_inner) = new.clone();
    };

    Ok(client.dictate(checked, audio, cancelled, on_heard).await?)
}

fn words(heard: &Mutex<Dictated>) -> Dictated {
    heard.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

impl ChatView {
    pub(super) fn is_dictating(&self) -> bool {
        matches!(
            self.dictation,
            Dictation::Listening(..) | Dictation::Finishing(_)
        )
    }

    fn listen(&mut self, confirmed: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        let (sender, audio) = audio_channel();
        let recording = Recording::start_speech(move |piece| {
            let _ = sender.send(piece);
        });
        let Ok(recording) = recording else {
            self.dictation = Dictation::NoMicrophone(RecordFailure::Refused);
            cx.notify();
            return;
        };
        let heard = Arc::<Mutex<Dictated>>::default();
        let project_id = self.session.read(cx).project().project_id.to_string();
        let chosen = cx.global::<Settings>().models.clone();
        let (cancel, cancelled) = cancel_channel();
        let session = in_background(dictate(
            audio,
            cancelled,
            heard.clone(),
            project_id,
            chosen,
            confirmed,
        ));
        let ours = heard.clone();
        // Detached: a session that is left behind still ends and is settled.
        cx.spawn_in(window, async move |chat, cx| {
            let answer = session.await.unwrap_or(Err(Problem::Refused.into()));
            let _ = chat.update_in(cx, |chat, window, cx| {
                chat.session_ended(&ours, answer, window, cx);
            });
        })
        .detach();
        let watch = cx.spawn_in(window, async move |chat, cx| {
            loop {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let is_going = chat.update_in(cx, |chat, window, cx| chat.follow(window, cx));
                if !matches!(is_going, Ok(true)) {
                    return;
                }
            }
        });
        let live = Live {
            heard,
            written: String::new(),
            started: Instant::now(),
            _watch: watch,
            _cancel: cancel,
        };
        self.dictation = Dictation::Listening(live, recording);
        cx.notify();
    }

    /// `false` when there is nothing left to follow.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Without the button nobody would see that the microphone is on.
        let is_hidden =
            self.create.read(cx).making().is_some() || cx.global::<Settings>().is_agent_hidden;
        if is_hidden {
            self.drop_dictation(window, cx);
        } else if matches!(&self.dictation, Dictation::Listening(_, recording) if recording.is_over())
        {
            self.stop_listening(window, cx);
        }
        self.show_heard(true, window, cx);
        cx.notify();

        self.is_dictating()
    }

    fn stop_listening(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match std::mem::replace(&mut self.dictation, Dictation::Idle) {
            Dictation::Listening(live, recording) => {
                // An ended recording is joined at once; the drop tells a running one to stop.
                let failure = recording
                    .is_over()
                    .then(move || recording.finish().err())
                    .flatten();
                self.dictation = Dictation::Finishing(live);
                if let Some(failure) = failure {
                    self.drop_dictation(window, cx);
                    self.dictation = Dictation::NoMicrophone(failure);
                }
            }
            other => self.dictation = other,
        }
        cx.notify();
    }

    fn session_ended(
        &mut self,
        heard: &Arc<Mutex<Dictated>>,
        answer: Result<(), Failure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One that was left behind says nothing.
        let is_followed = self
            .dictation
            .live()
            .is_some_and(|live| Arc::ptr_eq(&live.heard, heard));
        if !is_followed {
            return;
        }
        // The microphone can be why it ended.
        self.stop_listening(window, cx);
        if !self.is_dictating() {
            return;
        }
        self.drop_dictation(window, cx);
        self.dictation = match answer {
            Ok(()) if words(heard) == Dictated::default() => Dictation::Unheard,
            Ok(()) => Dictation::Idle,
            Err(failure) => Dictation::Failed(failure),
        };
        cx.notify();
    }

    /// After what is typed there, which stays. The words that can still change are gray.
    fn show_heard(&mut self, is_live: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = self.dictation.live() else {
            return;
        };
        let heard = words(&live.heard);
        let mut dictated = heard.committed;
        if !dictated.is_empty() && !heard.partial.is_empty() {
            dictated.push(' ');
        }
        dictated.push_str(&heard.partial);

        let value = self.message.read(cx).value();
        // Whatever else wrote there meanwhile put its text before the dictated end.
        let typed = value.strip_suffix(live.written.as_str()).unwrap_or(&value);
        let is_apart = typed.is_empty() || typed.ends_with(char::is_whitespace);
        let gap = if is_apart || dictated.is_empty() {
            ""
        } else {
            " "
        };
        live.written = format!("{gap}{dictated}");
        let text = format!("{typed}{}", live.written);
        let end = text.len();
        let gray = (is_live && !heard.partial.is_empty()).then(|| {
            let style = HighlightStyle {
                color: Some(theme::muted()),
                ..Default::default()
            };
            TextDecoration::new(end - heard.partial.len()..end, style)
        });

        self.message.update(cx, |message, cx| {
            if text != *value {
                message.set_value(text, window, cx);
                message.set_selected_range(end..end, cx);
            }
            message.set_decorations(gray.into_iter().collect(), cx);
        });
    }

    /// The microphone stops, what was heard stays, and the session is cancelled.
    /// `false` when there was nothing to drop.
    pub(in crate::editor) fn drop_dictation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(self.dictation, Dictation::Idle) {
            return false;
        }
        self.show_heard(false, window, cx);
        self.dictation = Dictation::Idle;
        cx.notify();

        true
    }

    pub(super) fn dictation_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        let is_listening = matches!(self.dictation, Dictation::Listening(..));
        let is_finishing = matches!(self.dictation, Dictation::Finishing(_));
        let label = if is_listening {
            tr("Stop dictation", "Остановить диктовку")
        } else {
            tr("Dictate", "Надиктовать")
        };
        let mark = if is_listening {
            div()
                .size(px(STOP_MARK))
                .bg(theme::accent())
                .into_any_element()
        } else {
            icon("mic", px(16.0), theme::muted()).into_any_element()
        };

        plain_button("dictate", label)
            .size(px(28.0))
            .justify_center()
            .rounded(px(14.0))
            .when(is_listening, |button| button.bg(theme::track()))
            .when(is_finishing, |button| button.opacity(0.4))
            .hover(|style| style.bg(theme::track()))
            .on_click(cx.listener(|chat, _, window, cx| {
                // The press took the focus: the next letters would edit the video.
                chat.message
                    .update(cx, |message, cx| message.focus(window, cx));
                match chat.dictation {
                    Dictation::Listening(..) => chat.stop_listening(window, cx),
                    Dictation::Finishing(_) => {}
                    _ => chat.listen(None, window, cx),
                }
            }))
            .child(mark)
    }

    pub(super) fn dictation_status(&self, cx: &Context<Self>) -> Option<Div> {
        let warning = || icon("warning", px(16.0), theme::text());
        let row = div().px(px(8.0)).pt(px(8.0)).flex().gap(px(8.0));

        let status = match &self.dictation {
            Dictation::Idle => return None,
            Dictation::Listening(live, recording) => row
                .child(level_bars(recording.level()))
                .child(tr("Listening", "Слушаю"))
                .child(div().flex_1())
                .child(
                    div()
                        .text_color(theme::muted())
                        .child(elapsed_text(live.started.elapsed())),
                ),
            Dictation::Finishing(_) => row
                .child(spinner("finishing-dictation"))
                .child(tr("Writing the last words", "Дописываю последние слова")),
            Dictation::Unheard => row
                .child(warning())
                .child(div().flex_1().min_w_0().child(tr(
                    "Nothing was heard. Check the microphone and say it again",
                    "Ничего не слышно. Проверьте микрофон и скажите ещё раз",
                ))),
            Dictation::NoMicrophone(failure) => row
                .child(warning())
                .child(div().flex_1().min_w_0().child(microphone_text(*failure))),
            Dictation::Failed(failure) => row.child(warning()).child(
                div().flex_1().min_w_0().child(failure_text(failure)).child(
                    div()
                        .mt(px(8.0))
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(self.retry_button(failure, cx))
                        .children(self.dictation_settings_button(failure)),
                ),
            ),
        };

        Some(status)
    }

    fn retry_button(&self, failure: &Failure, cx: &Context<Self>) -> Stateful<Div> {
        let (label, confirmed) = match failure {
            Failure::Dear(price) => {
                let label = tr("Dictate for", "Надиктовать за");
                (format!("{label} {}", price_up(*price)), Some(*price))
            }
            Failure::Lost => (
                tr("Continue dictation", "Продолжить диктовку").to_owned(),
                None,
            ),
            _ => (tr("Retry", "Повторить").to_owned(), None),
        };

        choice("dictation-retry", label.clone())
            .on_click(cx.listener(move |chat, _, window, cx| {
                chat.message
                    .update(cx, |message, cx| message.focus(window, cx));
                chat.listen(confirmed, window, cx);
            }))
            .child(label)
    }

    fn dictation_settings_button(&self, failure: &Failure) -> Option<Stateful<Div>> {
        let (label, page) = match failure {
            Failure::NoAccess | Failure::Problem(Problem::NoKey | Problem::KeyRefused) => {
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
            "Dictation can cost more than your limit for asking",
            "Диктовка может стоить дороже порога, выше которого приложение спрашивает",
        )
        .to_owned(),
        Failure::OverLimit { price, left } => format!(
            "{} {}, {} {}",
            tr("Recognition costs up to", "Распознавание стоит до"),
            price_up(*price),
            tr("the budget has left", "в бюджете осталось"),
            dollars(*left)
        ),
        Failure::Lost => tr(
            "The connection was lost and dictation stopped. The text until then is kept",
            "Связь пропала, запись остановлена. Текст до обрыва сохранён",
        )
        .to_owned(),
        Failure::NoAccess => tr(
            "Your OpenRouter key has no access to live speech recognition, which is in alpha",
            "У ключа OpenRouter нет доступа к распознаванию речи вживую: оно пока в альфе",
        )
        .to_owned(),
        Failure::Problem(Problem::Refused) => tr(
            "The speech model did not answer. Retry or choose another model",
            "Модель распознавания не ответила. Повторите или выберите другую модель",
        )
        .to_owned(),
        Failure::Problem(problem) => problem_text(*problem).to_owned(),
    }
}

fn level_bars(level: f32) -> Div {
    let loudness = (level * LEVEL_GAIN).min(1.0);
    let bars = LEVEL_BARS.map(|height| {
        div()
            .w(px(LEVEL_BAR_WIDTH))
            .h(px((height * loudness).max(LEVEL_BAR_WIDTH)))
            .bg(theme::accent())
    });

    div()
        .h(px(18.0))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(LEVEL_BAR_WIDTH))
        .children(bars)
}

fn elapsed_text(elapsed: Duration) -> String {
    let clock = |seconds: u64| format!("{}:{:02}", seconds / 60, seconds % 60);
    let most = u64::from(MAX_SPEECH_SECONDS);

    format!(
        "{} {} {}",
        clock(elapsed.as_secs().min(most)),
        tr("of", "из"),
        clock(most)
    )
}
