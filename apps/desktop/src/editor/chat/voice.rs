use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use editor_agent::{
    ApiError, Confirmation, LedgerError, Submission, Thoroughness, TranscribeRequest, Work,
    dollars, in_background, off_runtime, read_key,
};
use editor_core::MessageId;
use editor_engine::{RecordFailure, Recording, speech_seconds};
use gpui::{
    AppContext, Context, Div, InteractiveElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px,
};

use super::{ChatView, choice, open_models_label, price_up};
use crate::account;
use crate::language::tr;
use crate::parts::{icon, plain_button, spinner};
use crate::settings::{self, Page, Settings, settings_folder};
use crate::theme;

const LOOK_AGAIN: Duration = Duration::from_millis(200);

pub(super) enum Dictation {
    Idle,
    /// The task stops the recording that ended by itself.
    Listening(Take, Task<()>),
    Recognizing,
    Failed(Failure),
}

/// A recording and its file, which is removed however the recording ends.
pub(super) struct Take {
    recording: Option<Recording>,
    path: PathBuf,
}

impl Take {
    /// It waits for the disk.
    fn read(mut self) -> (Option<RecordFailure>, Vec<u8>) {
        let failure = self
            .recording
            .take()
            .and_then(|recording| recording.finish().err());
        let wav = std::fs::read(&self.path).unwrap_or_default();
        let _ = std::fs::remove_file(&self.path);

        (failure, wav)
    }
}

impl Drop for Take {
    fn drop(&mut self) {
        if let Some(recording) = self.recording.take() {
            let path = std::mem::take(&mut self.path);
            std::thread::spawn(move || {
                let _ = recording.finish();
                let _ = std::fs::remove_file(path);
            });
        }
    }
}

pub(super) enum Failure {
    Microphone(RecordFailure),
    Unheard,
    NoKeychain,
    NoKey,
    KeyRefused,
    NoModel,
    NoPrices,
    /// Above the price from which the app asks: the recording waits for the answer.
    Dear {
        price: i64,
        wav: Arc<Vec<u8>>,
    },
    OverLimit {
        price: i64,
        left: i64,
    },
    UnconfirmedPayment,
    Budget,
    NoMoney,
    Network,
    Provider,
}

impl From<LedgerError> for Failure {
    fn from(error: LedgerError) -> Self {
        match error {
            LedgerError::OverLimit {
                left_micro_dollars,
                estimate_micro_dollars,
                ..
            } => Self::OverLimit {
                price: estimate_micro_dollars,
                left: left_micro_dollars,
            },
            LedgerError::UnconfirmedPayment => Self::UnconfirmedPayment,
            _ => Self::Budget,
        }
    }
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::Budget(error) => error.into(),
            ApiError::KeyRefused => Self::KeyRefused,
            ApiError::NoMoney => Self::NoMoney,
            ApiError::Network | ApiError::Timeout => Self::Network,
            _ => Self::Provider,
        }
    }
}

/// `confirmed` is the price the person pressed; `sent` is the switch of questions at that press.
async fn transcribe(
    wav: Arc<Vec<u8>>,
    project_id: String,
    chosen: BTreeMap<String, String>,
    confirmed: Option<i64>,
    sent: Option<u64>,
) -> Result<String, Failure> {
    let seconds = speech_seconds(&wav).ok_or(Failure::Unheard)?;
    let (client, ledger, catalog) = off_runtime(|| {
        let key = read_key()
            .map_err(|_| Failure::NoKeychain)?
            .ok_or(Failure::NoKey)?;
        let client = account::client(Some(key))?;
        let ledger = account::ledger().map_err(|_| Failure::Budget)?;
        // A list saved by an older build holds no price of speech.
        let catalog = account::catalog(&client)
            .filter(|catalog| {
                catalog
                    .automatic(Work::Transcribe, Thoroughness::Normal)
                    .is_some()
            })
            .or_else(|| account::fetch_catalog(&client).ok())
            .ok_or(Failure::NoPrices)?;
        Ok::<_, Failure>((client, ledger, catalog))
    })?;
    let model = account::model_for(&catalog, &chosen, Work::Transcribe, Thoroughness::Normal)
        .ok_or(Failure::NoModel)?;

    let task_id = MessageId::new().to_string();
    let mut yes = if settings::is_unasked(sent) {
        Some(Confirmation::questions_turned_off(&task_id, move || {
            settings::is_unasked(sent)
        }))
    } else {
        confirmed.map(|price| Confirmation::given_by_the_person(&task_id, price))
    };
    let request = TranscribeRequest { wav: &wav, seconds };
    let reserved = ledger
        .reserve_for(&task_id, &project_id, model, request, yes.as_mut())
        .map_err(|error| match error {
            LedgerError::NeedsConfirmation {
                estimate_micro_dollars,
                ..
            } => Failure::Dear {
                price: estimate_micro_dollars,
                wav: wav.clone(),
            },
            error => error.into(),
        })?;
    let checked = reserved.checked(Submission::default(), catalog.fetched_at);

    Ok(client.transcribe(checked).await?)
}

impl ChatView {
    fn dictate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match std::mem::replace(&mut self.dictation, Dictation::Recognizing) {
            Dictation::Listening(take, _) => self.read_take(take, window, cx),
            Dictation::Recognizing => {}
            Dictation::Idle | Dictation::Failed(_) => self.listen(window, cx),
        }
        cx.notify();
    }

    fn listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let started = settings_folder()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
            .and_then(|folder| {
                std::fs::create_dir_all(&folder)?;
                // Not the shared temporary folder: others on this computer can read it.
                let path = folder.join(format!("dictation-{}.wav", MessageId::new()));
                Ok(Take {
                    recording: Some(Recording::start_speech(path.clone())?),
                    path,
                })
            });
        let Ok(take) = started else {
            self.dictation = Dictation::Failed(Failure::Microphone(RecordFailure::Disk));
            return;
        };
        let watch = cx.spawn_in(window, async move |chat, cx| {
            loop {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let is_going = chat.update_in(cx, |chat, window, cx| {
                    let Dictation::Listening(take, _) = &chat.dictation else {
                        return false;
                    };
                    let is_over = take.recording.as_ref().is_none_or(Recording::is_over);
                    if is_over {
                        chat.dictate(window, cx);
                    }
                    !is_over
                });
                if !matches!(is_going, Ok(true)) {
                    return;
                }
            }
        });
        self.dictation = Dictation::Listening(take, watch);
    }

    fn read_take(&mut self, take: Take, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async move { take.read() });
        cx.spawn_in(window, async move |chat, cx| {
            let (failure, wav) = read.await;
            let _ = chat.update_in(cx, |chat, window, cx| {
                if speech_seconds(&wav).is_some() {
                    chat.recognize(Arc::new(wav), None, window, cx);
                } else {
                    let failure = failure.map_or(Failure::Unheard, Failure::Microphone);
                    chat.dictation = Dictation::Failed(failure);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn recognize(
        &mut self,
        wav: Arc<Vec<u8>>,
        confirmed: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dictation = Dictation::Recognizing;
        let project_id = self.session.read(cx).project().project_id.to_string();
        let chosen = cx.global::<Settings>().models.clone();
        let sent = settings::questions_off_now();
        let heard = in_background(transcribe(wav, project_id, chosen, confirmed, sent));
        cx.spawn_in(window, async move |chat, cx| {
            let heard = heard.await.unwrap_or(Err(Failure::Provider));
            let _ = chat.update_in(cx, |chat, window, cx| {
                chat.dictation = match heard {
                    Ok(text) if text.is_empty() => Dictation::Failed(Failure::Unheard),
                    Ok(text) => {
                        chat.append(&text, window, cx);
                        Dictation::Idle
                    }
                    Err(failure) => Dictation::Failed(failure),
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

    /// `true` when a recording was thrown away.
    pub(super) fn stop_dictation_unsent(&mut self) -> bool {
        let is_listening = matches!(self.dictation, Dictation::Listening(..));
        if is_listening {
            self.dictation = Dictation::Idle;
        }

        is_listening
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
        let row = div()
            .px(px(8.0))
            .pt(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0));
        let status = match &self.dictation {
            Dictation::Idle => return None,
            Dictation::Listening(..) => row
                .child(icon("mic", px(16.0), theme::accent()))
                .child(tr("Recording", "Идёт запись")),
            Dictation::Recognizing => row
                .child(spinner("recognizing"))
                .child(tr("Recognizing speech", "Распознаю речь")),
            Dictation::Failed(failure) => row
                .items_start()
                .child(icon("warning", px(16.0), theme::text()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(8.0))
                        .child(failure_text(failure))
                        .children(self.dictation_answer(failure, cx)),
                ),
        };

        Some(status)
    }

    fn dictation_answer(&self, failure: &Failure, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let (label, page) = match failure {
            Failure::Dear { price, wav } => {
                let label = format!(
                    "{} {}",
                    tr("Recognize for", "Распознать за"),
                    price_up(*price)
                );
                let (price, wav) = (*price, wav.clone());
                let button = choice("recognize", label.clone())
                    .on_click(cx.listener(move |chat, _, window, cx| {
                        chat.recognize(wav.clone(), Some(price), window, cx);
                    }))
                    .child(label);
                return Some(button);
            }
            Failure::NoKey | Failure::NoKeychain | Failure::KeyRefused => {
                (tr("Open settings", "Открыть настройки"), Page::Agent)
            }
            Failure::NoModel => (open_models_label(), Page::Models),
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
    let text = match failure {
        Failure::Microphone(RecordFailure::NoMicrophone) => tr(
            "No microphone found. Connect one and try again",
            "Микрофон не найден. Подключите его и попробуйте снова",
        ),
        Failure::Microphone(RecordFailure::Refused) => tr(
            "The microphone did not open. Allow access in the system settings and try again",
            "Микрофон не открылся. Разрешите доступ в настройках системы и попробуйте снова",
        ),
        Failure::Microphone(RecordFailure::Lost) => tr(
            "The microphone was disconnected. Connect it and try again",
            "Микрофон отключился. Подключите его и попробуйте снова",
        ),
        Failure::Microphone(RecordFailure::Disk) => tr(
            "The recording could not be saved. Free up disk space and try again",
            "Не удалось сохранить запись. Освободите место на диске и попробуйте снова",
        ),
        Failure::Unheard => tr(
            "Nothing was heard. Check the microphone and say it again",
            "Ничего не слышно. Проверьте микрофон и скажите ещё раз",
        ),
        Failure::NoKeychain => tr(
            "No keychain is available on this computer",
            "На этом компьютере нет связки ключей",
        ),
        Failure::NoKey => tr(
            "Voice input needs your OpenRouter key. Add it in Settings",
            "Для голосового ввода нужен ваш ключ OpenRouter. Добавьте его в настройках",
        ),
        Failure::KeyRefused => tr(
            "OpenRouter refused the key. Check it in Settings",
            "OpenRouter не принял ключ. Проверьте его в настройках",
        ),
        Failure::NoModel => tr(
            "No speech recognition model is available",
            "Нет доступной модели распознавания речи",
        ),
        Failure::NoPrices => tr(
            "Could not get the list of models. Check the network and try again",
            "Не удалось получить список моделей. Проверьте сеть и попробуйте снова",
        ),
        Failure::Dear { .. } => tr(
            "This recording costs more than your limit for asking",
            "Эта запись дороже порога, выше которого приложение спрашивает",
        ),
        Failure::OverLimit { price, left } => {
            return format!(
                "{} {}, {} {}",
                tr("Recognition costs up to", "Распознавание стоит до"),
                price_up(*price),
                tr("the budget has left", "в бюджете осталось"),
                dollars(*left)
            );
        }
        Failure::UnconfirmedPayment => tr(
            "An earlier payment is unconfirmed. Spending is paused. Check OpenRouter Activity",
            "Предыдущий платёж не подтверждён. Расходы приостановлены. Проверьте историю OpenRouter",
        ),
        Failure::Budget => tr(
            "The budget could not be checked or saved",
            "Не удалось проверить или сохранить бюджет",
        ),
        Failure::NoMoney => tr(
            "There is no money left on the OpenRouter key. Add money on openrouter.ai",
            "На ключе OpenRouter закончились деньги. Пополните его на openrouter.ai",
        ),
        Failure::Network => tr(
            "No answer from OpenRouter. Check the network and try again",
            "OpenRouter не отвечает. Проверьте сеть и попробуйте снова",
        ),
        Failure::Provider => tr(
            "The speech model did not answer. Try again or choose another in Settings",
            "Модель распознавания не ответила. Попробуйте ещё раз или выберите другую в настройках",
        ),
    };

    text.to_owned()
}
