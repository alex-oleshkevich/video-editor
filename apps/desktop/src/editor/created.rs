use editor_agent::{Scope, Thoroughness, dollars};
use editor_core::{Clip, ClipId, MediaId, Operation, swap_clip};
use gpui::{
    App, Context, Div, ElementId, Entity, ObjectFit, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, img, prelude::*, px,
};

use super::chat::price_up;
use crate::assistant::RAISE_MICRO_DOLLARS;
use crate::creation::{Change, Job, Jobs, State, version_clip};
use crate::language::tr;
use crate::parts::{button, icon, quiet_button};
use crate::session::Session;
use crate::theme;

/// The price a job stopped on, with the answers to it. The Create tab and the chat both show it.
pub fn question(job: &Job, jobs: &Entity<Jobs>) -> Option<Div> {
    let job_id = job.job_id;
    let act = |id: &'static str, label: String, action: fn(&mut Jobs, u64, &mut Context<Jobs>)| {
        let jobs = jobs.clone();
        act_button((id, job_id as usize), label)
            .on_click(move |_, _, cx| jobs.update(cx, |jobs, cx| action(jobs, job_id, cx)))
    };

    let (text, actions) = match &job.state {
        State::Ask {
            estimate_micro_dollars,
        } => {
            let price = price_up(*estimate_micro_dollars);
            (
                format!("{} {price}", tr("This costs up to", "Это стоит до")),
                vec![
                    act(
                        "job-allow",
                        format!("{} {price}", tr("Create for", "Создать за")),
                        Jobs::allow,
                    ),
                    act("job-remove", tr("Remove", "Убрать").into(), Jobs::discard),
                ],
            )
        }
        State::OverLimit {
            scope,
            left_micro_dollars,
            estimate_micro_dollars,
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
            let add = format!(
                "{} {}",
                tr("Add", "Добавить"),
                dollars(RAISE_MICRO_DOLLARS).trim_end_matches(".00")
            );
            let mut actions = vec![
                act("job-raise", add, Jobs::raise_limit),
                act(
                    "job-finish",
                    tr("Finish without this", "Закончить без этого").into(),
                    Jobs::discard,
                ),
            ];
            if job.thoroughness != Thoroughness::Fast {
                let label = tr("Cheaper model", "Модель дешевле").into();
                actions.insert(1, act("job-cheaper", label, Jobs::use_cheaper_model));
            }
            (text, actions)
        }
        _ => return None,
    };
    let waits = tr("Waiting for your answer", "Жду вашего ответа");

    Some(card(
        "warning",
        job.order.prompt.clone(),
        format!("{text}. {waits}"),
        actions,
    ))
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

pub fn act_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label: SharedString = label.into();

    quiet_button(id, label.clone())
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(label)
}

pub fn muted(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.0))
        .line_height(px(16.0))
        .text_color(theme::muted())
        .child(text.into())
}

pub fn aside_note(prompt: &str) -> Div {
    let text = tr(
        "The clip changed while this was made, so it was not replaced. The result is kept with \
         the media",
        "Пока создавалось, клип изменили, поэтому он не заменён. Результат добавлен в медиа",
    );
    card("warning", prompt.to_owned(), text.into(), Vec::new())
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
        let clips = &session.video().clips;
        let Some(old) = clips.iter().find(|c| c.clip_id == change.clip.clip_id) else {
            return;
        };
        if old.media_id == new.media_id {
            return;
        }
        if let Some(operations) = swap_clip(session.project(), change.video_id, old.clip_id, new) {
            session.apply(Operation::Batch { operations }, window, cx);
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
