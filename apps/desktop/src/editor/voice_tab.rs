use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use editor_core::{ClipId, Operation, SoundItem, Video, VideoId};
use editor_engine::{RecordFailure, Recording};
use editor_media::even_loudness;
use gpui::accesskit::Role;
use gpui::{
    AppContext, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::*, px,
    relative,
};

use super::property_parts::switch_row;
use crate::files::{new_recording, recorded_media};
use crate::language::tr;
use crate::parts::{clock_text, icon, wide_button};
use crate::projects::plural;
use crate::session::Session;
use crate::theme;

const COUNT_FROM: u64 = 3;
const LOOK_AGAIN: Duration = Duration::from_millis(50);
/// More quiet clips than this are counted, not named.
const MAX_NAMED_CLIPS: usize = 4;

enum Take {
    Idle,
    CountingIn(u64, VideoId),
    Recording {
        recording: Recording,
        path: PathBuf,
        /// The playhead when it began, where the voice goes.
        at_frame: i64,
        video_id: VideoId,
    },
    Saving,
}

/// Recording a voice. Only a person starts it: there is no tool for the agent.
pub struct VoiceTab {
    session: Entity<Session>,
    take: Take,
    failure: Option<RecordFailure>,
    /// Dropped to give up a count-in.
    clock: Option<Task<()>>,
    is_measuring: bool,
    /// What the last evening of the loudness could not do.
    evened: Option<String>,
    _session_changed: Subscription,
}

impl VoiceTab {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        Self {
            _session_changed: cx.observe(&session, |tab, session, cx| {
                // A countdown belongs to the video it was started in.
                if let Take::CountingIn(_, video_id) = tab.take
                    && session.read(cx).video_id() != video_id
                {
                    tab.clock = None;
                    tab.take = Take::Idle;
                }
                cx.notify();
            }),
            session,
            take: Take::Idle,
            failure: None,
            clock: None,
            is_measuring: false,
            evened: None,
        }
    }

    fn count_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.failure = None;
        let video_id = self.session.read(cx).video_id();
        self.take = Take::CountingIn(COUNT_FROM, video_id);
        self.clock = Some(cx.spawn_in(window, async move |tab, cx| {
            for left in (0..COUNT_FROM).rev() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = tab.update_in(cx, |tab, window, cx| {
                    if left > 0 {
                        tab.take = Take::CountingIn(left, video_id);
                        cx.notify();
                    } else {
                        tab.record(window, cx);
                    }
                });
            }
        }));
        cx.notify();
    }

    fn record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let at_frame = session.playback.read(cx).frame();
        let video_id = session.video_id();
        let started = new_recording(session.folder()).and_then(|path| {
            let recording = Recording::start(path.clone())?;
            Ok((recording, path))
        });
        let Ok((recording, path)) = started else {
            self.take = Take::Idle;
            self.failure = Some(RecordFailure::Disk);
            cx.notify();
            return;
        };

        let playback = self.session.read(cx).playback.clone();
        playback.update(cx, |playback, cx| playback.start_dubbing(window, cx));
        self.session.update(cx, |session, cx| {
            session.voice_take = Some(path.clone());
            cx.notify();
        });
        self.take = Take::Recording {
            recording,
            path,
            at_frame,
            video_id,
        };
        // A new task replaces the count-in, which has done its work.
        self.clock = Some(cx.spawn_in(window, async move |tab, cx| {
            loop {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let is_going = tab.update_in(cx, |tab, window, cx| {
                    let Take::Recording {
                        recording,
                        video_id,
                        ..
                    } = &tab.take
                    else {
                        return false;
                    };
                    let playback = tab.session.read(cx).playback.clone();
                    let is_stop_asked = playback
                        .read(cx)
                        .dubbing
                        .as_ref()
                        .is_some_and(|dubbing| dubbing.is_stop_asked);
                    // Another video was opened: the take belongs to the one left.
                    let is_left = tab.session.read(cx).video_id() != *video_id;
                    let is_over = is_stop_asked || is_left || recording.is_over();
                    // The counter goes on also when the picture has reached its end.
                    playback.update(cx, |_, cx| cx.notify());
                    if is_over {
                        tab.save(window, cx);
                    }
                    cx.notify();
                    !is_over
                });
                if !matches!(is_going, Ok(true)) {
                    return;
                }
            }
        }));
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Take::Recording {
            recording,
            path,
            at_frame,
            video_id,
        } = std::mem::replace(&mut self.take, Take::Saving)
        else {
            return;
        };
        let playback = self.session.read(cx).playback.clone();
        playback.update(cx, |playback, cx| playback.stop_dubbing(window, cx));
        let name = tr("Voice", "Голос").to_string();
        let saved = cx.background_spawn(async move {
            let failure = recording.finish().err();
            let media = recorded_media(&path, name);
            if media.is_none() {
                let _ = std::fs::remove_file(&path);
            }
            (media, failure)
        });
        cx.spawn_in(window, async move |tab, cx| {
            let (media, failure) = saved.await;
            let _ = tab.update_in(cx, |tab, window, cx| {
                tab.take = Take::Idle;
                tab.failure = failure;
                tab.session.update(cx, |session, cx| {
                    // Gone when the person left without it, and then its file is removed.
                    let is_wanted = session.voice_take.take().is_some();
                    if let Some(media) = media
                        && is_wanted
                    {
                        session.add_recording(video_id, media, at_frame, window, cx);
                    }
                    cx.notify();
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Brings the quiet clips up to the loudest one, as one step.
    fn even(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let (folder, project) = (session.folder().to_owned(), session.project().clone());
        let video_id = session.video_id();
        let clip_ids: Vec<ClipId> = session
            .video()
            .clips
            .iter()
            .map(|clip| clip.clip_id)
            .collect();
        self.is_measuring = true;
        self.evened = None;
        let measured = cx.background_spawn(async move {
            let never = AtomicBool::new(false);
            let evened = even_loudness(&folder, &project, video_id, &clip_ids, &never);
            (evened, clip_ids)
        });
        cx.spawn_in(window, async move |tab, cx| {
            let (measured, clip_ids) = measured.await;
            let _ = tab.update_in(cx, |tab, window, cx| {
                tab.is_measuring = false;
                tab.evened = match measured {
                    Ok(evened) => {
                        let text = match (&evened.operation, evened.short.len()) {
                            (None, 0) => Some(
                                tr("The clips are even already", "Клипы уже звучат ровно")
                                    .to_string(),
                            ),
                            (_, 0) => None,
                            _ => {
                                let numbers: Vec<usize> = evened
                                    .short
                                    .iter()
                                    .filter_map(|(short_id, _)| {
                                        clip_ids.iter().position(|clip_id| clip_id == short_id)
                                    })
                                    .map(|index| index + 1)
                                    .collect();
                                Some(still_quieter(&numbers))
                            }
                        };
                        if let Some(operation) = evened.operation {
                            tab.session.update(cx, |session, cx| {
                                session.apply(operation, window, cx);
                            });
                        }
                        text
                    }
                    Err(error) => {
                        tracing::info!(error = format!("{error:#}"), "cannot even the loudness");
                        Some(
                            tr(
                                "Add at least two clips with sound",
                                "Нужно хотя бы два клипа со звуком",
                            )
                            .to_string(),
                        )
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn evening(&self, cx: &mut Context<Self>) -> Div {
        let name = if self.is_measuring {
            tr("Measuring the clips…", "Измеряю клипы…")
        } else {
            tr("Even the loudness of clips", "Выровнять громкость клипов")
        };
        let is_busy = self.is_measuring;
        let button = wide_button("voice-even", name)
            .when(is_busy, |button| button.opacity(0.4))
            .on_click(cx.listener(move |tab, _, window, cx| {
                if !is_busy {
                    tab.even(window, cx);
                }
            }))
            .child(name);
        let result = self.evened.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(button)
            .children(result.map(|result| div().text_color(theme::muted()).child(result)))
    }

    /// One switch for every voice of the video, as one step.
    fn noise(&self, video: &Video) -> Div {
        let video_id = video.video_id;
        let project = self.session.clone();
        let items: Vec<(SoundItem, bool)> = video
            .clips
            .iter()
            .map(|clip| (SoundItem::ClipId(clip.clip_id), clip.is_denoised))
            .chain(
                video
                    .music
                    .iter()
                    .filter(|music| music.is_voice)
                    .map(|music| (SoundItem::MusicId(music.music_id), music.is_denoised)),
            )
            .collect();
        let is_on = !items.is_empty() && items.iter().all(|&(_, is_denoised)| is_denoised);
        let operations: Vec<Operation> = items
            .iter()
            .filter(|&&(_, is_denoised)| is_denoised == is_on)
            .map(|&(item, _)| Operation::SetDenoised {
                video_id,
                item,
                is_denoised: !is_on,
            })
            .collect();

        switch_row(
            "voice-denoise",
            tr("Remove noise", "Убрать шум"),
            is_on,
            None::<Div>,
            move |_, window, cx| {
                if operations.is_empty() {
                    return;
                }
                let operation = Operation::Batch {
                    operations: operations.clone(),
                };
                project.update(cx, |session, cx| {
                    session.apply(operation, window, cx);
                });
            },
        )
    }

    fn take_view(&self, has_video: bool, cx: &mut Context<Self>) -> Div {
        match &self.take {
            Take::Idle => {
                let start = wide_button("record-voice", tr("Record voice", "Записать голос"))
                    .when(!has_video, |button| button.opacity(0.4))
                    .on_click(cx.listener(move |tab, _, window, cx| {
                        if has_video {
                            tab.count_in(window, cx);
                        }
                    }))
                    .child(icon("mic", px(16.0), theme::text()))
                    .child(tr("Record voice", "Записать голос"));
                let hint = (!has_video).then_some(tr(
                    "Add a video first, the voice goes under it",
                    "Сначала добавьте видео, голос ляжет под него",
                ));
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(start)
                    .children(hint.map(|hint| div().text_color(theme::muted()).child(hint)))
            }
            Take::CountingIn(left, _) => {
                let cancel = wide_button("record-cancel", tr("Cancel", "Отмена"))
                    .on_click(cx.listener(|tab, _, _, cx| {
                        tab.clock = None;
                        tab.take = Take::Idle;
                        cx.notify();
                    }))
                    .child(tr("Cancel", "Отмена"));
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(tr("Recording starts in", "Запись начнётся через"))
                    .child(
                        div()
                            .text_size(px(48.0))
                            .line_height(px(56.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(left.to_string()),
                    )
                    .child(cancel)
            }
            Take::Recording { recording, .. } => {
                let playback = self.session.read(cx).playback.read(cx);
                let seconds = playback
                    .dubbing
                    .as_ref()
                    .map_or(0, |dubbing| dubbing.since.elapsed().as_secs() as i64);
                let level = recording.level().clamp(0.0, 1.0);
                let meter = div()
                    .id("record-level")
                    .role(Role::Meter)
                    .aria_label(tr("Microphone level", "Уровень микрофона"))
                    .h(px(6.0))
                    .w_full()
                    .rounded(px(3.0))
                    .bg(theme::track())
                    .child(
                        div()
                            .h_full()
                            .w(relative(level.sqrt()))
                            .rounded(px(3.0))
                            .bg(theme::accent()),
                    );
                let stop = wide_button("record-stop", tr("Stop recording", "Остановить запись"))
                    .on_click(cx.listener(|tab, _, window, cx| tab.save(window, cx)))
                    .child(tr("Stop", "Стоп"));
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon("mic", px(16.0), theme::accent()))
                            .child(div().flex_1().child(tr("Recording", "Идёт запись")))
                            .child(clock_text(seconds)),
                    )
                    .child(meter)
                    .child(stop)
            }
            Take::Saving => div()
                .text_color(theme::muted())
                .child(tr("Saving the recording…", "Сохраняю запись…")),
        }
    }
}

/// `numbers` are the places of the clips on the timeline, the first one is 1.
fn still_quieter(numbers: &[usize]) -> String {
    let named: Vec<String> = numbers.iter().map(usize::to_string).collect();
    match numbers.len() {
        1 => format!(
            "{} {} {}",
            tr("Clip", "Клип"),
            named[0],
            tr(
                "is still quieter than the others. Turn the louder clips down",
                "всё ещё тише остальных. Сделайте остальные тише"
            )
        ),
        count if count <= MAX_NAMED_CLIPS => format!(
            "{} {} {}",
            tr("Clips", "Клипы"),
            named.join(", "),
            tr(
                "are still quieter than the others. Turn the louder clips down",
                "всё ещё тише остальных. Сделайте остальные тише"
            )
        ),
        count => format!(
            "{count} {} {}",
            tr(
                "clips are",
                plural(count as u64, ["клип", "клипа", "клипов"])
            ),
            tr(
                "still quieter than the others. Turn the louder clips down",
                "всё ещё тише остальных. Сделайте остальные тише"
            )
        ),
    }
}

pub(super) fn failure_text(failure: RecordFailure) -> &'static str {
    match failure {
        RecordFailure::NoMicrophone => tr(
            "No microphone found. Connect one and try again",
            "Микрофон не найден. Подключите его и попробуйте снова",
        ),
        RecordFailure::Refused => tr(
            "The microphone did not open. Allow access in the system settings and try again",
            "Микрофон не открылся. Разрешите доступ в настройках системы и попробуйте снова",
        ),
        RecordFailure::Lost => tr(
            "The microphone was disconnected, and what you said until then is kept. Connect it and record again",
            "Микрофон отключился, сказанное до этого сохранено. Подключите его и запишите снова",
        ),
        RecordFailure::Disk => tr(
            "The recording could not be saved. Free up disk space and try again",
            "Не удалось сохранить запись. Освободите место на диске и попробуйте снова",
        ),
    }
}

impl Render for VoiceTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let video = self.session.read(cx).video();
        let has_video = video.duration() > 0;
        let noise = self.noise(video);
        let evening = self.evening(cx);
        let failure = self.failure.map(|failure| {
            div()
                .flex()
                .gap(px(8.0))
                .child(icon("warning", px(16.0), theme::text()))
                .child(div().flex_1().min_w_0().child(failure_text(failure)))
        });

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(noise)
            .child(evening)
            .child(div().h(px(1.0)).bg(theme::line()))
            .child(self.take_view(has_video, cx))
            .children(failure)
    }
}
