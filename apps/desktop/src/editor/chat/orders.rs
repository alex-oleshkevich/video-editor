//! What the person ordered in the chat, and what the jobs of a task are doing and have made.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use editor_core::{ClipId, MediaId, MediaKind, Operation, Project, media_path, swap_clip};
use gpui::{
    AnyElement, App, AppContext, Context, Div, ElementId, Entity, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, div, px,
};

use super::create_form::Making;
use super::{Answer, ChatView, price_up};
use crate::account::KEY_CHANGES;
use crate::creation::{Access, Change, Job, Jobs, Kind, Problem, State, model_for, total_price};
use crate::editor::created::{
    act_button, aside_note, card, cost_increased, frames_needed, muted, problem_text, question,
    show_clip, show_version, use_variant, variant_picture,
};
use crate::editor::media_panel::PREVIEW_HEIGHT;
use crate::editor::sound_panel::wave;
use crate::language::tr;
use crate::parts::{button, clock_text, fade_in, icon, spinner, wide_button};
use crate::session::Session;
use crate::settings::Settings;
use crate::theme;

const TILE_WIDTH: f32 = 126.0;
const TILE_HEIGHT: f32 = 224.0;
const MICROS_PER_SECOND: i64 = 1_000_000;

/// The replacements of a clip that are ready, the newest first: those of this run and those the
/// video remembers.
fn clip_changes(session: &Session, jobs: &Jobs, clip_id: ClipId) -> Vec<(MediaId, Change)> {
    let video_id = session.video_id();
    let project_id = session.project().project_id.to_string();
    let is_of_clip = |change: &Change| {
        change.is_placed && change.video_id == video_id && change.clip.clip_id == clip_id
    };
    let mut changes: Vec<(MediaId, Change)> = jobs
        .list
        .iter()
        .filter(|job| job.folder == session.folder() && job.belongs_to(&project_id))
        .filter_map(|job| match (&job.state, &job.order.change) {
            (State::Done { media_id, .. }, Some(change)) if is_of_clip(change) => {
                Some((*media_id, change.clone()))
            }
            _ => None,
        })
        .collect();
    changes.reverse();
    for variant in session.video().generated_variants.iter().rev() {
        let is_listed = changes.iter().any(|(id, _)| *id == variant.media_id);
        if !is_listed && variant.original.clip_id == clip_id {
            changes.push((variant.media_id, Change::from_variant(video_id, variant)));
        }
    }

    changes
}

/// The project as it was before a change. A change of an earlier run has no copy of it, so the clip
/// is put back in a copy of the present one.
pub(super) fn project_before(session: &Session, change: &Change) -> Option<Arc<Project>> {
    change.before.clone().or_else(|| {
        let mut project = (**session.project()).clone();
        let clip = change.clip.clone();
        let operations = swap_clip(&project, change.video_id, clip.clip_id, clip).ok()?;
        Operation::Batch { operations }.apply(&mut project).ok()?;
        Some(Arc::new(project))
    })
}

/// The before and after of the newest change of a clip, and the way back. `key` tells apart the
/// places that show the same clip.
pub(super) fn compare_row(
    session: &Entity<Session>,
    jobs: &Entity<Jobs>,
    key: &str,
    clip_id: ClipId,
    cx: &App,
) -> Option<AnyElement> {
    let changes = clip_changes(session.read(cx), jobs.read(cx), clip_id);
    let (_, change) = changes
        .iter()
        .rev()
        .find(|(_, change)| !change.is_extension)?;
    let changed = change.clone();
    let original = change.clone();
    let is_comparing = session.read(cx).compare.is_some();
    let label = if is_comparing {
        tr("Stop comparing", "Закрыть сравнение")
    } else {
        tr("Compare", "Сравнить")
    };
    let back = tr("Back to the original", "Вернуть как было");

    let compared = session.clone();
    let compare = wide_button(
        SharedString::from(format!("compare-{key}-{clip_id}")),
        label,
    )
    .on_click(move |_, window, cx| {
        let before = (!is_comparing)
            .then(|| project_before(compared.read(cx), &changed))
            .flatten();
        if before.is_some() {
            show_clip(&compared, clip_id, window, cx);
        }
        compared.update(cx, |session, cx| session.set_compare(before, cx));
    })
    .child(label);
    let restored = session.clone();
    let restore = act_button(SharedString::from(format!("restore-{key}-{clip_id}")), back)
        .on_click(move |_, window, cx| {
            restored.update(cx, |session, cx| session.set_compare(None, cx));
            let clip = original.clip.clone();
            show_version(&restored, &original, clip, window, cx);
        });

    Some(
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(compare)
            .child(restore)
            .into_any_element(),
    )
}

impl ChatView {
    /// The jobs of this project.
    fn project_jobs<'a>(&self, cx: &'a App) -> impl Iterator<Item = &'a Job> {
        let session = self.session.read(cx);
        let folder = session.folder().to_owned();
        let project_id = session.project().project_id.to_string();

        self.jobs
            .read(cx)
            .list
            .iter()
            .filter(move |job| job.folder == folder && job.belongs_to(&project_id))
    }

    /// The orders of this project that no message on the screen shows, by `task_id`, each with
    /// the number of messages before it.
    pub(super) fn orders(&self, cx: &App) -> Vec<(usize, String)> {
        let exchanges = &self.assistant.read(cx).exchanges;
        let mut orders: Vec<(usize, String)> = Vec::new();
        for job in self.project_jobs(cx) {
            let is_shown = exchanges
                .iter()
                .any(|exchange| exchange.task_id() == job.task_id)
                || orders.iter().any(|(_, task_id)| *task_id == job.task_id);
            if is_shown {
                continue;
            }
            let place = self.order_places.get(&job.task_id);
            let before = place.map_or(self.opened_with, |(before, _)| *before);
            orders.push((before.min(exchanges.len()), job.task_id.clone()));
        }

        orders
    }

    /// The bubble of one order with what its jobs did.
    pub(super) fn order(&self, task_id: &str, cx: &Context<Self>) -> Option<Div> {
        let job = self.project_jobs(cx).find(|job| job.task_id == task_id)?;
        let making = Making::of(&job.order);
        // The description of music is rewritten in the order: the person reads what they typed.
        let typed = self.order_places.get(task_id).map_or_else(
            || SharedString::from(job.order.prompt.clone()),
            |(_, typed)| typed.clone(),
        );
        let bubble = div().flex().justify_end().child(
            div()
                .min_w_0()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(12.0))
                .bg(theme::raised())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(11.0))
                        .text_color(theme::muted())
                        .child(icon(making.mark(), px(14.0), theme::muted()))
                        .child(Making::name_of(&job.order)),
                )
                .child(typed),
        );

        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(8.0))
                .child(bubble)
                .children(self.made(task_id, cx)),
        )
    }

    /// The jobs of one task with their actions: under an order and under a message of the agent.
    pub(super) fn made(&self, task_id: &str, cx: &Context<Self>) -> Vec<AnyElement> {
        let session = self.session.read(cx);
        let folder = session.folder();
        let jobs = self.jobs.read(cx);
        let mine: Vec<&Job> = self
            .project_jobs(cx)
            .filter(|job| job.task_id == task_id)
            .collect();
        if mine.is_empty() {
            return Vec::new();
        }

        // Different jobs of one task look the same without their descriptions.
        let is_mixed = mine.iter().any(|job| {
            job.order.prompt != mine[0].order.prompt || job.order.kind != mine[0].order.kind
        });
        let mut rows: Vec<AnyElement> = Vec::new();
        for job in &mine {
            let State::Done {
                aside,
                library_failed,
                price_increased,
                ..
            } = &job.state
            else {
                rows.push(self.waiting(job, is_mixed, cx));
                continue;
            };
            if let Some(aside) = aside {
                rows.push(aside_note(job, *aside, session.project()).into_any_element());
            }
            if *library_failed {
                let text = tr(
                    "Saved to the project, but not to the library. Save it to the library from Media.",
                    "Сохранено в проекте, но не в библиотеке. Сохраните в библиотеку из «Медиа».",
                );
                let title = job.order.prompt.clone();
                rows.push(card("warning", title, text.into(), Vec::new()).into_any_element());
            }
            if let Some(cost) = price_increased {
                let job_id = job.job_id;
                let close = act_button(("job-price-seen", job_id as usize), tr("Close", "Закрыть"))
                    .on_click(cx.listener(move |chat, _, _, cx| {
                        chat.jobs
                            .update(cx, |jobs, cx| jobs.close_price_note(job_id, cx));
                    }));
                let title = job.order.prompt.clone();
                let text = cost_increased(*cost);
                rows.push(card("warning", title, text, vec![close]).into_any_element());
            }
        }

        // The variants of one order stand together, the rest after them.
        let mut done = jobs.new_variants(folder, task_id);
        for job in &mine {
            if let State::Done { media_id, .. } = job.state
                && !done.contains(&media_id)
            {
                done.push(media_id);
            }
        }
        let results: Vec<(MediaId, &Job)> = done
            .into_iter()
            .filter_map(|media_id| {
                let is_of = |job: &&&Job| matches!(job.state, State::Done { media_id: made, .. } if made == media_id);

                Some((media_id, *mine.iter().find(is_of)?))
            })
            .collect();
        let video_id = session.video_id();
        // A change that was placed, of the video on screen.
        let changes: Vec<&Change> = results
            .iter()
            .filter_map(|(_, job)| job.order.change.as_ref())
            .filter(|change| change.is_placed && change.video_id == video_id)
            .collect();
        let on_clip = changes.last().and_then(|change| {
            let clips = &session.video().clips;
            let clip = clips
                .iter()
                .find(|clip| clip.clip_id == change.clip.clip_id)?;
            Some(clip.media_id)
        });
        let is_listed = |media_id: &MediaId| results.iter().any(|(id, _)| id == media_id);
        let chosen = self
            .chosen_result
            .as_ref()
            .filter(|(task, _)| task == task_id)
            .map(|(_, media_id)| *media_id)
            .or(on_clip)
            .filter(is_listed)
            .or_else(|| {
                let first_picture = results
                    .iter()
                    .find(|(_, job)| matches!(job.order.kind, Kind::Video | Kind::Image));
                first_picture.map(|(media_id, _)| *media_id)
            });

        let mut tiles = Vec::new();
        for &(media_id, job) in &results {
            match job.order.kind {
                Kind::Music | Kind::Effect => {
                    rows.extend(self.sound_row(media_id, job, cx));
                }
                Kind::Video | Kind::Image => {
                    tiles.extend(self.tile(media_id, job, chosen == Some(media_id), cx));
                }
            }
        }
        if !tiles.is_empty() {
            let tiles = div().flex().flex_wrap().gap(px(8.0)).children(tiles);
            rows.push(tiles.into_any_element());
        }
        // The comparison is of the clip of the marked result.
        let compared = results
            .iter()
            .find(|(media_id, _)| chosen == Some(*media_id))
            .and_then(|(_, job)| job.order.change.as_ref())
            .filter(|change| {
                change.is_placed && change.video_id == video_id && !change.is_extension
            });
        rows.extend(compared.and_then(|change| {
            let clip_id = change.clip.clip_id;
            compare_row(&self.session, &self.jobs, task_id, clip_id, cx)
        }));

        rows
    }

    /// A job that has not made its file yet.
    fn waiting(&self, job: &Job, is_mixed: bool, cx: &Context<Self>) -> AnyElement {
        if let Some(question) = question(job, &self.jobs, cx) {
            return fade_in(("question-in", job.job_id), question).into_any_element();
        }
        let job_id = job.job_id;
        let act = |id: &'static str,
                   label: String,
                   action: fn(&mut Jobs, u64, &mut Context<Jobs>)| {
            act_button((id, job_id as usize), label).on_click(cx.listener(move |chat, _, _, cx| {
                chat.cancelling = None;
                chat.jobs.update(cx, |jobs, cx| action(jobs, job_id, cx));
                cx.notify();
            }))
        };
        let ask_first = |id: &'static str, label: &'static str| {
            act_button((id, job_id as usize), label).on_click(cx.listener(move |chat, _, _, cx| {
                chat.cancelling = Some(job_id);
                cx.notify();
            }))
        };
        let remove = || act("job-remove", tr("Remove", "Убрать").into(), Jobs::discard);

        let (mark, text, actions): (&str, String, Vec<Stateful<Div>>) = match &job.state {
            State::Running | State::Failed { is_kept: true, .. }
                if self.cancelling == Some(job_id) =>
            {
                let give_up = act(
                    "job-discard",
                    tr("Give up result", "Отказаться от результата").into(),
                    Jobs::discard,
                );
                let keep = act_button(("job-keep", job_id as usize), tr("Keep", "Оставить"))
                    .on_click(cx.listener(|chat, _, _, cx| {
                        chat.cancelling = None;
                        cx.notify();
                    }));
                (
                    "warning",
                    tr(
                        "It may be paid already. Give up the result?",
                        "Возможно, уже оплачено. Отказаться от результата?",
                    )
                    .into(),
                    vec![give_up, keep],
                )
            }
            State::Running => {
                return div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(spinner(("creating", job_id as usize)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(tr("Creating", "Создаётся"))
                            .children(is_mixed.then(|| muted(job.order.prompt.clone()).truncate())),
                    )
                    .child(ask_first("job-cancel", tr("Cancel", "Отменить")))
                    .into_any_element();
            }
            State::Failed {
                problem,
                cost_micro_dollars,
                is_kept,
            } => {
                let is_kept = *is_kept;
                let model = match &self.jobs.read(cx).access {
                    Access::Ready(catalog) if !is_kept => {
                        let chosen = &cx.global::<Settings>().models;
                        model_for(catalog, chosen, &job.order, job.thoroughness)
                    }
                    _ => None,
                };
                // Money that may be gone is said first, whatever the model can start from.
                let misfit = model.filter(|model| {
                    !matches!(problem, Problem::Lost) && !job.order.fits_frames(model)
                });
                let quote = model.and_then(|model| job.order.quote(model));
                let other = quote
                    .as_ref()
                    .and_then(|quote| job.other_model(quote))
                    .map(str::to_owned);
                // A retry that buys anew says what it costs.
                let again = quote.as_ref().map_or_else(
                    || tr("Retry", "Повторить").to_owned(),
                    |quote| {
                        format!(
                            "{} · {}",
                            tr("Retry", "Повторить"),
                            price_up(total_price(quote.estimate, job.variants))
                        )
                    },
                );
                let kept = if is_kept && !matches!(problem, Problem::Lost) {
                    tr(
                        ". Retry will only try to recover this result",
                        ". Повтор попробует восстановить этот результат",
                    )
                } else {
                    ""
                };
                let cost = match cost_micro_dollars {
                    0 => String::new(),
                    cost => format!(". {} {}", tr("Cost: up to", "Расход: до"), price_up(*cost)),
                };
                let mut actions = vec![if is_kept && !matches!(problem, Problem::Lost) {
                    ask_first("job-remove", tr("Remove", "Убрать"))
                } else {
                    remove()
                }];
                if !matches!(problem, Problem::Lost) && misfit.is_none() {
                    actions.insert(
                        0,
                        act_button(("job-retry", job_id as usize), again).on_click(cx.listener(
                            move |chat, _, _, cx| {
                                chat.cancelling = None;
                                chat.jobs
                                    .update(cx, |jobs, cx| jobs.retry(job_id, quote.clone(), cx));
                                cx.notify();
                            },
                        )),
                    );
                }
                if misfit.is_some()
                    || matches!(
                        problem,
                        Problem::NoKey | Problem::KeyRefused | Problem::NoMoney
                    )
                {
                    let label = tr("Open settings", "Открыть настройки");
                    actions.push(
                        act_button(("job-settings", job_id as usize), label).on_click(cx.listener(
                            |chat, _, window, cx| chat.answer(Answer::Settings, window, cx),
                        )),
                    );
                }
                let text = match (misfit, other) {
                    (Some(model), _) => {
                        format!("{}{cost}", frames_needed(&job.order, &model.name))
                    }
                    (None, Some(model)) => format!(
                        "{}{cost}{kept}\n{} {model}",
                        problem_text(*problem),
                        tr("Another model now:", "Теперь другая модель:")
                    ),
                    (None, None) => format!("{}{cost}{kept}", problem_text(*problem)),
                };
                ("warning", text, actions)
            }
            State::Ask { .. }
            | State::OverLimit { .. }
            | State::CostIncreased { .. }
            | State::Restored { .. }
            | State::Done { .. } => {
                return div().into_any_element();
            }
        };

        card(mark, job.order.prompt.clone(), text, actions).into_any_element()
    }

    /// "Use" for a replacement of a clip, "Insert" for what is not on the timeline yet, and
    /// nothing for a replacement in another video.
    fn put_button(
        &self,
        id: impl Into<ElementId>,
        media_id: MediaId,
        change: Option<&Change>,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let session = self.session.read(cx);
        let video_id = session.video_id();
        if change.is_some_and(|change| change.is_placed && change.video_id != video_id) {
            return None;
        }
        let change = change
            .filter(|change| change.is_placed && !change.is_extension)
            .cloned();
        let video = session.video();
        let is_on_timeline = video.clips.iter().any(|clip| clip.media_id == media_id)
            || video.music.iter().any(|music| music.media_id == media_id)
            || video
                .overlays
                .iter()
                .any(|overlay| overlay.media_id == media_id);
        if change.is_none() && is_on_timeline {
            return None;
        }
        let label = if change.is_some() {
            tr("Use", "Поставить")
        } else {
            tr("Insert", "Вставить")
        };

        Some(
            wide_button(id, label)
                .bg(theme::track())
                .on_click(cx.listener(move |chat, _, window, cx| {
                    // The tile under the button only previews.
                    cx.stop_propagation();
                    if let Some(change) = &change {
                        chat.session
                            .update(cx, |session, cx| session.set_compare(None, cx));
                        use_variant(&chat.session, media_id, change, window, cx);
                        return;
                    }
                    chat.session.update(cx, |session, cx| {
                        let Some(media) = session.project().media(media_id).cloned() else {
                            return;
                        };
                        session.insert_media(&media, None, window, cx);
                    });
                }))
                .child(label),
        )
    }

    fn tile(
        &self,
        media_id: MediaId,
        job: &Job,
        is_chosen: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let session = self.session.read(cx);
        let media = session.project().media(media_id)?;
        let length = (media.kind == MediaKind::Video).then(|| {
            clock_text(media.time_base.ticks_to_micros(media.duration) / MICROS_PER_SECOND)
        });
        let task_id = job.task_id.clone();
        let id = SharedString::from(format!("result-{}", job.job_id));
        let put = is_chosen
            .then(|| {
                let id = SharedString::from(format!("put-{}", job.job_id));
                self.put_button(id, media_id, job.order.change.as_ref(), cx)
            })
            .flatten();
        let tile = variant_picture(session, media_id, id, (TILE_WIDTH, TILE_HEIGHT), is_chosen)?;

        Some(
            tile.on_click(cx.listener(move |chat, _, _, cx| {
                chat.chosen_result = Some((task_id.clone(), media_id));
                chat.session.update(cx, |session, cx| {
                    session.set_compare(None, cx);
                    session.preview_source(media_id, 0, PREVIEW_HEIGHT, cx);
                });
                cx.notify();
            }))
            .children(length.map(|length| {
                div()
                    .absolute()
                    .top(px(8.0))
                    .left(px(8.0))
                    .px(px(4.0))
                    .rounded(px(4.0))
                    .bg(theme::shade())
                    .text_size(px(11.0))
                    .child(length)
            }))
            .children(put.map(|put| {
                div()
                    .absolute()
                    .left(px(8.0))
                    .right(px(8.0))
                    .bottom(px(8.0))
                    .child(put)
            }))
            .into_any_element(),
        )
    }

    fn sound_row(&self, media_id: MediaId, job: &Job, cx: &Context<Self>) -> Option<AnyElement> {
        let session = self.session.read(cx);
        let media = session.project().media(media_id)?;
        let micros = media.time_base.ticks_to_micros(media.duration);
        let kind_name = Making::name_of(&job.order);
        let number = self
            .project_jobs(cx)
            .filter(|other| {
                Making::name_of(&other.order) == kind_name
                    && other.job_id <= job.job_id
                    && matches!(other.state, State::Done { .. })
            })
            .count();
        let name = format!("{kind_name} {number}");
        let is_playing = self
            .listening_to
            .as_ref()
            .is_some_and(|(id, path)| *id == media_id && self.listening.is_playing(path));
        let play_label = if is_playing {
            tr("Stop", "Остановить")
        } else {
            tr("Play", "Слушать")
        };
        let id = SharedString::from(format!("play-{}", job.job_id));
        let play = button(id, format!("{play_label}: {name}"))
            .size(px(24.0))
            .justify_center()
            .child(icon(
                if is_playing { "pause" } else { "play" },
                px(16.0),
                theme::text(),
            ))
            .on_click(cx.listener(move |chat, _, _, cx| chat.play(media_id, micros, cx)));
        let id = SharedString::from(format!("put-{}", job.job_id));
        let put = self.put_button(id, media_id, job.order.change.as_ref(), cx);

        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(theme::raised())
                .child(play)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(div().truncate().child(name))
                        .child(wave(session, media_id, micros)),
                )
                .child(muted(clock_text(micros / MICROS_PER_SECOND)))
                .children(put.map(|put| div().flex_none().w(px(76.0)).child(put)))
                .into_any_element(),
        )
    }

    /// Plays or stops a sound. Its file is resolved and checked off the UI thread.
    fn play(&mut self, media_id: MediaId, micros: i64, cx: &mut Context<Self>) {
        // A newer press drops a look that still runs; on the same sound it only cancels.
        let was_finding = self.finding_sound.take().map(|(id, _)| id);
        if was_finding == Some(media_id) {
            return;
        }
        if let Some((playing, path)) = &self.listening_to
            && *playing == media_id
            && self.listening.is_playing(path)
        {
            let path = path.clone();
            self.listening
                .toggle(path, micros, |chat: &mut Self| &mut chat.listening, cx);
            return;
        }
        let session = self.session.read(cx);
        let Some(media) = session.project().media(media_id) else {
            return;
        };
        let (folder, file) = (session.folder().to_owned(), media.file.clone());

        let task = cx.spawn(async move |chat, cx| {
            let found = cx
                .background_spawn(async move {
                    media_path(&folder, &file).filter(|path| path.is_file())
                })
                .await;
            let _ = chat.update(cx, |chat, cx| {
                chat.finding_sound = None;
                let Some(path) = found else {
                    chat.session.update(cx, |session, cx| {
                        let text = tr(
                            "The file is missing. Put it back into the project folder",
                            "Файла нет на месте. Верните его в папку проекта",
                        );
                        session.message = Some(text.into());
                        cx.notify();
                    });
                    return;
                };
                chat.listening_to = Some((media_id, path.clone()));
                chat.listening
                    .toggle(path, micros, |chat: &mut Self| &mut chat.listening, cx);
            });
        });
        self.finding_sound = Some((media_id, task));
    }

    /// A card with a price on it needs the key and the models, also when the form never opened.
    pub(super) fn look_for_key(&mut self, cx: &mut Context<Self>) {
        let key_changes = KEY_CHANGES.load(Ordering::Relaxed);
        if self.key_changes == Some(key_changes) {
            return;
        }
        let has_waiting = self
            .project_jobs(cx)
            .any(|job| !matches!(job.state, State::Done { .. }));
        if has_waiting {
            self.key_changes = Some(key_changes);
            self.jobs.update(cx, |jobs, cx| jobs.refresh(cx));
        }
    }
}
