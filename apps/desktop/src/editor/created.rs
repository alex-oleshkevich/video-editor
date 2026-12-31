use editor_agent::{Scope, dollars};
use editor_core::{Clip, ClipId, MediaId, Operation, Project, swap_clip, version_ceiling};
use gpui::{
    App, Context, Div, ElementId, Entity, ObjectFit, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, img, prelude::*, px,
};

use super::chat::price_up;
use super::track_heads::track_name;
use crate::assistant::RAISE_MICRO_DOLLARS;
use crate::creation::{
    Access, Aside, Change, Job, Jobs, Order, Problem, State, model_for, total_price, version_clip,
};
use crate::language::{Language, tr};
use crate::parts::{button, icon, primary_button, quiet_button};
use crate::session::Session;
use crate::settings::Settings;
use crate::theme;

/// The button that agrees to a price, which is that of all the variants together.
pub(super) fn create_label(variants: u32, total_micro_dollars: i64) -> String {
    let price = price_up(total_micro_dollars);
    if variants > 1 {
        let videos = tr("videos for", "варианта за");
        format!("{} {variants} {videos} {price}", tr("Create", "Создать"))
    } else {
        format!("{} {price}", tr("Create for", "Создать за"))
    }
}

pub(super) fn add_label() -> String {
    let amount = dollars(RAISE_MICRO_DOLLARS);
    let amount = amount.trim_end_matches(".00");
    format!(
        "{} {amount} {}",
        tr("Add", "Добавить"),
        tr("and continue", "и продолжить")
    )
}

/// Whether a price card can offer to turn the questions off.
pub(super) fn may_stop_asking(cx: &App) -> bool {
    let settings = cx.global::<Settings>();
    !settings.skips_questions && !settings.advises_only
}

/// The quiet line under the answers of a card that asks.
pub(super) fn stop_asking_line(id: impl Into<ElementId>) -> Stateful<Div> {
    quiet_button(id, tr("Do not ask again", "Больше не спрашивать"))
        .self_start()
        .text_color(theme::muted())
}

/// The price a job stopped on, with the answers to it.
pub fn question(job: &Job, jobs: &Entity<Jobs>, cx: &App) -> Option<Div> {
    let job_id = job.job_id;
    let act = |id: &'static str, label: String, action: fn(&mut Jobs, u64, &mut Context<Jobs>)| {
        let jobs = jobs.clone();
        act_button((id, job_id as usize), label)
            .on_click(move |_, _, cx| jobs.update(cx, |jobs, cx| action(jobs, job_id, cx)))
    };

    let (text, actions) = match &job.state {
        State::Ask {
            estimate_micro_dollars,
            new_model,
        } => {
            let create = create_label(job.variants, *estimate_micro_dollars);
            let text = new_model.as_ref().map_or_else(String::new, |model| {
                format!(
                    "{} {model}",
                    tr("Another model now:", "Теперь другая модель:")
                )
            });
            let allowed = jobs.clone();
            let allow = primary_button(("job-allow", job_id as usize), create)
                .whitespace_nowrap()
                .on_click(move |_, _, cx| {
                    allowed.update(cx, |jobs, cx| jobs.allow(job_id, cx));
                });
            let mut actions = vec![
                allow,
                act("job-remove", tr("Remove", "Убрать").into(), Jobs::discard),
            ];
            // The switch is for the agent's requests, not for the person's orders.
            if job.is_asked_by_agent() && may_stop_asking(cx) {
                let stop =
                    stop_asking_line(("job-stop-asking", job_id as usize)).on_click(|_, _, cx| {
                        Settings::change(|settings| settings.skips_questions = true, cx);
                    });
                actions.push(stop);
            }
            (text, actions)
        }
        State::Restored { needs_files } => {
            let quote = match &jobs.read(cx).access {
                Access::Ready(catalog) if !needs_files => {
                    let chosen = &cx.global::<Settings>().models;
                    model_for(catalog, chosen, &job.order, job.thoroughness)
                        .filter(|model| job.order.fits_frames(model))
                        .and_then(|model| job.order.quote(model))
                }
                _ => None,
            };
            let mut actions = vec![act(
                "job-remove",
                tr("Remove", "Убрать").into(),
                Jobs::discard,
            )];
            if let Some(quote) = quote {
                let total = total_price(quote.estimate, job.variants);
                let bought = jobs.clone();
                let buy = primary_button(
                    ("job-allow", job_id as usize),
                    create_label(job.variants, total),
                )
                .whitespace_nowrap()
                .on_click(move |_, _, cx| {
                    bought.update(cx, |jobs, cx| jobs.buy_restored(job_id, quote.clone(), cx));
                });
                actions.insert(0, buy);
            }
            let text = if *needs_files {
                let lost = tr(
                    "Its frames or clip were not kept. Choose them again and create it anew",
                    "Кадры или клип не сохранены. Выберите их снова и создайте заново",
                );
                format!("{lost}\n{}", job.order.prompt)
            } else {
                String::new()
            };
            (text, actions)
        }
        State::OverLimit {
            scope,
            left_micro_dollars,
            estimate_micro_dollars,
            ..
        } => {
            let budget = match scope {
                Scope::Task => tr("the task budget", "в бюджете задачи"),
                Scope::Project => tr("the project budget", "в бюджете проекта"),
                Scope::Month => tr("the month budget", "в бюджете месяца"),
            };
            let text = format!(
                "{} {}, {budget} {} {}",
                tr("It costs up to", "Стоит до"),
                price_up(*estimate_micro_dollars),
                tr("has", "осталось"),
                dollars(*left_micro_dollars),
            );
            let add = add_label();
            let mut actions = vec![
                act("job-raise", add, Jobs::raise_limit),
                act(
                    "job-finish",
                    tr("Finish without this", "Закончить без этого").into(),
                    Jobs::discard,
                ),
            ];
            if let Some(price) = job.cheaper_micro_dollars() {
                let label = tr("Cheaper model", "Модель дешевле");
                let label = format!("{label}, {}", price_up(price));
                actions.insert(1, act("job-cheaper", label, Jobs::use_cheaper_model));
            }
            (text, actions)
        }
        State::CostIncreased {
            cost,
            estimate,
            is_sum,
            ..
        } => {
            // With no price to show, the run that follows asks for one and buys nothing.
            let go_on = match job.agreed_price() {
                Some(price) => create_label(job.variants, price),
                None => tr("Continue", "Продолжить").to_owned(),
            };
            (
                earlier_charge(*cost, *estimate, *is_sum),
                vec![
                    act("accept-cost", go_on, Jobs::raise_limit),
                    act("job-remove", tr("Remove", "Убрать").into(), Jobs::discard),
                ],
            )
        }
        _ => return None,
    };
    let waits = tr("Waiting for your answer", "Жду вашего ответа");

    let body = match (&job.state, text.trim_end_matches('.')) {
        // No answer is waited for, and the request's own words end the text.
        (State::Restored { needs_files: true }, _) => text.clone(),
        (_, "") => waits.to_owned(),
        (_, text) => format!("{text}. {waits}"),
    };

    Some(card("warning", job.order.prompt.clone(), body, actions))
}

/// What keeps spending stopped: a charge of before, not the request that shows it.
pub fn earlier_charge(cost: i64, estimate: i64, is_sum: bool) -> String {
    if is_sum {
        let more = price_up(cost.saturating_sub(estimate));
        return match Language::current() {
            Language::English => {
                format!("The requests of this task cost {more} more than estimated.")
            }
            Language::Russian => {
                format!("Запросы этой просьбы вышли на {more} дороже оценки.")
            }
        };
    }
    let (cost, estimate) = (price_up(cost), price_up(estimate));
    match Language::current() {
        Language::English => {
            format!("An earlier paid request cost {cost}, more than the estimate of {estimate}.")
        }
        Language::Russian => {
            format!("Прошлый платный запрос стоил {cost}, это больше оценки {estimate}.")
        }
    }
}

pub fn cost_increased(cost: i64) -> String {
    format!(
        "{} {}.",
        tr(
            "A charge exceeded the estimate and came to",
            "Списание превысило оценку и составило"
        ),
        price_up(cost)
    )
}

pub fn card(mark: &'static str, title: String, text: String, actions: Vec<Stateful<Div>>) -> Div {
    div()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .rounded(px(12.0))
        .bg(theme::raised())
        .child(
            div()
                .flex()
                .gap(px(8.0))
                .child(icon(mark, px(16.0), theme::muted()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(title))
                        .child(muted(text)),
                ),
        )
        .child(div().flex().flex_wrap().gap(px(8.0)).children(actions))
}

pub fn unanswered_payment(cx: &App) -> Option<Div> {
    let jobs = crate::creation::jobs(cx);
    let state = jobs.read(cx);
    let (call_id, estimate) = state.unanswered.clone()?;
    let title = crate::language::tr("OpenRouter cost unknown", "Цена OpenRouter неизвестна");
    let text = if state.payment_claimed {
        tr(
            "The provider is being asked for the cost. Try again shortly.",
            "Запрашиваем стоимость у поставщика. Попробуйте чуть позже.",
        )
        .to_owned()
    } else if state.unanswered_failed {
        crate::language::tr(
            "The budget could not be updated. Try again.",
            "Не удалось обновить бюджет. Попробуйте ещё раз.",
        )
        .to_owned()
    } else {
        format!(
            "{} {} {}",
            tr(
                "Spending is paused. The real price is not known yet:",
                "Расходы приостановлены. Настоящая цена пока неизвестна:",
            ),
            price_up(estimate),
            tr(
                "is only the estimate that is held. Ask again, or count the estimate as spent.",
                "— это лишь зарезервированная оценка. Спросите ещё раз или учтите оценку как расход.",
            )
        )
    };
    let label = format!(
        "{} {}",
        crate::language::tr("Count estimate", "Учесть оценку"),
        price_up(estimate)
    );
    let asking = jobs.clone();
    Some(card(
        "warning",
        title.into(),
        text.into(),
        vec![
            act_button(
                "ask-unanswered-payment",
                tr("Ask again", "Спросить ещё раз"),
            )
            .on_click(move |_, _, cx| {
                asking.update(cx, Jobs::refresh_payment);
            }),
            act_button("count-unanswered-payment", label).on_click(move |_, _, cx| {
                jobs.update(cx, |jobs, cx| jobs.count_payment(call_id.clone(), cx));
            }),
        ],
    ))
}

pub fn act_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    quiet_button(id, label)
        .mx_0()
        .px(px(8.0))
        .bg(theme::track())
        .border_1()
        .border_color(theme::line())
        .whitespace_nowrap()
}

pub fn muted(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.0))
        .line_height(px(16.0))
        .text_color(theme::muted())
        .child(text.into())
}

pub fn aside_note(job: &Job, aside: Aside, project: &Project) -> Div {
    let text: String = match aside {
        Aside::ClipChanged => tr(
            "The clip changed while this was made, so it was not replaced. The result is kept with \
             the media",
            "Пока создавалось, клип изменили, поэтому он не заменён. Результат добавлен в медиа",
        )
        .into(),
        Aside::OtherVariant => tr(
            "This is another variant of the same edit. The clip already has one, so this one is \
             kept with the media",
            "Это ещё один вариант той же правки. В клипе уже стоит другой, а этот добавлен в медиа",
        )
        .into(),
        Aside::Locked(kind, index) => {
            let change = job.order.change.as_ref();
            let video = change.and_then(|change| project.video(change.video_id));
            let track = video.map_or_else(
                || tr("Another track", "Другая дорожка").to_owned(),
                |video| {
                    let name = track_name(video, kind, index);
                    format!("{} «{name}»", tr("The track", "Дорожка"))
                },
            );
            let rest = tr(
                "is locked, so the clip was not replaced. The result is kept with the media",
                "заблокирована, поэтому клип не заменён. Результат добавлен в медиа",
            );
            format!("{track} {rest}")
        }
        Aside::NotOpen => tr(
            "The video was not open when this was ready, so the clip was not replaced. The result \
             is kept with the media",
            "Когда всё было готово, ролик был закрыт, поэтому клип не заменён. Результат добавлен в \
             медиа",
        )
        .into(),
        Aside::AdviceOnly => tr(
            "“Advice only” is on, so the video was not changed. The result is kept with the media",
            "Включено «Только советует», поэтому ролик не изменён. Результат добавлен в медиа",
        )
        .into(),
        Aside::NoRoom => tr(
            "This sound is longer than the video has left from the playhead, so it was not cut or \
             added. It is kept with the media",
            "Звук длиннее, чем осталось ролика от бегунка, поэтому его не обрезали и не \
             поставили. Он добавлен в медиа",
        )
        .into(),
    };
    card("warning", job.order.prompt.clone(), text, Vec::new())
}

/// The picture of a made file, outlined while it is the chosen one.
pub fn variant_picture(
    session: &Session,
    media_id: MediaId,
    id: impl Into<ElementId>,
    (width, height): (f32, f32),
    is_selected: bool,
) -> Option<Stateful<Div>> {
    let media = session.project().media(media_id)?;
    let picture = session
        .filmstrip(media_id)
        .and_then(|strip| strip.at(0))
        .cloned();
    let label = format!("{}: {}", tr("Variant", "Вариант"), media.name);

    Some(
        button(id, label)
            .aria_selected(is_selected)
            .relative()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .bg(theme::raised())
            .when(is_selected, |tile| {
                tile.border_1().border_color(theme::text())
            })
            .children(picture.map(|picture| img(picture).size_full().object_fit(ObjectFit::Cover))),
    )
}

/// Puts `new` where the changed clip is now, as one step of the history.
pub fn show_version(
    session: &Entity<Session>,
    change: &Change,
    new: Clip,
    window: &mut Window,
    cx: &mut App,
) {
    session.update(cx, |session, cx| {
        // A copy of a video has the same clip ids, and the change is of the video it was made in.
        if session.video_id() != change.video_id {
            return;
        }
        let clips = &session.video().clips;
        let Some(old) = clips.iter().find(|c| c.clip_id == change.clip.clip_id) else {
            return;
        };
        let (clip_id, media_id) = (old.clip_id, old.media_id);
        // Also when the clip has this file already: the person asked to see the clip.
        session.close_source_preview(cx);
        if media_id == new.media_id {
            return;
        }
        match swap_clip(session.project(), change.video_id, clip_id, new) {
            Ok(operations) => session.apply(Operation::Batch { operations }, window, cx),
            Err(error) => session.finish_operation(Err(error), window, cx),
        }
    });
}

pub fn use_variant(
    session: &Entity<Session>,
    media_id: MediaId,
    change: &Change,
    window: &mut Window,
    cx: &mut App,
) {
    let project = session.read(cx).project().clone();
    // What the person did to the clip since the request stays with it.
    let current = project.video(change.video_id).and_then(|video| {
        let is_it = |clip: &&Clip| clip.clip_id == change.clip.clip_id;
        video.clips.iter().find(is_it).cloned()
    });
    let mut change = change.clone();
    if let Some(current) = current {
        change.clip = current;
        change.clip.duration = version_ceiling(&project, change.video_id, &change.clip);
    }
    let new = project
        .media(media_id)
        .and_then(|media| version_clip(&project, &change, media));
    if let Some(new) = new {
        show_version(session, &change, new, window, cx);
    }
}

/// Before and after of a change look the same anywhere but on its clip.
pub fn show_clip(session: &Entity<Session>, clip_id: ClipId, window: &mut Window, cx: &mut App) {
    let session = session.read(cx);
    let Some(placed) = session.video().placed_clip(clip_id) else {
        return;
    };
    let (start, end) = (placed.start, placed.start + placed.clip.duration);
    let playback = session.playback.clone();
    if !(start..end).contains(&playback.read(cx).frame()) {
        // The middle, clear of the transitions at both ends.
        playback.update(cx, |playback, cx| {
            playback.seek((start + end) / 2, window, cx)
        });
    }
}

pub(super) fn problem_text(problem: Problem) -> &'static str {
    match problem {
        Problem::NoKey => tr(
            "No OpenRouter key. Add it in Settings",
            "Нет ключа OpenRouter. Добавьте его в настройках",
        ),
        Problem::NoKeychain => tr(
            "The system keychain is not available. Unlock it and press “Retry”",
            "Связка ключей системы недоступна. Разблокируйте её и нажмите «Повторить»",
        ),
        Problem::KeyRefused => tr(
            "OpenRouter refused the key. Check it in Settings",
            "OpenRouter не принял ключ. Проверьте его в настройках",
        ),
        Problem::Offline => tr(
            "No network. Check the connection and retry",
            "Нет сети. Проверьте подключение и повторите",
        ),
        Problem::Timeout => tr(
            "The model took too long. Press “Retry”",
            "Модель отвечала слишком долго. Нажмите «Повторить»",
        ),
        Problem::RateLimit => tr(
            "Too many requests, try in a minute",
            "Слишком много запросов, повторите через минуту",
        ),
        Problem::NoMoney => tr(
            "The OpenRouter account has no money left. Add money on openrouter.ai",
            "На счёте OpenRouter закончились деньги. Пополните его на openrouter.ai",
        ),
        Problem::Refused => tr(
            "The model could not make it. Create it again with other words",
            "Модель не смогла это сделать. Создайте заново другими словами",
        ),
        Problem::NoPrice => tr(
            "No price is known for this. Choose another model in Settings",
            "Цена неизвестна. Выберите другую модель в настройках",
        ),
        Problem::NoBudget => tr(
            "The budget file cannot be read. Restart the app and try again",
            "Не читается файл бюджета. Перезапустите приложение и повторите",
        ),
        Problem::UnconfirmedPayment => tr(
            "An earlier payment is unconfirmed. Spending is paused. Check OpenRouter Activity",
            "Предыдущий платёж не подтверждён. Расходы приостановлены. Проверьте историю OpenRouter",
        ),
        Problem::BadFile => tr(
            "The file that came back cannot be used. Press “Retry”",
            "Полученный файл нельзя использовать. Нажмите «Повторить»",
        ),
        Problem::Busy => tr(
            "Another copy of the app is handling this job. Close it and press “Retry”",
            "Задание выполняется в другой копии приложения. Закройте её и нажмите «Повторить»",
        ),
        Problem::RecoveryUnreadable => tr(
            "The saved job cannot be read. Check OpenRouter before you create it again",
            "Не удалось прочитать сохранённое задание. Проверьте расходы в OpenRouter, прежде чем создавать снова",
        ),
        Problem::SaveFailed => tr(
            "Could not save the created file to the project. Retry saves it locally.",
            "Не удалось сохранить файл в проекте. Повтор сохранит его локально.",
        ),
        Problem::RemoveFailed => tr(
            "The app could not remove this creation. Restart the app and remove it again",
            "Не удалось удалить это создание. Перезапустите приложение и удалите ещё раз",
        ),
        Problem::AdviceOnly => tr(
            "“Advice only” is on, so nothing was bought. Turn it off in the chat and press “Retry”",
            "Включено «Только советует», поэтому ничего не куплено. Выключите это в чате и нажмите «Повторить»",
        ),
        Problem::NoFrames => tr(
            "This model cannot start from these frames, so nothing was bought. Choose another video model in Settings",
            "Эта модель не принимает такие кадры, поэтому ничего не куплено. Выберите другую модель видео в настройках",
        ),
        Problem::Lost => tr(
            "The result cannot be fetched and may have been charged. Check OpenRouter before creating it again",
            "Результат недоступен. Деньги могли списаться. Проверьте расходы в OpenRouter перед новым запросом",
        ),
    }
}

/// Why a failed job cannot be bought again from the model that would take it now.
pub(super) fn frames_needed(order: &Order, model_name: &str) -> String {
    let has_no_frame = order.first_frame.is_none() && order.last_frame.is_none();
    match (has_no_frame, Language::current()) {
        (true, Language::English) => format!(
            "{model_name} needs a first frame, and this request has none. Choose another video \
             model in Settings"
        ),
        (true, Language::Russian) => format!(
            "Модели {model_name} нужен первый кадр, а в этом запросе его нет. Выберите другую \
             модель видео в настройках"
        ),
        (false, Language::English) => format!(
            "{model_name} does not take these frames. Choose another video model in Settings"
        ),
        (false, Language::Russian) => format!(
            "Модель {model_name} не принимает такие кадры. Выберите другую модель видео в \
             настройках"
        ),
    }
}
