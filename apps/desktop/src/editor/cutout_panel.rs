use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use editor_core::{MediaId, MediaKind, Operation, Target};
use editor_engine::cut_out_ranges;
use editor_media::{CutOutProgress, MaskCache, UsedRange, make_masks};
use gpui::{
    AnyElement, App, Context, Div, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
};

use crate::cutout_model::{OpenModel, model};
use crate::language::tr;
use crate::parts::wide_button;
use crate::session::Session;
use crate::theme;

const POLL_MILLIS: u64 = 500;
// Measured on an integrated graphics card; the panel says that it can take longer.
const WORK_SECONDS_PER_SECOND: f32 = 8.0;

/// What a job was started for: a source and the ticks of it that are shown.
type Wanted = Vec<(MediaId, i64, i64)>;

struct Running {
    wanted: Wanted,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<CutOutProgress>>>,
    result: Receiver<anyhow::Result<bool>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Work {
    Idle,
    Running(Running),
    /// Cancelled or failed: the person says when to go on.
    Stopped {
        is_failed: bool,
    },
    Done(Wanted),
}

/// The person cut-out of the selected clip or overlay, and the job that makes its masks.
pub struct CutOutPanel {
    session: gpui::Entity<Session>,
    work: Work,
    polling: Option<Task<()>>,
    _changed: [Subscription; 2],
}

struct Subject {
    target: Target,
    is_cut_out: bool,
    seconds: f32,
}

impl CutOutPanel {
    pub fn new(
        session: gpui::Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let playback = session.read(cx).playback.clone();
        let changed = [
            cx.observe_in(&session, window, |panel, _, window, cx| {
                panel.follow(window, cx);
                cx.notify();
            }),
            cx.observe(&playback, |_, playback, cx| {
                if !playback.read(cx).is_playing() {
                    cx.notify();
                }
            }),
        ];
        let mut panel = Self {
            session,
            work: Work::Idle,
            polling: None,
            _changed: changed,
        };
        panel.follow(window, cx);

        panel
    }

    fn ranges(&self, cx: &App) -> (PathBuf, Vec<UsedRange>) {
        let session = self.session.read(cx);
        let folder = session.folder().to_path_buf();
        let ranges = cut_out_ranges(&folder, session.project(), session.video_id());

        (folder, ranges)
    }

    /// Starts the job when the video shows something cut out that was not made yet.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = model() else {
            return;
        };
        let (folder, ranges) = self.ranges(cx);
        if ranges.is_empty() {
            self.work = Work::Idle;
            return;
        }
        let wanted: Wanted = ranges
            .iter()
            .map(|range| (range.media_id, range.from, range.to))
            .collect();
        let is_due = match &self.work {
            Work::Idle => true,
            Work::Done(made) => *made != wanted,
            Work::Running(_) | Work::Stopped { .. } => false,
        };
        if is_due {
            self.start(open, folder, ranges, wanted, window, cx);
        }
    }

    fn start(
        &mut self,
        open: OpenModel,
        folder: PathBuf,
        ranges: Vec<UsedRange>,
        wanted: Wanted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(None));
        let (sender, result) = mpsc::channel();
        let (cancelled, shared) = (cancel.clone(), progress.clone());
        thread::spawn(move || {
            let made = open().and_then(|mut model| {
                let cache = MaskCache::of_project(&folder);
                make_masks(&cache, &ranges, &mut *model, &cancelled, &mut |now| {
                    *shared.lock().unwrap_or_else(PoisonError::into_inner) = Some(now);
                })
            });
            if let Err(error) = &made {
                tracing::warn!(error = format!("{error:#}"), "the cut-out failed");
            }
            let _ = sender.send(made);
        });
        self.work = Work::Running(Running {
            wanted,
            cancel,
            progress,
            result,
        });
        self.polling = Some(cx.spawn_in(window, async move |panel, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(POLL_MILLIS))
                    .await;
                let is_running = panel.update_in(cx, |panel, window, cx| panel.poll(window, cx));
                if !is_running.unwrap_or(false) {
                    return;
                }
            }
        }));
        cx.notify();
    }

    /// `false` once there is nothing left to watch.
    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Work::Running(running) = &self.work else {
            return false;
        };
        cx.notify();
        let made = match running.result.try_recv() {
            Ok(made) => made,
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => Ok(false),
        };
        match made {
            Ok(true) => {
                self.work = Work::Done(running.wanted.clone());
                self.redraw(window, cx);
                // What was cut out while this ran is made now.
                self.follow(window, cx);
            }
            Ok(false) => self.work = Work::Stopped { is_failed: false },
            Err(_) => self.work = Work::Stopped { is_failed: true },
        }

        // A job that `follow` started watches itself.
        false
    }

    /// The still picture was drawn without the masks that are there now.
    fn redraw(&self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let (project, video_id) = (session.project().clone(), session.video_id());
        let playback = session.playback.clone();
        playback.update(cx, |playback, cx| {
            if !playback.is_playing() {
                playback.set_project(project, video_id, window, cx);
            }
        });
    }

    fn subject(&self, cx: &App) -> Option<Subject> {
        let session = self.session.read(cx);
        let rate = session.video().frame_rate;
        let seconds = |frames| rate.frames_to_micros(frames) as f32 / 1_000_000.0;
        if let Some(overlay) = session.selected_overlay() {
            return Some(Subject {
                target: Target::OverlayId(overlay.overlay_id),
                is_cut_out: overlay.is_cut_out,
                seconds: seconds(overlay.duration),
            });
        }
        let clip = session.current_clip(cx)?.clip;
        let is_still = session
            .project()
            .media(clip.media_id)
            .is_some_and(|media| media.kind == MediaKind::Image);
        let shown = seconds(clip.duration) * clip.speed_percent as f32 / 100.0;

        Some(Subject {
            target: Target::ClipId(clip.clip_id),
            is_cut_out: clip.is_cut_out,
            seconds: if is_still { 0.0 } else { shown },
        })
    }

    fn set(&self, target: Target, is_cut_out: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.compare = None;
            let video_id = session.video_id();
            let operation = Operation::SetCutOut {
                video_id,
                target,
                is_cut_out,
            };
            session.apply(operation, window, cx);
        });
    }

    fn compare(&self, target: Target, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            if session.compare.take().is_none() {
                let mut before = session.project().as_ref().clone();
                let video_id = session.video_id();
                let video = before
                    .videos
                    .iter_mut()
                    .find(|video| video.video_id == video_id);
                if let Some(video) = video {
                    let clips = video.clips.iter_mut();
                    for clip in clips.filter(|clip| Target::ClipId(clip.clip_id) == target) {
                        clip.is_cut_out = false;
                        clip.background = None;
                    }
                    let overlays = video.overlays.iter_mut();
                    for overlay in
                        overlays.filter(|shown| Target::OverlayId(shown.overlay_id) == target)
                    {
                        overlay.is_cut_out = false;
                    }
                    session.compare = Some(before.into());
                }
            }
            cx.notify();
        });
    }

    /// The state of the job, and the one button that goes with it.
    fn status(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if model().is_none() {
            return vec![note(tr(
                "This build cannot cut a person out. If the video does not export, return the \
                 background.",
                "Эта сборка не умеет вырезать человека. Если видео не экспортируется, верните фон.",
            ))];
        }
        match &self.work {
            Work::Running(running) => {
                let now = *running
                    .progress
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let cancel = tr("Cancel", "Отменить");
                let button = wide_button("cut-out-cancel", cancel)
                    .child(cancel)
                    .on_click(cx.listener(|panel, _, _, cx| {
                        if let Work::Running(running) = &panel.work {
                            running.cancel.store(true, Ordering::Relaxed);
                        }
                        panel.work = Work::Stopped { is_failed: false };
                        cx.notify();
                    }));

                vec![
                    text(progress_text(now)),
                    note(tr(
                        "You can keep editing while it runs.",
                        "Пока идёт работа, можно монтировать дальше.",
                    )),
                    button.into_any_element(),
                ]
            }
            Work::Stopped { is_failed } => {
                let (said, label) = if *is_failed {
                    (
                        tr("The cut-out failed.", "Вырезать не получилось."),
                        tr("Try again", "Повторить"),
                    )
                } else {
                    (
                        tr("The cut-out is paused.", "Вырезание остановлено."),
                        tr("Continue", "Продолжить"),
                    )
                };
                let button = wide_button("cut-out-continue", label)
                    .child(label)
                    .on_click(cx.listener(|panel, _, window, cx| {
                        panel.work = Work::Idle;
                        panel.follow(window, cx);
                    }));

                vec![
                    text(said.into()),
                    note(tr(
                        "The video cannot be exported until it is finished.",
                        "Пока вырезание не закончено, видео нельзя экспортировать.",
                    )),
                    button.into_any_element(),
                ]
            }
            Work::Idle | Work::Done(_) => vec![text(
                tr("✓ The person is cut out", "✓ Человек вырезан").into(),
            )],
        }
    }
}

fn text(said: SharedString) -> AnyElement {
    div().child(said).into_any_element()
}

fn note(said: &'static str) -> AnyElement {
    div()
        .text_color(theme::muted())
        .child(said)
        .into_any_element()
}

fn about(seconds: f32) -> String {
    let minutes = (seconds / 60.0).round() as u32;
    if minutes == 0 {
        return tr("less than a minute", "меньше минуты").to_owned();
    }

    format!("{} {minutes} {}", tr("about", "около"), tr("min", "мин"))
}

fn progress_text(now: Option<CutOutProgress>) -> SharedString {
    let Some(now) = now else {
        return tr("Getting ready…", "Готовим…").into();
    };
    let done = format!(
        "{}: {} %",
        tr("Cutting out", "Вырезаем"),
        (now.share * 100.0) as u32
    );
    match now.left {
        Some(left) => format!(
            "{done} · {} {}",
            tr("left:", "осталось"),
            about(left.as_secs_f32())
        ),
        None => done,
    }
    .into()
}

fn column() -> Div {
    div().flex().flex_col().gap_3()
}

impl Render for CutOutPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(subject) = self.subject(cx) else {
            return column().child(note(tr("Add a video first", "Сначала добавьте видео")));
        };
        let target = subject.target;

        if !subject.is_cut_out {
            if model().is_none() {
                return column().child(note(tr(
                    "Cutting out a person is not in this build.",
                    "В этой сборке нет вырезания человека.",
                )));
            }
            let label = tr("Cut out the person", "Вырезать человека");
            let button = wide_button("cut-out-start", label)
                .child(label)
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.set(target, true, window, cx);
                }));
            let estimate = format!(
                "{}: {}. {}",
                tr("Time", "Время"),
                about(subject.seconds * WORK_SECONDS_PER_SECOND),
                tr(
                    "Longer on a slower or busy computer and when hands move fast. \
                     You can keep editing.",
                    "Дольше на слабом или занятом компьютере и когда руки движутся быстро. \
                     Монтировать можно дальше.",
                )
            );
            return column()
                .child(button)
                .child(div().text_color(theme::muted()).child(estimate));
        }

        let compare_label = if self.session.read(cx).compare.is_some() {
            tr("Stop comparing", "Не сравнивать")
        } else {
            tr("Compare with the original", "Сравнить с оригиналом")
        };
        let compare = wide_button("cut-out-compare", compare_label)
            .child(compare_label)
            .on_click(cx.listener(move |panel, _, _, cx| panel.compare(target, cx)));
        let back = tr("Return the background", "Вернуть фон");
        let back = wide_button("cut-out-back", back)
            .child(back)
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.set(target, false, window, cx);
            }));
        let behind = matches!(target, Target::ClipId(_)).then(|| {
            note(tr(
                "What is behind the person is chosen in the clip settings: More, Behind the clip.",
                "Что за человеком, выбирается в настройках клипа: «Ещё», «Позади клипа».",
            ))
        });

        column()
            .children(self.status(cx))
            .child(compare)
            .child(back)
            .children(behind)
    }
}
