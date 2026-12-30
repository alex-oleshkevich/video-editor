//! The card of the shots the video still lacks.

use gpui::{
    Context, Div, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px,
};

use super::{Answer, ChatView, price_up};
use crate::assistant::{Exchange, ShotCard};
use crate::creation::{Price, State};
use crate::language::{Language, tr};
use crate::parts::{primary_button, quiet_button};
use crate::projects::plural;
use crate::session::AddTo;
use crate::theme;

impl ChatView {
    pub(super) fn shots(&self, exchange: &Exchange, cx: &Context<Self>) -> Option<Div> {
        if exchange.shots.is_empty() {
            return None;
        }
        let is_shown = self.session.read(cx).video_id() == exchange.video_id;
        let shots = exchange
            .shots
            .iter()
            .enumerate()
            .map(|(index, card)| self.shot(exchange, index, card, is_shown, cx));

        Some(
            div()
                .mt(px(16.0))
                .flex()
                .flex_col()
                .gap(px(16.0))
                .children(shots),
        )
    }

    fn shot(
        &self,
        exchange: &Exchange,
        index: usize,
        card: &ShotCard,
        is_shown: bool,
        cx: &Context<Self>,
    ) -> Div {
        let message_id = exchange.message_id();
        let after = card.shot.after_clip_id;
        let what: SharedString = card.shot.what.clone().into();
        let seconds = u64::from(card.shot.seconds);
        let unit = match Language::current() {
            Language::English if seconds == 1 => "second",
            Language::English => "seconds",
            Language::Russian => plural(seconds, ["секунда", "секунды", "секунд"]),
        };
        let key = format!("{message_id}-{index}");
        let add = tr("Add footage", "Добавить съёмку");
        let add = primary_button(SharedString::from(format!("shot-add-{key}")), add).on_click(
            cx.listener(move |chat, _, window, cx| {
                chat.session.update(cx, |session, cx| {
                    session.choose_files(AddTo::Video(after), window, cx);
                });
            }),
        );
        let job = card.job_id.and_then(|job_id| {
            let jobs = self.jobs.read(cx);
            jobs.list.iter().find(|job| job.job_id == job_id)
        });
        let muted = |text: &'static str| div().max_w_full().text_color(theme::muted()).child(text);
        let buy = match (job.map(|job| &job.state), &card.price) {
            // The questions of a job about money and failures are cards of their own.
            (Some(State::Done { .. }), _) => {
                muted(tr("Made. It is in your media", "Готово, в медиа"))
            }
            (Some(State::Running), _) => muted(tr("Creating", "Создаётся")),
            (Some(_), _) => muted(tr(
                "Waiting for your answer above",
                "Ждёт вашего ответа выше",
            )),
            (None, Price::Loading) => muted(tr("Checking the price", "Узнаю цену")),
            (None, Price::NoKey) => {
                let label = tr("Open settings", "Открыть настройки");
                let id = SharedString::from(format!("shot-settings-{key}"));

                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(4.0))
                    .child(muted(tr(
                        "To create it, add an OpenRouter key in Settings",
                        "Чтобы создать, добавьте ключ OpenRouter в настройках",
                    )))
                    .child(
                        quiet_button(id, label).on_click(cx.listener(|chat, _, window, cx| {
                            chat.answer(Answer::Settings, window, cx);
                        })),
                    )
            }
            (None, Price::Unknown) => muted(tr(
                "It cannot be created: the price is unknown. Choose another video model in Settings",
                "Создать нельзя: цена неизвестна. Выберите другую модель видео в настройках",
            )),
            (None, Price::Known(_)) if card.ordering.is_some() => {
                muted(tr("Creating", "Создаётся"))
            }
            (None, Price::Known(quote)) => {
                let create = tr("Create for", "Создать за");
                let label = format!("{create} {}", price_up(quote.estimate));
                let id = SharedString::from(format!("shot-create-{key}"));

                div().child(
                    quiet_button(id, label).on_click(cx.listener(move |chat, _, _, cx| {
                        chat.assistant.update(cx, |assistant, cx| {
                            assistant.create_shot(message_id, index, cx);
                        });
                    })),
                )
            }
        };

        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(what))
            .child(
                div()
                    .text_color(theme::muted())
                    .child(format!("{seconds} {unit}. {}", card.shot.why)),
            )
            .children(is_shown.then(|| {
                div()
                    .mt(px(4.0))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(16.0))
                    .child(add)
                    .child(buy)
            }))
            .children((!is_shown).then(|| {
                muted(tr(
                    "Open its video to add this shot",
                    "Откройте то видео, чтобы добавить этот кадр",
                ))
            }))
    }
}
