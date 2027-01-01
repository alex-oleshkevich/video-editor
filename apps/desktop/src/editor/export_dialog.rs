use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use editor_core::{
    Finding, MediaId, MediaKind, Operation, Platform, Problem, Project, VideoId, slow_fast_captions,
};
use editor_engine::{
    ExportFailure, ExportReadFailure, ExportStatus, PartsCut, PictureSize, VideoParts,
    cover_picture, sample_picture_size, timed_parts, video_pictures,
};
use editor_media::{
    AudioCodec, Content, ExportSettings, VideoCodec, give_memory_back, is_software_av1,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, FocusHandle, Focusable,
    FontWeight, InteractiveElement, IntoElement, ObjectFit, ParentElement, Render, RenderImage,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task,
    WeakEntity, Window, div, img, prelude::*, px, relative,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    tooltip::Tooltip,
};

use super::export_choice::{
    AUDIO_KILOBITS, ExportChoice, FRAME_RATES, SHORT_SIDES, VIDEO_MEGABITS, YOUTUBE, name_problem,
    size,
};
use super::export_fields::{
    CONTROL_WIDTH, Choice, ChoiceField, ITEM_HEIGHT, LIST_WIDTH, OpenList, row,
};
use super::{
    CloseTop, ConfirmDialog, DIALOG_KEY_CONTEXT, EditorView, NextControl, PreviousControl,
    move_dialog_focus,
};
use crate::files::{self, render_image};
use crate::language::{Label, Language, tr};
use crate::parts::{
    Slider, clock_text, icon, icon_button, popover_surface, quiet_button, raised_button, switch,
    window_room,
};
use crate::projects::plural;
use crate::review::{self, Remark};
use crate::session::{ExportFiles, ExportState, Session, lost_source};
use crate::settings::Settings;
use crate::theme;

const DIALOG_WIDTH: f32 = 560.0;
const WINDOW_MARGIN: f32 = 80.0;
const MICROS_PER_SECOND: i64 = 1_000_000;
const REMARK_HEIGHT: f32 = 32.0;
const MAX_REMARKS_VISIBLE: f32 = 3.5;
const SMALL_BUTTON_HEIGHT: f32 = 26.0;
const SECTION_GAP: f32 = 8.0;
const MAX_REMARKS_SHOWN: usize = 3;
const EDGE: f32 = 23.0;
const BUTTON_HEIGHT: f32 = 40.0;
const FIELD_WIDTH: f32 = 232.0;
const PLATFORM_ROW_HEIGHT: f32 = 36.0;
const PLATFORM_LABEL_INSET: f32 = 24.0;
const SECONDS_PER_MINUTE: u32 = 60;
const MICROS_PER_MILLISECOND: i64 = 1_000;
const COVER_WIDTH: f32 = 52.0;
const COVER_HEIGHT: f32 = 56.0;
const COVER_GAP: f32 = 8.0;
const QUEUE_WIDTH: f32 = 316.0;
const BYTES_PER_MEGABYTE: u64 = 1_000_000;
// A dragged slider asks for a new sample at every step.
const SAMPLE_DELAY: Duration = Duration::from_millis(300);
static WRITE_PROBE: AtomicUsize = AtomicUsize::new(0);

const CONTENTS: [(Content, Label); 5] = [
    (
        Content::VideoWithSound,
        Label("Video and sound", "Видео со звуком"),
    ),
    (Content::VideoOnly, Label("Video only", "Видео без звука")),
    (Content::SoundOnly, Label("Sound only", "Только звук")),
    (Content::Png, Label("Frame, PNG", "Кадр, PNG")),
    (Content::Jpeg, Label("Frame, JPEG", "Кадр, JPEG")),
];
const CODECS: [(VideoCodec, &str); 4] = [
    (VideoCodec::H264, "H.264"),
    (VideoCodec::Hevc, "HEVC"),
    (VideoCodec::Av1, "AV1"),
    (VideoCodec::Vp9, "VP9"),
];
const AUDIO_CODECS: [(AudioCodec, &str); 2] =
    [(AudioCodec::Aac, "AAC"), (AudioCodec::Opus, "Opus")];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Content,
    Size,
    FrameRate,
    Codec,
    BitRate,
    AudioCodec,
    AudioBitRate,
}

const FIELD_COUNT: usize = 7;

/// A codec, a size and HDR: what an encoder is tried with.
type Trial = (VideoCodec, u32, u32, bool);

/// What the settings really cost on this video, tried on a few pieces of it.
struct SizeSample {
    of: SampleOf,
    picture: Sampled,
    is_wanted: Arc<AtomicBool>,
    _task: Task<()>,
}

enum Sampled {
    Running,
    /// `None` when the pieces could not be tried.
    Done(Option<PictureSize>),
}

/// Everything that changes what a frame of the picture costs.
struct SampleOf {
    project: Arc<Project>,
    video_id: VideoId,
    settings: (VideoCodec, u32, u32, u32, u32, u32, Option<u64>, bool),
}

impl PartialEq for SampleOf {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.project, &other.project)
            && self.video_id == other.video_id
            && self.settings == other.settings
    }
}

impl Drop for SizeSample {
    fn drop(&mut self) {
        self.is_wanted.store(false, Ordering::Relaxed);
    }
}

pub struct ExportDialog {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    focus: FocusHandle,
    is_custom: bool,
    is_chosen: [bool; Platform::ALL.len()],
    choice: ExportChoice,
    name: Entity<InputState>,
    fields: [FocusHandle; FIELD_COUNT],
    open: Option<(Field, OpenList)>,
    /// The other field the dialog changed to keep the pair possible.
    correction: Option<Label>,
    target: Option<PathBuf>,
    is_folder_writable: Option<bool>,
    folder_check: Option<Task<()>>,
    cover: Option<Arc<RenderImage>>,
    cover_job: Option<Task<()>>,
    size_sample: Option<SizeSample>,
    choosing_cover: bool,
    cover_refused: bool,
    /// The parts Stories takes a long video in; `None` while the pauses are read.
    stories: Option<VideoParts>,
    /// The person does not wait for the pauses.
    is_by_time: bool,
    analysis_revision: usize,
    /// The check before export of the project as it was when it ran.
    remarks: Vec<Remark>,
    /// The frame and the name of a file of the video that is gone.
    lost: Option<(i64, String)>,
    is_all_remarks: bool,
    checked: Arc<Project>,
    check_job: Option<Task<()>>,
    _session_changed: Subscription,
    _name_changed: Subscription,
}

impl ExportDialog {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        // A video name may be longer than a file name may be.
        let video_name = files::safe_name(&session.read(cx).video().name);
        let name = cx.new(|cx| InputState::new(window, cx).default_value(video_name));
        let _name_changed = cx.subscribe(&name, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });

        let _session_changed = cx.observe(&session, |dialog, session, cx| {
            let revision = session.read(cx).analysis_revision;
            let changed = !Arc::ptr_eq(&dialog.checked, session.read(cx).project());
            if changed {
                dialog.stories = None;
                dialog.check(cx);
            }
            if changed || dialog.analysis_revision != revision {
                dialog.analysis_revision = revision;
                dialog.find_stories_parts(cx);
            }
            cx.notify();
        });
        let analysis_revision = session.read(cx).analysis_revision;
        let is_chosen = first_chosen(session.read(cx), cx);
        let checked = session.read(cx).project().clone();
        let target = cx
            .global::<Settings>()
            .export_folders
            .get(&checked.project_id);
        let target = target
            .filter(|target| **target != session.read(cx).folder().join(files::RENDERS))
            .cloned();

        let mut dialog = Self {
            session,
            editor,
            focus,
            is_custom: false,
            is_chosen,
            choice: cx.global::<Settings>().export.clone(),
            name,
            fields: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            open: None,
            correction: None,
            target,
            is_folder_writable: None,
            folder_check: None,
            cover: None,
            cover_job: None,
            size_sample: None,
            choosing_cover: false,
            cover_refused: false,
            stories: None,
            is_by_time: false,
            analysis_revision,
            remarks: Vec::new(),
            lost: None,
            is_all_remarks: false,
            checked,
            check_job: None,
            _session_changed,
            _name_changed,
        };
        editor_media::forget_failed_trials();
        dialog.try_encoders(cx);
        dialog.check_folder(false, window, cx);
        dialog.find_stories_parts(cx);
        dialog.check(cx);
        dialog
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        self.load_cover(cx);
        let session = self.session.read(cx);
        let folder = session.folder().to_owned();
        let (project, video_id) = (session.project().clone(), session.video_id());
        let platforms = cx.global::<Settings>().platforms.clone();
        self.checked = project.clone();
        self.remarks.clear();
        self.lost = None;
        self.check_job = Some(cx.spawn(async move |dialog, cx| {
            let (lost, found) = cx
                .background_spawn(async move {
                    let lost = lost_source(&project, video_id, &folder);
                    let found = review::remarks(&folder, &project, video_id, &platforms);

                    (lost, found)
                })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.lost = lost;
                // A video that cannot be checked has its own message when it is exported.
                dialog.remarks = found.unwrap_or_default();
                cx.notify();
            });
        }));
    }

    /// General remarks and platform warnings for the selected presets.
    fn shown_remarks(&self, cx: &App) -> Vec<&Remark> {
        let chosen: Vec<_> = self.selected_platforms(cx).collect();
        self.remarks
            .iter()
            .filter(|remark| match &remark.finding.problem {
                Problem::TitleCovered { platforms, .. }
                | Problem::CaptionsCovered { platforms, .. }
                | Problem::StickerPlaceTaken { platforms, .. } => platforms
                    .iter()
                    .any(|(platform, _)| !self.is_custom && chosen.contains(platform)),
                // The export evens the loudness, and a row already says a video is too long.
                Problem::Quiet { .. } | Problem::Loud { .. } | Problem::TooLong { .. } => false,
                _ => true,
            })
            .collect()
    }

    fn remark_list(&self, cx: &mut Context<Self>) -> Option<Div> {
        let video = self.session.read(cx).video();
        let (rate, last) = (video.frame_rate, (video.duration() - 1).max(0));
        let remarks: Vec<_> = self
            .shown_remarks(cx)
            .into_iter()
            .map(|remark| (remark.finding.clone(), remark.fix.clone()))
            .collect();
        if remarks.is_empty() {
            return None;
        }
        let fixes: Vec<Operation> = remarks.iter().filter_map(|(_, fix)| fix.clone()).collect();
        // Two fast captions may want the same neighbour: all of them are worked out in one go.
        let is_fast = |finding: &Finding| matches!(finding.problem, Problem::FastCaption { .. });
        let has_fast = remarks.iter().any(|(finding, _)| is_fast(finding));
        let other_fixes: Vec<Operation> = remarks
            .iter()
            .filter(|(finding, _)| !is_fast(finding))
            .filter_map(|(_, fix)| fix.clone())
            .collect();
        let more = remarks.len().saturating_sub(MAX_REMARKS_SHOWN);
        let shown = if self.is_all_remarks {
            remarks.len()
        } else {
            MAX_REMARKS_SHOWN
        };
        let row = || {
            div()
                .flex_none()
                .h(px(REMARK_HEIGHT))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_sm()
        };
        let small = |button: Stateful<Div>| button.h(px(SMALL_BUTTON_HEIGHT));

        let rows = remarks
            .into_iter()
            .take(shown)
            .enumerate()
            .map(|(index, (finding, fix))| {
                let at = clock_text(rate.frames_to_micros(finding.at) / MICROS_PER_SECOND);
                let frame = finding.at.min(last);
                let show = small(raised_button(
                    ("show-remark", index),
                    tr("Show", "Показать"),
                ))
                .on_click(cx.listener(move |dialog, _, window, cx| dialog.show(frame, window, cx)));
                let fix = fix.map(|fix| {
                    small(raised_button(("fix-remark", index), tr("Fix", "Исправить"))).on_click(
                        cx.listener(move |dialog, _, window, cx| {
                            dialog.session.update(cx, |session, cx| {
                                session.apply(fix.clone(), window, cx);
                            });
                        }),
                    )
                });

                row()
                    .child(icon("warning", px(14.0), theme::text()))
                    .child(div().flex_none().text_color(theme::muted()).child(at))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(review::label(&finding.problem)),
                    )
                    .child(show)
                    .children(fix)
            });
        let rest = (more > 0).then(|| {
            let label: SharedString = if self.is_all_remarks {
                tr("Show fewer", "Свернуть").into()
            } else {
                format!("{} {more}", tr("And more:", "И ещё:")).into()
            };
            small(raised_button("more-remarks", label)).on_click(cx.listener(|dialog, _, _, cx| {
                dialog.is_all_remarks = !dialog.is_all_remarks;
                cx.notify();
            }))
        });
        let fix_all = (fixes.len() > 1).then(|| {
            small(raised_button("fix-all", tr("Fix all", "Исправить всё")))
                .ml_auto()
                .on_click(cx.listener(move |dialog, _, window, cx| {
                    let mut operations = other_fixes.clone();
                    dialog.session.update(cx, |session, cx| {
                        if has_fast {
                            operations.extend(slow_fast_captions(session.video(), None));
                        }
                        session.apply(Operation::Batch { operations }, window, cx);
                    });
                }))
        });

        Some(
            div()
                .flex_none()
                .border_t_1()
                .border_color(theme::line())
                .pt(px(SECTION_GAP))
                .child(
                    div()
                        .id("export-remarks")
                        .max_h(px(REMARK_HEIGHT * MAX_REMARKS_VISIBLE))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .when(rest.is_some() || fix_all.is_some(), |list| {
                    list.child(row().children(rest).children(fix_all))
                }),
        )
    }

    /// Closes the dialog at the moment a remark is about.
    fn show(&mut self, frame: i64, window: &mut Window, cx: &mut Context<Self>) {
        let playback = self.session.read(cx).playback.clone();
        playback.update(cx, |playback, cx| playback.seek(frame, window, cx));

        let editor = self.editor.clone();
        window.defer(cx, move |window, cx| {
            let _ = editor.update(cx, |editor, cx| editor.close_overlay(window, cx));
        });
    }

    fn load_cover(&mut self, cx: &mut Context<Self>) {
        self.cover = None;
        self.cover_job = None;
        let session = self.session.read(cx);
        let video = session.video();
        let duration = video.duration();
        if duration == 0 {
            return;
        }

        let position = video.cover_ms.unwrap_or_default();
        let frame = video
            .frame_rate
            .nearest_frame(position.saturating_mul(MICROS_PER_MILLISECOND))
            .clamp(0, duration - 1);
        let (width, height) = size(video, SHORT_SIDES[0]);
        let folder = session.folder().to_owned();
        let (project, video_id) = (session.project().clone(), session.video_id());
        let media_id = video.cover_media_id;
        let source = project.clone();
        self.cover_job = Some(cx.spawn(async move |dialog, cx| {
            let cover = cx
                .background_spawn(async move {
                    let frame = if let Some(media_id) = media_id {
                        cover_picture(folder, project, media_id, width, height).ok()?
                    } else {
                        video_pictures(folder, project, video_id, &[frame], width, height)
                            .ok()?
                            .pop()?
                    };
                    render_image(frame.width, frame.height, frame.bgra)
                })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                let session = dialog.session.read(cx);
                if session.video_id() == video_id && Arc::ptr_eq(&source, session.project()) {
                    dialog.cover = cover;
                    cx.notify();
                }
            });
        }));
    }

    fn choose_cover(&mut self, media_id: MediaId, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            let video_id = session.video_id();
            session.apply(Operation::SetCoverImage { video_id, media_id }, window, cx);
        });
        self.choosing_cover = false;
        self.cover_refused = false;
        cx.notify();
    }

    fn import_cover(&self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.session.read(cx).folder().to_owned();
        cx.spawn_in(window, async move |dialog, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(tr("Choose a cover image", "Выберите картинку обложки"))
                .add_filter(tr("Images", "Картинки"), &["jpg", "jpeg", "png", "webp"])
                .pick_file()
                .await
            else {
                return;
            };
            let media = cx
                .background_spawn(async move {
                    let path = file.path();
                    if files::probe_media(path).ok()?.kind != MediaKind::Image {
                        return None;
                    }
                    files::import_media(&folder, path, |_| {}).ok()
                })
                .await;
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                let Some(media) = media else {
                    dialog.cover_refused = true;
                    cx.notify();
                    return;
                };
                dialog.session.update(cx, |session, cx| {
                    let video_id = session.video_id();
                    let media_id = media.media_id;
                    session.apply(
                        Operation::Batch {
                            operations: vec![
                                Operation::AddMedia { media },
                                Operation::SetCoverImage { video_id, media_id },
                            ],
                        },
                        window,
                        cx,
                    );
                });
                dialog.choosing_cover = false;
                dialog.cover_refused = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn cover_picker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let media: Vec<_> = self
            .session
            .read(cx)
            .project()
            .listed_media()
            .filter(|media| media.kind == MediaKind::Image)
            .map(|media| (media.media_id, media.name.clone()))
            .collect();
        popover_surface()
            .w(px(LIST_WIDTH))
            .max_h(px(240.0))
            .id("cover-picker")
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(px(SECTION_GAP * 2.0))
            .py(px(SECTION_GAP / 2.0))
            .child(
                quiet_button("cover-from-file", tr("Choose a file…", "Выбрать файл…"))
                    .on_click(cx.listener(|dialog, _, window, cx| dialog.import_cover(window, cx))),
            )
            .when(
                self.session.read(cx).video().cover_media_id.is_some(),
                |list| {
                    list.child(
                        quiet_button(
                            "cover-from-frame",
                            tr("Use a video frame", "Использовать кадр видео"),
                        )
                        .on_click(cx.listener(|dialog, _, window, cx| {
                            dialog.session.update(cx, |session, cx| {
                                let video_id = session.video_id();
                                session.apply(
                                    Operation::SetCover { video_id, at_ms: 0 },
                                    window,
                                    cx,
                                );
                            });
                            dialog.choosing_cover = false;
                            dialog.cover_refused = false;
                            cx.notify();
                        })),
                    )
                },
            )
            .children(
                media
                    .into_iter()
                    .enumerate()
                    .map(|(index, (media_id, name))| {
                        quiet_button(("cover-source", index), name).on_click(cx.listener(
                            move |dialog, _, window, cx| {
                                dialog.choose_cover(media_id, window, cx);
                            },
                        ))
                    }),
            )
    }

    /// The video is longer than Stories takes in one file.
    fn takes_parts(&self, cx: &App) -> bool {
        let video = self.session.read(cx).video();
        let longest = i64::from(stories_seconds(cx)) * MICROS_PER_SECOND;

        video.duration() > video.frame_rate.micros_to_frames(longest)
    }

    fn find_stories_parts(&mut self, cx: &mut Context<Self>) {
        let takes_parts = self.takes_parts(cx);
        let session = self.session.read(cx);
        let seconds = stories_seconds(cx);
        if !takes_parts {
            self.stories = Some(VideoParts::default());
            return;
        }

        let folder = session.folder().to_owned();
        let (project, video_id) = (session.project().clone(), session.video_id());
        let source = project.clone();
        cx.spawn(async move |dialog, cx| {
            let parts = cx
                .background_spawn(async move {
                    editor_engine::video_parts(&folder, &project, video_id, seconds)
                })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                let session = dialog.session.read(cx);
                if session.video_id() == video_id && Arc::ptr_eq(&source, session.project()) {
                    dialog.stories = Some(parts);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// One file per chosen platform, and one per part where the platform takes parts.
    fn platform_files(&self, cx: &App) -> Vec<(SharedString, Option<Range<i64>>)> {
        if self.session.read(cx).video().is_wide() {
            return vec![(YOUTUBE.into(), None)];
        }
        let parts = if self.waits_for_sound(cx) {
            Vec::new()
        } else if self.is_by_time {
            timed_parts(self.session.read(cx).video(), stories_seconds(cx))
        } else {
            self.stories
                .as_ref()
                .map(|parts| parts.frames.clone())
                .unwrap_or_default()
        };
        super::export_choice::platform_files(self.selected_platforms(cx), &parts)
    }

    /// The analysis that finds the pauses of a long video is still under way.
    fn is_analysing_parts(&self, cx: &App) -> bool {
        let session = self.session.read(cx);
        self.stories
            .as_ref()
            .is_some_and(|parts| session.is_analysing(&parts.unheard))
    }

    fn waits_for_sound(&self, cx: &App) -> bool {
        !self.is_by_time && self.is_analysing_parts(cx)
    }

    /// What the Stories row says about the parts.
    fn stories_detail(&self, cx: &App) -> Option<String> {
        let Some(found) = &self.stories else {
            return Some(tr("Finding pauses…", "Ищем паузы…").to_owned());
        };
        if self.waits_for_sound(cx) {
            let waits = tr("Waits for the sound", "Ждёт разбора звука");
            let progress = self.session.read(cx).analysis_progress;
            let percent = progress.map(|(through, duration)| {
                (through.saturating_mul(100) / duration.max(1)).clamp(0, 100)
            });
            return Some(percent.filter(|&percent| percent > 0).map_or_else(
                || waits.to_owned(),
                |percent| format!("{waits}, {percent}\u{a0}%"),
            ));
        }
        let count = if self.is_by_time {
            timed_parts(self.session.read(cx).video(), stories_seconds(cx)).len()
        } else {
            found.frames.len()
        };
        if count < 2 {
            return None;
        }
        let parts = tr("parts", plural(count as u64, ["часть", "части", "частей"]));
        let cut = match found.cut {
            _ if self.is_by_time => tr("cut by time", "по времени"),
            PartsCut::AtPauses => tr("cut at pauses", "по паузам"),
            PartsCut::BetweenClips => tr("cut between clips", "по склейкам"),
            PartsCut::ByTime if found.unheard.is_empty() => {
                tr("by time: no pauses", "по времени: нет пауз")
            }
            PartsCut::ByTime => tr(
                "by time: sound not analysed",
                "по времени: звук не разобран",
            ),
        };

        Some(format!("{count} {parts}, {cut}"))
    }

    /// Switches between waiting for the pauses and cutting by time.
    fn by_time_button(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let is_analysing = self.is_analysing_parts(cx);
        let has_pauses = self
            .stories
            .as_ref()
            .is_some_and(|parts| parts.cut != PartsCut::ByTime);
        let label = match (self.is_by_time, is_analysing) {
            (false, true) => tr("Cut by time", "Резать по времени"),
            (true, true) => tr("Wait for pauses", "Дождаться пауз"),
            (true, false) if has_pauses => tr("Cut at pauses", "Резать по паузам"),
            _ => return None,
        };

        Some(
            raised_button("stories-by-time", label)
                .h(px(SMALL_BUTTON_HEIGHT))
                .on_click(cx.listener(|dialog, _, _, cx| {
                    dialog.is_by_time = !dialog.is_by_time;
                    cx.notify();
                })),
        )
    }

    /// The choice the open tab exports.
    fn shown_choice(&self) -> ExportChoice {
        if self.is_custom {
            self.choice.clone()
        } else {
            ExportChoice::for_platforms()
        }
    }

    fn settings(&self, cx: &App) -> ExportSettings {
        let session = self.session.read(cx);
        let playhead = session.playback.read(cx).frame();

        self.shown_choice()
            .settings(session.video(), self.can_export_hdr(cx), playhead)
    }

    /// An HDR source is there, and HEVC or AV1 can write it here or is still being tried.
    fn can_export_hdr(&self, cx: &App) -> bool {
        let short_side = self.shown_choice().short_side;
        self.has_hdr_source(cx)
            && [VideoCodec::Hevc, VideoCodec::Av1]
                .into_iter()
                .any(|codec| self.can_encode(codec, short_side, true, cx) != Some(false))
    }

    fn has_hdr_source(&self, cx: &App) -> bool {
        let session = self.session.read(cx);
        let project = session.project();
        session
            .video()
            .clips
            .iter()
            .filter_map(|clip| project.media(clip.media_id))
            .any(|media| media.kind == MediaKind::Video && media.is_hdr)
    }

    fn trial(&self, codec: VideoCodec, short_side: u32, is_hdr: bool, cx: &App) -> Trial {
        let (width, height) = size(self.session.read(cx).video(), short_side);
        (codec, width, height, is_hdr)
    }

    /// `None` while it is being tried.
    fn can_encode(
        &self,
        codec: VideoCodec,
        short_side: u32,
        is_hdr: bool,
        cx: &App,
    ) -> Option<bool> {
        let (codec, width, height, is_hdr) = self.trial(codec, short_side, is_hdr, cx);
        editor_media::tried_video(codec, width, height, is_hdr)
    }

    /// Starts a new sample when the video or the settings are not those of the last one.
    fn sample_size(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings(cx);
        if !is_sampled(&settings) {
            // The sample of other settings must not stand for these.
            self.size_sample = None;
            return;
        }
        let short_side = self.shown_choice().short_side;
        let is_possible = settings.content.has_video()
            && !settings.content.is_still()
            && self.can_encode(settings.video_codec, short_side, settings.is_hdr, cx) == Some(true);
        if !is_possible {
            return;
        }

        let session = self.session.read(cx);
        let folder = session.folder().to_owned();
        let of = SampleOf {
            project: session.project().clone(),
            video_id: session.video_id(),
            settings: (
                settings.video_codec,
                settings.width,
                settings.height,
                settings.frame_rate.numerator,
                settings.frame_rate.denominator,
                settings.quality_percent,
                settings.video_bit_rate,
                settings.is_hdr,
            ),
        };
        if self
            .size_sample
            .as_ref()
            .is_some_and(|sample| sample.of == of)
        {
            return;
        }

        let is_wanted = Arc::new(AtomicBool::new(true));
        let (project, video_id, wanted) = (of.project.clone(), of.video_id, is_wanted.clone());
        let task = cx.spawn(async move |dialog, cx| {
            cx.background_executor().timer(SAMPLE_DELAY).await;
            let measured = cx
                .background_spawn(async move {
                    let measured =
                        sample_picture_size(&folder, project, video_id, &settings, &wanted);
                    give_memory_back();
                    measured
                })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                // Without a sample the dialog shows the figure it works out.
                if let Some(sample) = dialog.size_sample.as_mut() {
                    sample.picture = Sampled::Done(measured.ok().flatten());
                    cx.notify();
                }
            });
        });
        self.size_sample = Some(SizeSample {
            of,
            picture: Sampled::Running,
            is_wanted,
            _task: task,
        });
    }

    fn picture_size(&self, settings: &ExportSettings) -> Option<PictureSize> {
        self.size_sample
            .as_ref()
            .filter(|_| settings.content.has_video() && !settings.content.is_still())
            .and_then(|sample| match sample.picture {
                Sampled::Done(picture) => picture,
                Sampled::Running => None,
            })
    }

    /// No size is shown yet: a figure worked out now would change by itself a moment later.
    fn is_measuring(&self, settings: &ExportSettings, cx: &App) -> bool {
        if !settings.content.has_video() || settings.content.is_still() || !is_sampled(settings) {
            return false;
        }
        let short_side = self.shown_choice().short_side;

        match self.can_encode(settings.video_codec, short_side, settings.is_hdr, cx) {
            None => true,
            Some(false) => false,
            Some(true) => self
                .size_sample
                .as_ref()
                .is_none_or(|sample| matches!(sample.picture, Sampled::Running)),
        }
    }

    fn estimated_bytes(&self, settings: &ExportSettings, frames: i64) -> u64 {
        let Some(picture) = self.picture_size(settings) else {
            return settings.estimated_bytes(frames);
        };
        let sound = ExportSettings {
            content: Content::SoundOnly,
            ..settings.clone()
        };
        let sound_bytes = if settings.content.has_sound() {
            sound.estimated_bytes(frames)
        } else {
            0
        };

        picture.bytes(frames) + sound_bytes
    }

    /// Tries what the lists show and was not tried yet, away from the window.
    fn try_encoders(&mut self, cx: &mut Context<Self>) {
        let choice = self.shown_choice();
        let is_hdr = choice.is_hdr && self.can_export_hdr(cx);
        let codecs = CODECS.map(|(codec, _)| (codec, choice.short_side, is_hdr));
        let sizes = SHORT_SIDES.map(|short_side| (choice.video_codec, short_side, is_hdr));
        let hdr = [VideoCodec::Hevc, VideoCodec::Av1]
            .map(|codec| (codec, choice.short_side, true))
            .into_iter()
            .filter(|_| self.has_hdr_source(cx));
        let trials: Vec<Trial> = codecs
            .into_iter()
            .chain(sizes)
            .chain(hdr)
            .map(|(codec, short_side, is_hdr)| self.trial(codec, short_side, is_hdr, cx))
            .filter(|&(codec, width, height, is_hdr)| {
                editor_media::tried_video(codec, width, height, is_hdr).is_none()
            })
            .collect();

        cx.spawn(async move |dialog, cx| {
            for trial in trials {
                cx.background_spawn(async move {
                    let (codec, width, height, is_hdr) = trial;
                    editor_media::can_encode_video(codec, width, height, is_hdr)
                })
                .await;
                let is_open = dialog.update(cx, |_, cx| cx.notify());
                if is_open.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn check_folder(&mut self, is_starting: bool, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let project_folder = session.folder().to_owned();
        let video_id = session.video_id();
        let target = self.target.clone();
        let renders = project_folder.join(files::RENDERS);
        let is_custom = self.is_custom;
        self.is_folder_writable = None;
        self.folder_check = Some(cx.spawn_in(window, async move |dialog, cx| {
            let (is_writable, is_renders) = cx
                .background_spawn(async move {
                    // The same folder reached through a link is not a second destination.
                    let is_renders = target.as_ref().is_some_and(|target| {
                        matches!(
                            (target.canonicalize(), renders.canonicalize()),
                            (Ok(target), Ok(renders)) if target == renders
                        )
                    });
                    let folder = target.map_or_else(|| files::renders_folder(&project_folder), Ok);
                    (folder.is_ok_and(|folder| is_writable(&folder)), is_renders)
                })
                .await;
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                if is_renders {
                    let project_id = dialog.session.read(cx).project().project_id;
                    dialog.target = None;
                    Settings::change(
                        |settings| settings.remember_export_folder(project_id, None),
                        cx,
                    );
                }
                dialog.is_folder_writable = Some(is_writable);
                if is_starting
                    && dialog.is_custom == is_custom
                    && dialog.session.read(cx).video_id() == video_id
                    && dialog.can_start(cx)
                {
                    dialog.finish(window, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn change(&mut self, change: impl FnOnce(&mut ExportChoice), cx: &mut Context<Self>) {
        change(&mut self.choice);
        let choice = self.choice.clone();
        Settings::change(|settings| settings.export = choice, cx);
        self.try_encoders(cx);
        cx.notify();
    }

    fn set_hdr(&mut self, is_hdr: bool, cx: &mut Context<Self>) {
        let short_side = self.choice.short_side;
        let has_hdr = |codec| matches!(codec, VideoCodec::Hevc | VideoCodec::Av1);
        let mut codec = self.choice.video_codec;
        self.correction = None;
        if is_hdr && !has_hdr(codec) {
            let is_hevc_refused =
                self.can_encode(VideoCodec::Hevc, short_side, true, cx) == Some(false);
            (codec, self.correction) = if is_hevc_refused {
                (
                    VideoCodec::Av1,
                    Some(Label(
                        "HDR needs HEVC or AV1: the codec is now AV1",
                        "Для HDR нужен HEVC или AV1: выбран AV1",
                    )),
                )
            } else {
                (
                    VideoCodec::Hevc,
                    Some(Label(
                        "HDR needs HEVC or AV1: the codec is now HEVC",
                        "Для HDR нужен HEVC или AV1: выбран HEVC",
                    )),
                )
            };
        }
        self.change(
            |choice| {
                choice.is_hdr = is_hdr;
                choice.video_codec = codec;
            },
            cx,
        );
    }

    fn choose(&mut self, field: Field, index: usize, cx: &mut Context<Self>) {
        self.correction = None;
        if field == Field::Codec
            && self.choice.is_hdr
            && self.can_export_hdr(cx)
            && !matches!(CODECS[index].0, VideoCodec::Hevc | VideoCodec::Av1)
        {
            self.correction = Some(Label(
                "This codec has no HDR: HDR is off",
                "В этом кодеке нет HDR: HDR выключен",
            ));
            self.choice.is_hdr = false;
        }
        self.change(
            |choice| match field {
                Field::Content => choice.content = CONTENTS[index].0,
                Field::Size => choice.short_side = SHORT_SIDES[index],
                Field::FrameRate => choice.frames_per_second = FRAME_RATES[index],
                Field::Codec => choice.video_codec = CODECS[index].0,
                Field::BitRate => choice.video_megabits = VIDEO_MEGABITS[index],
                Field::AudioCodec => choice.audio_codec = AUDIO_CODECS[index].0,
                Field::AudioBitRate => choice.audio_kilobits = AUDIO_KILOBITS[index],
            },
            cx,
        );
    }

    fn open_list(
        &mut self,
        field: Field,
        selected: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.open = Some((
            field,
            OpenList {
                highlighted: selected,
                focus,
            },
        ));
        cx.notify();
    }

    /// The list is gone, so its field takes the focus back.
    fn close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((field, _)) = self.open.take() {
            window.focus(&self.fields[field as usize], cx);
            cx.notify();
        }
    }

    /// Focus stays inside the dialog: the editor behind it is out of reach.
    fn move_focus(
        &mut self,
        step: fn(&mut Window, &mut App),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_list(window, cx);
        move_dialog_focus(&self.focus, step, window, cx);
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.destination(cx);
        cx.spawn_in(window, async move |dialog, cx| {
            let Some(chosen) = rfd::AsyncFileDialog::new()
                .set_title(tr("Folder for the export", "Папка для экспорта"))
                .set_directory(folder)
                .pick_folder()
                .await
            else {
                return;
            };
            let chosen = chosen.path().to_owned();
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                dialog.set_folder(Some(chosen), window, cx);
            });
        })
        .detach();
    }

    fn set_folder(&mut self, target: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let renders = session.folder().join(files::RENDERS);
        let project_id = session.project().project_id;
        self.target = target.filter(|target| *target != renders);
        let target = self.target.clone();
        Settings::change(
            |settings| settings.remember_export_folder(project_id, target),
            cx,
        );
        self.check_folder(false, window, cx);
    }

    fn destination(&self, cx: &App) -> PathBuf {
        self.target
            .clone()
            .unwrap_or_else(|| self.session.read(cx).folder().join(files::RENDERS))
    }

    /// Why the export cannot start.
    fn blocker(&self, cx: &App) -> Option<SharedString> {
        if self.session.read(cx).pending_trim.is_some() {
            return Some(tr("Wait for the trim to finish", "Дождитесь окончания обрезки").into());
        }
        if let Some((_, name)) = &self.lost {
            let lost = tr("A file is missing:", "Пропал файл:");
            let next = tr("Restore or remove it", "Верните или уберите его");
            return Some(format!("{lost} {name}. {next}").into());
        }
        let settings = self.settings(cx);
        let choice = self.shown_choice();
        if settings.content.has_video()
            && self.can_encode(settings.video_codec, choice.short_side, settings.is_hdr, cx)
                == Some(false)
        {
            return Some(cannot_write(&settings));
        }
        if settings.content.has_sound() && !editor_media::can_encode_audio(settings.audio_codec) {
            let next = if self.is_custom {
                tr("Choose another", "Выберите другой")
            } else {
                tr("Open Custom settings", "Откройте «Свои настройки»")
            };
            let refused = tr(
                "Cannot write this sound codec",
                "Этот кодек звука недоступен",
            );
            return Some(format!("{refused}. {next}").into());
        }

        None
    }

    fn can_start(&self, cx: &App) -> bool {
        let is_ready = if self.is_custom {
            name_problem(&self.name.read(cx).value()).is_none()
        } else if self.session.read(cx).video().is_wide() {
            true
        } else {
            let mut selected = self.selected_platforms(cx).peekable();
            selected.peek().is_some()
                && (self.stories.is_some()
                    || !selected.any(|platform| platform == Platform::Stories))
        };

        is_ready && self.is_folder_writable == Some(true) && self.blocker(cx).is_none()
    }

    fn selected_platforms(&self, cx: &App) -> impl Iterator<Item = Platform> {
        let limits = &cx.global::<Settings>().platforms;
        let video = self.session.read(cx).video();
        Platform::ALL
            .into_iter()
            .zip(self.is_chosen)
            .filter_map(move |(platform, is_chosen)| {
                (is_chosen && limits.exceeded_export_limit(platform, video).is_none())
                    .then_some(platform)
            })
    }

    /// Enter exports, unless an open list or a control reached by the keyboard takes it.
    fn confirm(&mut self, _: &ConfirmDialog, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.upgrade();
        let clicked = editor.and_then(|editor| editor.read(cx).clicked_focus.clone());
        let is_free = window.focused(cx).is_none_or(|focused| {
            focused == self.focus
                || focused == self.name.focus_handle(cx)
                || Some(focused) == clicked
        });
        if self.open.is_some() || !is_free {
            cx.propagate();
            return;
        }
        self.start(window, cx);
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_start(cx) {
            self.check_folder(true, window, cx);
        }
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings(cx);
        let (files, held_stories) = if self.is_custom {
            (ExportFiles::Custom(self.name.read(cx).value()), None)
        } else {
            if !self.session.read(cx).video().is_wide() {
                let project_id = self.session.read(cx).project().project_id;
                let ticked = Platform::ALL
                    .into_iter()
                    .zip(self.is_chosen)
                    .filter_map(|(platform, is_chosen)| is_chosen.then_some(platform))
                    .collect();
                Settings::change(
                    |settings| settings.remember_export_platforms(project_id, ticked),
                    cx,
                );
            }
            let files = self.platform_files(cx);
            let has_stories = files
                .iter()
                .any(|(name, _)| name.as_ref() == Platform::Stories.name());
            let held = self
                .stories
                .as_ref()
                .filter(|_| has_stories && self.waits_for_sound(cx))
                .map(|parts| (stories_seconds(cx), parts.unheard.clone()));
            (ExportFiles::Platforms(files), held)
        };
        self.session.update(cx, |session, cx| {
            let project = session.project().clone();
            session.start_exports(
                (&project, session.video_id()),
                files,
                self.target.clone(),
                &settings,
                None,
                cx,
            );
            if let Some((max_seconds, unheard)) = held_stories {
                session.wait_for_sound(Platform::Stories.name(), max_seconds, unheard);
            }
        });

        let editor = self.editor.clone();
        window.defer(cx, move |window, cx| {
            let _ = editor.update(cx, |editor, cx| editor.close_overlay(window, cx));
        });
    }

    fn field(
        &self,
        field: Field,
        name: &'static str,
        value: SharedString,
        choices: Vec<Choice>,
        is_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = choices
            .iter()
            .position(|choice| choice.is_selected)
            .unwrap_or(0);
        let dialog = cx.weak_entity();
        let update = move |cx: &mut App, change: &mut dyn FnMut(&mut Self, &mut Context<Self>)| {
            let _ = dialog.update(cx, |dialog, cx| change(dialog, cx));
        };
        let (toggled, highlighted, chosen, closed) =
            (update.clone(), update.clone(), update.clone(), update);

        ChoiceField {
            width: CONTROL_WIDTH,
            list_width: LIST_WIDTH,
            item_height: ITEM_HEIGHT,
            id: ("export-field", field as usize).into(),
            name,
            value,
            choices,
            is_enabled,
            focus: self.fields[field as usize].clone(),
            open: self
                .open
                .as_ref()
                .filter(|(open, _)| *open == field)
                .map(|(_, list)| list.clone()),
        }
        .render(
            move |window, cx| {
                toggled(cx, &mut |dialog, cx| {
                    dialog.open_list(field, selected, window, cx);
                });
            },
            move |index, _, cx| {
                highlighted(cx, &mut |dialog, cx| {
                    if let Some((_, list)) = &mut dialog.open {
                        list.highlighted = index;
                        cx.notify();
                    }
                });
            },
            move |index, window, cx| {
                chosen(cx, &mut |dialog, cx| {
                    dialog.close_list(window, cx);
                    dialog.choose(field, index, cx);
                });
            },
            move |window, cx| {
                closed(cx, &mut |dialog, cx| dialog.close_list(window, cx));
            },
        )
    }

    fn basic_fields(&self, cx: &mut Context<Self>) -> Div {
        let choice = &self.choice;
        let settings = self.settings(cx);
        let content = choice.content;
        let video = self.session.read(cx).video();
        let sizes = SHORT_SIDES.map(|short_side| size(video, short_side));
        let has_video = content.has_video();
        let is_picture = content != Content::SoundOnly;

        let contents = CONTENTS
            .map(|(value, label)| plain(label.text(), value == content))
            .into();
        let content_name = CONTENTS
            .iter()
            .find(|(value, _)| *value == content)
            .map_or("", |(_, label)| label.text());
        let size_choices = SHORT_SIDES
            .into_iter()
            .zip(sizes)
            .map(|(short_side, (width, height))| Choice {
                label: format!("{width} × {height}").into(),
                is_selected: short_side == choice.short_side,
                unavailable: (has_video
                    && self.can_encode(choice.video_codec, short_side, settings.is_hdr, cx)
                        == Some(false))
                .then(|| tr("Not with this codec", "Не для этого кодека").into()),
                ..Default::default()
            })
            .collect();
        let (width, height) = (settings.width, settings.height);

        div()
            .flex()
            .flex_col()
            .child(row(
                tr("What to save", "Что сохранить"),
                true,
                self.field(
                    Field::Content,
                    tr("What to save", "Что сохранить"),
                    content_name.into(),
                    contents,
                    true,
                    cx,
                ),
            ))
            .child(row(
                tr("Resolution", "Разрешение"),
                is_picture,
                self.field(
                    Field::Size,
                    tr("Resolution", "Разрешение"),
                    format!("{width} × {height}").into(),
                    size_choices,
                    is_picture,
                    cx,
                ),
            ))
    }

    fn video_options(&self, cx: &mut Context<Self>) -> Div {
        let choice = &self.choice;
        let settings = self.settings(cx);
        let has_video = choice.content.has_video();
        let rate = self.session.read(cx).video().frame_rate;
        let project_rate = rate.numerator / rate.denominator.max(1);
        let rates = FRAME_RATES
            .into_iter()
            .map(|rate| {
                let label: SharedString = match rate {
                    Some(rate) => rate.to_string().into(),
                    None => format!(
                        "{} ({project_rate})",
                        tr("As in the project", "Как в проекте")
                    )
                    .into(),
                };
                plain(label, rate == choice.frames_per_second)
            })
            .collect();
        let codecs = CODECS
            .into_iter()
            .map(|(codec, name)| Choice {
                label: name.into(),
                is_selected: codec == choice.video_codec,
                unavailable: (self.can_encode(codec, choice.short_side, false, cx) == Some(false))
                    .then(|| {
                        tr(
                            "No encoder here for this size",
                            "Нет кодера для этого размера",
                        )
                        .into()
                    }),
                ..Default::default()
            })
            .collect();
        let codec_name = CODECS
            .iter()
            .find(|(codec, _)| *codec == choice.video_codec)
            .map_or("", |(_, name)| name);
        let automatic = ExportSettings {
            video_bit_rate: None,
            ..settings.clone()
        }
        .automatic_video_bit_rate();
        let automatic: SharedString = format!(
            "{}, {} {}",
            tr("Auto", "Авто"),
            (automatic as f64 / 1e6).round().max(1.0),
            tr("Mbit/s", "Мбит/с")
        )
        .into();
        let bit_rate_text = |megabits: Option<u32>| match megabits {
            Some(megabits) => format!("{megabits} {}", tr("Mbit/s", "Мбит/с")).into(),
            None => automatic.clone(),
        };
        let bit_rates = VIDEO_MEGABITS
            .map(|megabits| plain(bit_rate_text(megabits), megabits == choice.video_megabits))
            .into();

        let rate = choice.frames_per_second.unwrap_or(project_rate);

        let mut column = div()
            .flex()
            .flex_col()
            .child(row(
                tr("Frames per second", "Кадров в секунду"),
                has_video,
                self.field(
                    Field::FrameRate,
                    tr("Frames per second", "Кадров в секунду"),
                    rate.to_string().into(),
                    rates,
                    has_video,
                    cx,
                ),
            ))
            .child(row(
                tr("Video codec", "Кодек видео"),
                has_video,
                self.field(
                    Field::Codec,
                    tr("Video codec", "Кодек видео"),
                    (*codec_name).into(),
                    codecs,
                    has_video,
                    cx,
                ),
            ))
            .child(row(
                tr("Video quality", "Качество видео"),
                has_video,
                self.quality(has_video, cx),
            ))
            .child(row(
                tr("Video bitrate", "Битрейт видео"),
                has_video,
                self.field(
                    Field::BitRate,
                    tr("Video bitrate", "Битрейт видео"),
                    bit_rate_text(choice.video_megabits),
                    bit_rates,
                    has_video,
                    cx,
                ),
            ));

        if self.can_export_hdr(cx) {
            let hdr = tr("HDR", "HDR");
            let toggle = switch("hdr", hdr, settings.is_hdr);
            let toggle = if has_video {
                toggle.on_click(
                    cx.listener(|dialog, _, _, cx| dialog.set_hdr(!dialog.choice.is_hdr, cx)),
                )
            } else {
                toggle.tab_stop(false)
            };
            column = column.child(row(hdr, has_video, toggle));
        }

        column
    }

    /// The slider, or a note when a chosen bitrate has taken its place.
    fn quality(&self, is_enabled: bool, cx: &mut Context<Self>) -> Div {
        let note = |text: &'static str| div().text_color(theme::muted()).child(text);
        if self.choice.video_megabits.is_some() {
            return note(tr("Set by the bitrate", "Задаёт битрейт"));
        }

        let percent = self.choice.quality_percent;
        let quality_name = match percent {
            0..=33 => tr("Low", "Низкое"),
            34..=66 => tr("Medium", "Среднее"),
            _ => tr("High", "Высокое"),
        };
        let row = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(note(quality_name));
        if !is_enabled {
            return row;
        }

        let dialog = cx.weak_entity();
        let slider = Slider::new(
            "quality",
            tr("Quality", "Качество"),
            percent as f32 / 100.0,
            move |value, _, _, cx| {
                let percent = ((value * 100.0).round() as u32).max(1);
                let _ = dialog.update(cx, |dialog, cx| {
                    dialog.change(|choice| choice.quality_percent = percent, cx);
                });
            },
        );

        row.child(div().w(px(CONTROL_WIDTH)).child(slider))
    }

    fn sound_column(&self, cx: &mut Context<Self>) -> Div {
        let choice = self.choice.clone();
        let has_sound = choice.content.has_sound();
        let codecs = AUDIO_CODECS
            .map(|(codec, name)| Choice {
                label: name.into(),
                is_selected: codec == choice.audio_codec,
                unavailable: (!editor_media::can_encode_audio(codec))
                    .then(|| tr("No encoder here", "Нет кодера").into()),
                ..Default::default()
            })
            .into();
        let codec_name = AUDIO_CODECS
            .iter()
            .find(|(codec, _)| *codec == choice.audio_codec)
            .map_or("", |(_, name)| name);
        let kilobits_text = |kilobits: u32| format!("{kilobits} {}", tr("kbit/s", "кбит/с")).into();
        let bit_rates = AUDIO_KILOBITS
            .map(|kilobits| plain(kilobits_text(kilobits), kilobits == choice.audio_kilobits))
            .into();
        let even = switch(
            "even-loudness",
            tr("Even loudness", "Ровная громкость"),
            choice.is_loudness_even,
        );
        let even = if has_sound {
            even.on_click(cx.listener(|dialog, _, _, cx| {
                dialog.change(
                    |choice| choice.is_loudness_even = !choice.is_loudness_even,
                    cx,
                );
            }))
        } else {
            even.tab_stop(false)
        };

        div()
            .flex()
            .flex_col()
            .child(row(
                tr("Sound codec", "Кодек звука"),
                has_sound,
                self.field(
                    Field::AudioCodec,
                    tr("Sound codec", "Кодек звука"),
                    (*codec_name).into(),
                    codecs,
                    has_sound,
                    cx,
                ),
            ))
            .child(row(
                tr("Sound quality", "Качество звука"),
                has_sound,
                self.field(
                    Field::AudioBitRate,
                    tr("Sound quality", "Качество звука"),
                    kilobits_text(choice.audio_kilobits),
                    bit_rates,
                    has_sound,
                    cx,
                ),
            ))
            .child(row(
                tr("Even loudness", "Ровная громкость"),
                has_sound,
                even,
            ))
    }

    fn name_field(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let is_typing = self.name.focus_handle(cx).is_focused(window);
        let ring = if is_typing {
            theme::accent()
        } else {
            theme::raised()
        };
        let name = div()
            .w(px(FIELD_WIDTH))
            .h(px(28.0))
            .rounded(px(8.0))
            .bg(theme::raised())
            .border_1()
            .border_color(ring)
            .flex()
            .items_center()
            .px(px(11.0))
            .child(
                Input::new(&self.name)
                    .appearance(false)
                    .px_0()
                    .text_size(px(12.0))
                    .aria_label(tr("File name", "Имя файла")),
            );
        let error = |text: &'static str| {
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(6.0))
                .text_size(px(11.0))
                .child(icon("warning", px(14.0), theme::text()))
                .child(text)
        };
        let problem = name_problem(&self.name.read(cx).value());

        div()
            .child(row(tr("Name", "Имя"), true, name))
            .children(problem.map(|(english, russian)| error(tr(english, russian))))
    }

    fn destination_row(&self, cx: &mut Context<Self>) -> Div {
        let folder = self.destination(cx);
        let short = short_path(&folder);
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_none()
                            .child(icon("folder", px(14.0), theme::muted())),
                    )
                    .child(path_label("export-destination", short, &folder).flex_1())
                    .child(
                        raised_button("export-folder", tr("Change…", "Изменить…")).on_click(
                            cx.listener(|dialog, _, window, cx| dialog.choose_folder(window, cx)),
                        ),
                    ),
            )
            .when(self.target.is_some(), |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(div().text_sm().text_color(theme::muted()).child(tr(
                            "A copy stays in the project",
                            "Копия останется в проекте",
                        )))
                        .child(
                            quiet_button(
                                "export-project-folder",
                                tr("Back to project", "Вернуть в проект"),
                            )
                            .on_click(cx.listener(
                                |dialog, _, window, cx| dialog.set_folder(None, window, cx),
                            )),
                        ),
                )
            })
            .when(self.is_folder_writable == Some(false), |row| {
                row.child(div().text_sm().child(tr(
                    "Choose a folder you can write to",
                    "Выберите папку с правом на запись",
                )))
            })
    }

    fn custom_page(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_none()
            .flex_col()
            .child(self.basic_fields(cx))
            .child(self.name_field(window, cx))
            .child(self.destination_row(cx))
            .children(self.length_warning(cx))
            .when(
                self.has_hdr_source(cx) && !self.can_export_hdr(cx),
                |page| {
                    page.child(tr(
                        "This computer cannot encode 10-bit HDR",
                        "Этот компьютер не кодирует HDR (10 бит)",
                    ))
                },
            )
    }

    fn platform_page(&self, show_details: bool, cx: &mut Context<Self>) -> Div {
        let stories = self.stories_detail(cx);
        let mut by_time = self.by_time_button(cx);
        let video = self.session.read(cx).video();
        let limits = &cx.global::<Settings>().platforms;
        let figures = show_details.then(|| {
            let settings = self.settings(cx);
            let micros = video.frame_rate.frames_to_micros(video.duration());
            let frames = settings.frame_rate.micros_to_frames(micros);
            let megabytes = if self.is_measuring(&settings, cx) {
                "…".to_owned()
            } else {
                let bytes = self.estimated_bytes(&settings, frames);
                bytes.div_ceil(BYTES_PER_MEGABYTE).to_string()
            };
            format!("{} {megabytes} {}", tr("about", "около"), tr("MB", "МБ"))
        });
        let refusals = Platform::ALL.map(|platform| limits.exceeded_export_limit(platform, video));
        let is_wide = video.is_wide();
        let size = || {
            figures.as_ref().map(|text| {
                div()
                    .text_sm()
                    .text_color(theme::muted())
                    .child(text.clone())
            })
        };
        let youtube = is_wide.then(|| {
            div()
                .h(px(PLATFORM_ROW_HEIGHT))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(div().flex_1().child(tr("YouTube", "YouTube")))
                .children(size())
        });
        let rows = Platform::ALL
            .into_iter()
            .filter(|_| !is_wide)
            .zip(self.is_chosen)
            .zip(refusals)
            .enumerate()
            .map(|(index, ((platform, is_chosen), refusal))| {
                let name = tr(platform.name(), platform.name());
                let enabled = refusal.is_none();
                let detail = refusal
                    .map(|limit| {
                        let time = format!(
                            "{}:{:02}",
                            limit / SECONDS_PER_MINUTE,
                            limit % SECONDS_PER_MINUTE
                        );
                        format!("{} {time}", tr("Maximum", "Не длиннее"))
                    })
                    .or_else(|| {
                        if platform == Platform::Stories {
                            stories.clone()
                        } else {
                            None
                        }
                    });
                let label = detail
                    .as_ref()
                    .map_or_else(|| name.to_owned(), |detail| format!("{name}, {detail}"));
                let dialog = cx.weak_entity();
                div()
                    .min_h(px(PLATFORM_ROW_HEIGHT))
                    .py(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Checkbox::new(("platform", index))
                                    .label(name)
                                    .accessibility_label(label)
                                    .checked(enabled && is_chosen)
                                    .tab_stop(enabled)
                                    .disabled(!enabled)
                                    .on_change(move |is_chosen, _, cx| {
                                        let _ = dialog.update(cx, |dialog, cx| {
                                            dialog.is_chosen[index] = *is_chosen;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .children(detail.map(|detail| {
                                div()
                                    .pl(px(PLATFORM_LABEL_INSET))
                                    .text_sm()
                                    .text_color(theme::muted())
                                    .child(detail)
                            }))
                            .children(
                                by_time
                                    .take_if(|_| platform == Platform::Stories && enabled)
                                    .map(|button| {
                                        div().flex().pl(px(PLATFORM_LABEL_INSET)).child(button)
                                    }),
                            ),
                    )
                    .when(enabled, |row| row.children(size()))
            });

        div()
            .flex_none()
            .children(rows)
            .children(youtube)
            .child(self.destination_row(cx))
    }

    /// Length, expected size and where the format fits.
    fn summary(&self, cx: &App) -> String {
        let video = self.session.read(cx).video();
        let settings = self.settings(cx);
        let micros = video.frame_rate.frames_to_micros(video.duration());
        let frames = settings.frame_rate.micros_to_frames(micros);
        let bytes = self.estimated_bytes(&settings, frames);
        // SVT-AV1 can spend far less than it is given: until sampled, its size is a ceiling.
        let is_ceiling = settings.content.has_video()
            && settings.video_codec == VideoCodec::Av1
            && self.picture_size(&settings).is_none();
        let word = if is_ceiling {
            tr("up to", "до")
        } else {
            tr("about", "около")
        };
        let megabytes = if self.is_measuring(&settings, cx) {
            "…".to_owned()
        } else {
            bytes.div_ceil(BYTES_PER_MEGABYTE).to_string()
        };
        let size = format!("{word} {megabytes}\u{a0}{}", tr("MB", "МБ"));

        if settings.content.is_still() {
            return format!("{}, {size}", tr("One frame", "Один кадр"));
        }

        let seconds = (micros / MICROS_PER_SECOND) as u64;
        let length = match Language::current() {
            Language::English if seconds == 1 => "1 second".to_owned(),
            Language::English => format!("{seconds} seconds"),
            Language::Russian => format!(
                "{seconds} {}",
                plural(seconds, ["секунда", "секунды", "секунд"])
            ),
        };
        if settings.content == Content::SoundOnly {
            return format!("{length}, {size}");
        }

        let fits = match (
            settings.content.has_sound(),
            settings.audio_codec,
            settings.video_codec,
        ) {
            (true, AudioCodec::Opus, _) | (_, _, VideoCodec::Av1) => {
                let good = tr("Good for YouTube", "Подходит для YouTube");
                return format!("{length}, {size}. {good}");
            }
            (_, _, VideoCodec::H264) => tr(
                "Format accepted by every platform",
                "Формат подходит для всех площадок",
            ),
            (_, _, VideoCodec::Hevc) => tr(
                "Good for Reels, TikTok and YouTube",
                "Подходит для Reels, TikTok и YouTube",
            ),
            (_, _, VideoCodec::Vp9) => tr(
                "Good for TikTok and YouTube",
                "Подходит для TikTok и YouTube",
            ),
        };

        format!("{length}, {size}. {fits}")
    }

    fn length_warning(&self, cx: &App) -> Option<String> {
        let video = self.session.read(cx).video();
        if video.is_wide() || !self.choice.content.has_video() {
            return None;
        }

        let micros = video.frame_rate.frames_to_micros(video.duration());
        // This file is the whole video, Stories too, so each platform's limit counts.
        let limits = &cx.global::<Settings>().platforms;
        let too_long: Vec<_> = Platform::ALL
            .into_iter()
            .filter(|&platform| {
                let longest = i64::from(limits.rules(platform).max_seconds) * MICROS_PER_SECOND;
                micros > longest
            })
            .map(|platform| platform.name())
            .collect();
        let refused = tr("Too long for", "Слишком длинное для");
        (!too_long.is_empty()).then(|| format!("{refused}: {}", too_long.join(", ")))
    }

    fn details(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_none()
            .flex_col()
            .border_t_1()
            .border_color(theme::line())
            .pt(px(SECTION_GAP))
            .gap(px(SECTION_GAP))
            .when(self.is_custom, |details| {
                details
                    .child(self.video_options(cx))
                    .child(self.sound_column(cx))
                    .child(div().text_color(theme::muted()).child(self.summary(cx)))
            })
            .when(!self.is_custom, |details| {
                let settings = self.settings(cx);
                let video = self.session.read(cx).video();
                let micros = video.frame_rate.frames_to_micros(video.duration());
                let duration = clock_text(micros / MICROS_PER_SECOND);
                details.child(div().text_color(theme::muted()).child(format!(
                    "{} × {}, {duration}",
                    settings.width, settings.height
                )))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(COVER_GAP))
                    .children(self.cover.as_ref().map(|cover| {
                        img(cover.clone())
                            .w(px(COVER_WIDTH))
                            .h(px(COVER_HEIGHT))
                            .object_fit(ObjectFit::Contain)
                    }))
                    .child(
                        raised_button("choose-cover", tr("Cover image", "Картинка обложки"))
                            .on_click(cx.listener(|dialog, _, _, cx| {
                                dialog.choosing_cover = !dialog.choosing_cover;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.choosing_cover, |details| {
                details.child(self.cover_picker(cx))
            })
            .when(!self.is_custom, |details| {
                details.child(
                    raised_button("export-custom", tr("Custom settings", "Свои настройки"))
                        .self_start()
                        .gap(px(6.0))
                        .child(icon("chevron-right", px(14.0), theme::muted()))
                        .on_click(cx.listener(|dialog, _, window, cx| {
                            dialog.is_custom = true;
                            window.focus(&dialog.focus, cx);
                            dialog.try_encoders(cx);
                            cx.notify();
                        })),
                )
            })
    }

    fn footer(&self, show_details: bool, cx: &mut Context<Self>) -> Div {
        // How many files Stories become is not known while its pauses are not.
        let count = if self.waits_for_sound(cx) {
            0
        } else {
            self.platform_files(cx).len()
        };
        let label: SharedString = match (self.is_custom, count) {
            (false, 2..) => match Language::current() {
                Language::English => format!("Export {count} videos").into(),
                Language::Russian => format!("Экспортировать {count}\u{a0}видео").into(),
            },
            _ => tr("Export", "Экспортировать").into(),
        };
        let can_start = self.can_start(cx);
        let blocker = self.blocker(cx);
        let show = self.lost.as_ref().map(|&(frame, _)| {
            raised_button("show-lost", tr("Show", "Показать"))
                .h(px(SMALL_BUTTON_HEIGHT))
                .on_click(cx.listener(move |dialog, _, window, cx| dialog.show(frame, window, cx)))
        });

        div()
            .flex_none()
            .flex()
            .flex_col()
            .items_end()
            .border_t_1()
            .border_color(theme::line())
            .pt(px(SECTION_GAP))
            .children(blocker.map(|warning| {
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon("warning", px(14.0), theme::text()))
                    .child(div().min_w_0().line_clamp(2).text_ellipsis().child(warning))
                    .children(show)
            }))
            .children(
                self.correction
                    .map(|text| div().w_full().child(text.text())),
            )
            .child(
                Button::new("start-export")
                    .primary()
                    .label(label)
                    .h(px(BUTTON_HEIGHT))
                    .px(px(36.0))
                    .disabled(!can_start)
                    .on_click(cx.listener(|dialog, _, window, cx| dialog.start(window, cx))),
            )
            .child(
                export_details_button(show_details)
                    .self_start()
                    .on_click(cx.listener(move |dialog, event: &ClickEvent, window, cx| {
                        // A click may remove the control that has the keys; the button keeps them.
                        if !event.is_keyboard() {
                            window.focus(&dialog.focus, cx);
                        }
                        Settings::change(
                            |settings| settings.show_export_details = !show_details,
                            cx,
                        );
                        dialog.open = None;
                        dialog.choosing_cover = false;
                        cx.notify();
                    })),
            )
    }
}

/// A chosen bit rate says the size by itself, and a sample in SVT-AV1 takes gigabytes.
fn is_sampled(settings: &ExportSettings) -> bool {
    settings.video_bit_rate.is_none() && !is_software_av1(settings)
}

fn plain(label: impl Into<SharedString>, is_selected: bool) -> Choice {
    Choice {
        label: label.into(),
        is_selected,
        unavailable: None,
        ..Default::default()
    }
}

fn cannot_write(settings: &ExportSettings) -> SharedString {
    let name = CODECS
        .iter()
        .find(|(codec, _)| *codec == settings.video_codec)
        .map_or("", |(_, name)| name);
    let range = if settings.is_hdr { " HDR" } else { "" };
    format!(
        "{} {name}{range} {} × {}. {}",
        tr("Cannot write", "Не получится записать"),
        settings.width,
        settings.height,
        tr("Choose another format", "Выберите другой формат")
    )
    .into()
}

fn is_writable(folder: &Path) -> bool {
    let number = WRITE_PROBE.fetch_add(1, Ordering::Relaxed);
    let probe = folder.join(format!(
        ".video-editor-write-test-{}-{number}",
        std::process::id()
    ));
    let Ok(file) = std::fs::File::create_new(&probe) else {
        return false;
    };
    drop(file);
    let _ = std::fs::remove_file(&probe);
    true
}

/// The last two folders: the end of a path is what tells one place from another.
pub(super) fn short_path(folder: &Path) -> String {
    folder
        .parent()
        .and_then(Path::file_name)
        .zip(folder.file_name())
        .map_or_else(
            || folder.display().to_string(),
            |(parent, last)| format!("…/{}/{}", parent.to_string_lossy(), last.to_string_lossy()),
        )
}

pub(super) fn path_label(id: impl Into<ElementId>, label: String, path: &Path) -> Stateful<Div> {
    let full = path.display().to_string();
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .text_sm()
        .text_color(theme::muted())
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
        .child(label)
}

pub(super) fn export_details_button(is_open: bool) -> Stateful<Div> {
    let label = if is_open {
        tr("Show less", "Свернуть")
    } else {
        tr("Show more", "Показать больше")
    };

    quiet_button("export-details", label)
        .aria_expanded(is_open)
        .gap(px(6.0))
        .text_color(theme::muted())
        .child(icon("chevron-down", px(14.0), theme::muted()))
}

impl Render for ExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let show_details = cx.global::<Settings>().show_export_details;
        if show_details {
            self.sample_size(cx);
        }
        let page = if self.is_custom {
            self.custom_page(window, cx)
        } else {
            self.platform_page(show_details, cx)
        };
        let room = window_room(window);
        let title = if self.is_custom {
            tr("Custom settings", "Свои настройки")
        } else {
            tr("Export", "Экспорт")
        };

        popover_surface()
            .id(if self.is_custom {
                "custom-export"
            } else {
                "platform-export"
            })
            .track_focus(&self.focus)
            .key_context(DIALOG_KEY_CONTEXT)
            .on_action(cx.listener(|dialog, _: &NextControl, window, cx| {
                dialog.move_focus(Window::focus_next, window, cx);
            }))
            .on_action(cx.listener(|dialog, _: &PreviousControl, window, cx| {
                dialog.move_focus(Window::focus_prev, window, cx);
            }))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|dialog, _: &CloseTop, window, cx| {
                if dialog.open.is_some() {
                    dialog.close_list(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .w(px(DIALOG_WIDTH).min(room.width - px(EDGE * 2.0)))
            .max_h(room.height - px(WINDOW_MARGIN))
            .overflow_y_scroll()
            .px(px(EDGE))
            .py(px(SECTION_GAP * 2.0))
            .flex()
            .flex_col()
            .gap(px(SECTION_GAP))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title)
                    .child(
                        icon_button(
                            "close-export",
                            "close",
                            tr("Close", "Закрыть"),
                            theme::muted(),
                        )
                        .on_click(cx.listener(|dialog, _, window, cx| {
                            let editor = dialog.editor.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = editor
                                    .update(cx, |editor, cx| editor.close_overlay(window, cx));
                            });
                        })),
                    ),
            )
            .when(self.is_custom, |dialog| {
                let platforms = tr("Platforms", "Площадки");
                dialog.child(
                    raised_button("export-platforms", platforms)
                        .self_start()
                        .flex_row_reverse()
                        .gap(px(6.0))
                        .child(icon("back", px(14.0), theme::muted()))
                        .on_click(cx.listener(|dialog, _, window, cx| {
                            dialog.is_custom = false;
                            window.focus(&dialog.focus, cx);
                            dialog.open = None;
                            dialog.correction = None;
                            dialog.try_encoders(cx);
                            cx.notify();
                        })),
                )
            })
            .child(page)
            .when(self.cover_refused, |dialog| {
                dialog.child(div().flex_none().child(tr(
                    "Could not open the image. Choose another one.",
                    "Не удалось открыть картинку. Выберите другую.",
                )))
            })
            .children(self.remark_list(cx))
            .child(self.footer(show_details, cx))
            .when(show_details, |dialog| dialog.child(self.details(cx)))
    }
}

/// The list under the percent in the title bar.
pub struct ExportQueue {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    _session_changed: Subscription,
}

impl ExportQueue {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            editor,
        }
    }

    fn cancel_button(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        icon_button(
            ("cancel-export", index),
            "close",
            tr("Cancel", "Отменить"),
            theme::text(),
        )
        .mr(px(-8.0))
        .on_click(cx.listener(move |queue, _, _, cx| {
            queue
                .session
                .update(cx, |session, cx| session.cancel_export(index, cx));
        }))
    }
}

enum QueueRow {
    WaitingForSound,
    Queued,
    Running(u32),
    Done(PathBuf, Arc<Project>),
    Failed(SharedString),
    CopyFailed(SharedString, PathBuf),
}

impl Render for ExportQueue {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<(SharedString, QueueRow)> = self
            .session
            .read(cx)
            .exports
            .iter()
            .map(|export| {
                let row = match &export.state {
                    ExportState::WaitingForSound { .. } => QueueRow::WaitingForSound,
                    ExportState::Queued | ExportState::Preparing(_) => QueueRow::Queued,
                    ExportState::Running(job) => match job.status() {
                        ExportStatus::Running { percent } => QueueRow::Running(percent),
                        _ => QueueRow::Running(100),
                    },
                    ExportState::Copying { .. } => QueueRow::Running(100),
                    ExportState::CopyFailed { reason, rendered } => {
                        QueueRow::CopyFailed(copy_failed_text(*reason), rendered.clone())
                    }
                    ExportState::Done(path) => QueueRow::Done(path.clone(), export.edit().clone()),
                    ExportState::Failed {
                        missing_file,
                        unreadable_source,
                        cause,
                    } => QueueRow::Failed(failed_text(
                        missing_file.as_deref(),
                        unreadable_source.as_ref(),
                        cause.as_ref(),
                        export.settings(),
                    )),
                };
                (export.name.clone(), row)
            })
            .collect();
        // One line for one failure, with the names of everything it stopped.
        let mut grouped: Vec<(usize, SharedString, QueueRow)> = Vec::new();
        for (index, (name, row)) in rows.into_iter().enumerate() {
            let same = grouped.iter_mut().find(|(_, _, earlier)| {
                matches!((earlier, &row), (QueueRow::Failed(a), QueueRow::Failed(b)) if a == b)
            });
            match same {
                Some((_, names, _)) => *names = format!("{names}, {name}").into(),
                None => grouped.push((index, name, row)),
            }
        }

        let rows: Vec<AnyElement> = grouped
            .into_iter()
            .map(|(index, name, row)| self.row(index, name, row, cx))
            .collect();

        popover_surface()
            .w(px(QUEUE_WIDTH))
            .px(px(24.0))
            .py(px(8.0))
            .when(rows.is_empty(), |queue| queue.invisible())
            .children(rows)
    }
}

impl ExportQueue {
    fn row(
        &self,
        index: usize,
        name: SharedString,
        state: QueueRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // One failure can stop several files: their names wrap, so none is cut off.
        let is_failed = matches!(state, QueueRow::Failed(_));
        let name = match &state {
            QueueRow::CopyFailed(_, path) => path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
                .into(),
            _ => name,
        };
        let line = div()
            .relative()
            .min_h(px(48.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .min_w_0()
                    .when(!is_failed, |name| name.truncate())
                    .text_size(px(12.0))
                    .child(name),
            );
        let status = |text: SharedString| div().ml_auto().text_color(theme::muted()).child(text);
        let session = self.session.read(cx);
        let renders = session.folder().join(files::RENDERS);
        let (folder, caption) = match &state {
            QueueRow::Done(path, _) | QueueRow::CopyFailed(_, path) => {
                (path.parent(), tr("Saved to", "Сохранено в"))
            }
            QueueRow::Failed(_) => (None, ""),
            _ => (
                session.exports[index].target.as_deref().or(Some(&renders)),
                tr("Saving to", "Сохраняется в"),
            ),
        };
        let destination = folder.map(|folder| {
            path_label(
                ("queued-destination", index),
                format!("{caption} {}", short_path(folder)),
                folder,
            )
        });
        let show = |path: PathBuf| {
            quiet_button(
                ("show-export", index),
                tr("Show in folder", "Показать в папке"),
            )
            .on_click(move |_, _, cx| cx.reveal_path(&path))
        };

        let line = match state {
            QueueRow::WaitingForSound => line
                .child(status(
                    tr("Waits for the sound", "Ждёт разбора звука").into(),
                ))
                .child(self.cancel_button(index, cx)),
            QueueRow::Queued => line
                .child(status(tr("Waiting", "В очереди").into()))
                .child(self.cancel_button(index, cx)),
            QueueRow::Running(percent) => line
                .child(div().ml_auto().child(format!("{percent}\u{a0}%")))
                .child(self.cancel_button(index, cx))
                .child(
                    div()
                        .absolute()
                        .bottom(px(2.0))
                        .left_0()
                        .w_full()
                        .h(px(2.0))
                        .rounded(px(1.0))
                        .bg(theme::track())
                        .child(
                            div()
                                .h_full()
                                .w(relative(percent as f32 / 100.0))
                                .rounded(px(1.0))
                                .bg(theme::accent()),
                        ),
                ),
            QueueRow::Done(path, edit) => {
                return div()
                    .pb(px(8.0))
                    .child(
                        line.child(icon("check", px(16.0), theme::text()))
                            .child(show(path).ml_auto()),
                    )
                    .children(destination)
                    .child(
                        quiet_button(
                            ("open-export", index),
                            tr("Open this version", "Открыть эту версию"),
                        )
                        .on_click(cx.listener(
                            move |queue, _, window, cx| {
                                if queue.session.update(cx, |session, cx| {
                                    session.open_render_edit(&edit, window, cx)
                                }) {
                                    let editor = queue.editor.clone();
                                    window.defer(cx, move |window, cx| {
                                        let _ = editor.update(cx, |editor, cx| {
                                            editor.dismiss_overlay(window, cx)
                                        });
                                    });
                                }
                            },
                        )),
                    )
                    .into_any_element();
            }
            QueueRow::Failed(text) => {
                return div()
                    .pb(px(8.0))
                    .child(line.child(icon("warning", px(16.0), theme::text())))
                    .child(div().text_color(theme::muted()).child(text))
                    .into_any_element();
            }
            QueueRow::CopyFailed(text, rendered) => {
                return div()
                    .pb(px(8.0))
                    .child(
                        line.child(icon("warning", px(16.0), theme::text()))
                            .child(div().ml_auto().child(self.cancel_button(index, cx))),
                    )
                    .children(destination)
                    .child(div().text_color(theme::muted()).child(text))
                    .child(
                        div().flex().justify_between().child(show(rendered)).child(
                            raised_button(
                                ("retry-copy", index),
                                tr("Try copy again", "Скопировать ещё раз"),
                            )
                            .on_click(cx.listener(
                                move |queue, _, _, cx| {
                                    queue
                                        .session
                                        .update(cx, |session, cx| session.retry_copy(index, cx));
                                },
                            )),
                        ),
                    )
                    .into_any_element();
            }
        };
        div()
            .child(line)
            .children(destination)
            .pb(px(8.0))
            .into_any_element()
    }
}

fn copy_failed_text(reason: Option<io::ErrorKind>) -> SharedString {
    let why = match reason {
        Some(io::ErrorKind::PermissionDenied) => tr(
            "no permission. Allow writing there, then copy again",
            "нет прав на запись. Разрешите запись и скопируйте ещё раз",
        ),
        Some(io::ErrorKind::StorageFull) => tr(
            "the disk is full. Free some space, then copy again",
            "диск заполнен. Освободите место и скопируйте ещё раз",
        ),
        Some(io::ErrorKind::NotFound) => tr(
            "the folder is gone. Put it back, then copy again",
            "папки больше нет. Верните её и скопируйте ещё раз",
        ),
        _ => tr(
            "the copy failed. Check the folder, then copy again",
            "не удалось скопировать. Проверьте папку и скопируйте ещё раз",
        ),
    };
    match Language::current() {
        Language::English => format!("Saved in the project, not in your folder: {why}").into(),
        Language::Russian => format!("Сохранено в проекте, но не в вашей папке: {why}").into(),
    }
}

fn cause_text(cause: Option<&ExportFailure>, settings: &ExportSettings) -> SharedString {
    match cause {
        Some(ExportFailure::NoEncoder) => cannot_write(settings),
        Some(ExportFailure::Io(
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded,
        )) => tr(
            "The disk is full. Free some space and export again.",
            "Диск заполнен. Освободите место и повторите экспорт.",
        )
        .into(),
        Some(ExportFailure::Io(_)) => tr(
            "No access to the export folder. Check it and export again.",
            "Нет доступа к папке экспорта. Проверьте её и повторите экспорт.",
        )
        .into(),
        Some(ExportFailure::Other(_)) => tr(
            "Export failed. Try again or choose another format.",
            "Экспорт не получился. Повторите или выберите другой формат.",
        )
        .into(),
        // Only a failure with a missing or unreadable file has no cause, and it has its own text.
        None => tr("Export failed", "Ошибка экспорта").into(),
    }
}

fn failed_text(
    missing_file: Option<&str>,
    unreadable_source: Option<&ExportReadFailure>,
    cause: Option<&ExportFailure>,
    settings: &ExportSettings,
) -> SharedString {
    match unreadable_source {
        Some(ExportReadFailure::Overlay) => {
            return tr(
                "Cannot read an overlay. Replace or remove it and export again.",
                "Наложение не прочитано. Замените или удалите его и повторите экспорт.",
            )
            .into();
        }
        Some(ExportReadFailure::Source { name, at_ms }) => {
            let message = super::preview::source_failure_text(name);
            return match at_ms {
                Some(at_ms) => format!("{message} · {}", crate::parts::clock_text(at_ms / 1_000)),
                None => message,
            }
            .into();
        }
        None => {}
    }

    match (missing_file, Language::current()) {
        (None, _) => cause_text(cause, settings),
        (Some(name), Language::English) => {
            format!("Restore “{name}” to the project folder and export again.").into()
        }
        (Some(name), Language::Russian) => {
            format!("Верните «{name}» в папку проекта и повторите экспорт.").into()
        }
    }
}

fn stories_seconds(cx: &App) -> u32 {
    cx.global::<Settings>()
        .platforms
        .rules(Platform::Stories)
        .max_seconds
}

/// What the person ticked for this project the last time, else its platform, else every one.
fn first_chosen(session: &Session, cx: &App) -> [bool; Platform::ALL.len()] {
    let remembered = cx
        .global::<Settings>()
        .export_platforms
        .get(&session.project().project_id);
    let own = session.video().active_platform();

    Platform::ALL.map(|platform| match (remembered, own) {
        (Some(platforms), _) => platforms.contains(&platform),
        (None, Some(own)) => own == platform,
        (None, None) => true,
    })
}
