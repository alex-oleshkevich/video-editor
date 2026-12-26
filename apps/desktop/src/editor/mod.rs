mod captions_panel;
mod chat;
mod clip_properties;
mod color_panel;
mod compare;
mod create_tab;
mod created;
mod crop;
mod dragged;
mod effects_panel;
mod export_choice;
mod export_dialog;
mod export_fields;
mod font_items;
mod history_tab;
pub mod history_text;
mod look_edits;
mod media_panel;
mod menus;
mod panel;
mod platform_view;
mod preview;
mod project_files;
mod property_parts;
mod rail;
mod right_panel;
mod shortcuts;
mod sound_panel;
mod speech_job;
mod style_sample;
mod text_panel;
mod text_properties;
mod timeline;
mod title_bar;
mod track_heads;
pub(crate) use track_heads::track_name;
mod transition_properties;
mod transitions_panel;
mod video_list;

use std::path::PathBuf;

use editor_core::Edge;

use gpui::profiler::{FrameDurationSnapshot, InputLatencySnapshot};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, ExternalPaths, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, Pixels, Render, StyleRefinement,
    Styled, Subscription, WeakEntity, Window, actions, div, prelude::*, px,
};
use gpui::{ClickEvent, CursorStyle, DragMoveEvent, Empty, StatefulInteractiveElement};

use crate::app::Workspace;
use crate::language::tr;
use crate::parts::window_room;
use crate::parts::{icon, quiet_button};
use crate::session::{Panel, Session};
use crate::settings::{Page, Settings};
use crate::theme;
use gpui_component::window_paddings;

use captions_panel::CaptionsPanel;
use chat::ChatView;
use color_panel::ColorPanel;
pub use dragged::{DragGhost, DraggedFile};
use effects_panel::EffectsPanel;
pub use export_choice::ExportChoice;
use export_dialog::{ExportDialog, ExportQueue};
use media_panel::MediaPanel;
use platform_view::FormatBar;
use preview::PreviewView;
use project_files::ProjectFiles;
use rail::RailView;
use right_panel::RightPanel;
use sound_panel::SoundPanel;
use text_panel::TextPanel;
use timeline::{TimelineView, Toward};
use title_bar::TitleBarView;
use transitions_panel::TransitionsPanel;

pub const TITLE_HEIGHT: Pixels = px(52.0);
pub const TIMELINE_HEIGHT: f32 = 252.0;
/// The tools, the ruler and two rows.
const LOWEST_TIMELINE: f32 = 168.0;
/// The picture never gets smaller than 200, plus the room around it.
const LOWEST_CENTER: f32 = 254.0;
const RESIZE_REACH: Pixels = px(6.0);
pub const RAIL_WIDTH: Pixels = px(72.0);
pub const PANEL_RIGHT: Pixels = px(372.0);
pub const CHAT_WIDTH: Pixels = px(340.0);
/// What Shift with an arrow moves the playhead by.
const LEAP_FRAMES: i64 = 10;

const KEY_CONTEXT: &str = "Editor";
const EDITING_KEYS: &str = "Editor && !Input && !Dialog";
const STEP_KEYS: &str = "Editor && !Input && !Dialog && !Slider";
const DIALOG_KEY_CONTEXT: &str = "Dialog";

actions!(
    editor,
    [
        TogglePlayback,
        Undo,
        Redo,
        SplitClip,
        DeleteClip,
        EditText,
        EditTextByEnter,
        StepBack,
        StepForward,
        GoToStart,
        GoToEnd,
        ZoomIn,
        ZoomOut,
        ImportFiles,
        OpenExport,
        CloseTop,
        NextControl,
        PreviousControl,
        LogFrameTimes,
        TrimStart,
        TrimEnd,
        PlayBack,
        Pause,
        Play,
        ToggleSnapping,
        FitTimeline,
        LeapBack,
        LeapForward,
        PreviousCut,
        NextCut,
        SelectPrevious,
        SelectNext,
        SelectAbove,
        SelectBelow,
        ToggleMarker,
        SelectAll,
        CopyItems,
        CutItems,
        PasteItems,
        DuplicateItems,
        MuteItems,
        ToggleFullScreen,
        ShowShortcuts,
    ]
);

macro_rules! secondary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("space", TogglePlayback, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("z"), Undo, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("shift-z"), Redo, Some(EDITING_KEYS)),
        KeyBinding::new("s", SplitClip, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("b"), SplitClip, Some(EDITING_KEYS)),
        KeyBinding::new("delete", DeleteClip, Some(EDITING_KEYS)),
        KeyBinding::new("backspace", DeleteClip, Some(EDITING_KEYS)),
        KeyBinding::new("left", StepBack, Some(STEP_KEYS)),
        KeyBinding::new("right", StepForward, Some(STEP_KEYS)),
        KeyBinding::new("home", GoToStart, Some(EDITING_KEYS)),
        KeyBinding::new("end", GoToEnd, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("="), ZoomIn, Some(KEY_CONTEXT)),
        KeyBinding::new(secondary!("-"), ZoomOut, Some(KEY_CONTEXT)),
        KeyBinding::new(secondary!("i"), ImportFiles, Some(KEY_CONTEXT)),
        KeyBinding::new(secondary!("e"), OpenExport, Some(KEY_CONTEXT)),
        KeyBinding::new("tab", NextControl, Some(DIALOG_KEY_CONTEXT)),
        KeyBinding::new("shift-tab", PreviousControl, Some(DIALOG_KEY_CONTEXT)),
        KeyBinding::new("escape", CloseTop, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", EditTextByEnter, Some(EDITING_KEYS)),
        KeyBinding::new("q", TrimStart, Some(EDITING_KEYS)),
        KeyBinding::new("w", TrimEnd, Some(EDITING_KEYS)),
        KeyBinding::new("j", PlayBack, Some(EDITING_KEYS)),
        KeyBinding::new("k", Pause, Some(EDITING_KEYS)),
        KeyBinding::new("l", Play, Some(EDITING_KEYS)),
        KeyBinding::new("n", ToggleSnapping, Some(EDITING_KEYS)),
        KeyBinding::new("shift-z", FitTimeline, Some(EDITING_KEYS)),
        KeyBinding::new("shift-left", LeapBack, Some(STEP_KEYS)),
        KeyBinding::new("shift-right", LeapForward, Some(STEP_KEYS)),
        KeyBinding::new("up", PreviousCut, Some(STEP_KEYS)),
        KeyBinding::new("down", NextCut, Some(STEP_KEYS)),
        KeyBinding::new("alt-left", SelectPrevious, Some(STEP_KEYS)),
        KeyBinding::new("alt-right", SelectNext, Some(STEP_KEYS)),
        KeyBinding::new("alt-up", SelectAbove, Some(STEP_KEYS)),
        KeyBinding::new("alt-down", SelectBelow, Some(STEP_KEYS)),
        KeyBinding::new("m", ToggleMarker, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("y"), Redo, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("a"), SelectAll, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("c"), CopyItems, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("x"), CutItems, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("v"), PasteItems, Some(EDITING_KEYS)),
        KeyBinding::new(secondary!("d"), DuplicateItems, Some(EDITING_KEYS)),
        KeyBinding::new("f", ToggleFullScreen, Some(EDITING_KEYS)),
        KeyBinding::new("?", ShowShortcuts, Some(EDITING_KEYS)),
        KeyBinding::new("f1", ShowShortcuts, Some(EDITING_KEYS)),
        KeyBinding::new("f12", LogFrameTimes, Some(KEY_CONTEXT)),
    ]);
}

pub struct EditorView {
    workspace: WeakEntity<Workspace>,
    session: Entity<Session>,
    focus: FocusHandle,
    title_bar: Entity<TitleBarView>,
    rail: Entity<RailView>,
    preview: Entity<PreviewView>,
    format_bar: Entity<FormatBar>,
    timeline: Entity<TimelineView>,
    right_panel: Entity<RightPanel>,
    media_panel: Entity<MediaPanel>,
    text_panel: Entity<TextPanel>,
    captions_panel: Entity<CaptionsPanel>,
    sound_panel: Entity<SoundPanel>,
    color_panel: Entity<ColorPanel>,
    effects_panel: Entity<EffectsPanel>,
    transitions_panel: Entity<TransitionsPanel>,
    overlay: Option<Overlay>,
    /// Shown instead of the editor, which stays as it was.
    files: Option<Entity<ProjectFiles>>,
    full_screen: Option<FullScreen>,
    measured: Option<(FrameDurationSnapshot, InputLatencySnapshot, usize)>,
    _session_changed: Subscription,
    _focus_lost: Subscription,
}

/// The video alone, over everything else.
struct FullScreen {
    /// Whether the window has to leave full screen again.
    has_taken_the_window: bool,
}

/// Marks the drag of the timeline's top edge.
struct ResizeTimeline;

/// The height of the timeline as the person left it, kept where the window has room for it.
pub fn timeline_height(window: &Window, cx: &App) -> f32 {
    let wanted = cx
        .global::<Settings>()
        .timeline_height
        .unwrap_or(TIMELINE_HEIGHT);
    let most = f32::from(window_room(window).height - TITLE_HEIGHT) - LOWEST_CENTER;

    wanted.min(most).max(LOWEST_TIMELINE)
}

enum Overlay {
    Export(Entity<ExportDialog>),
    Queue(Entity<ExportQueue>),
    Videos(FocusHandle),
    Shortcuts(FocusHandle),
}

impl EditorView {
    pub fn new(
        session: Entity<Session>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.weak_entity();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        crate::creation::jobs(cx).update(cx, |jobs, _| jobs.opened(&session, window));

        Self {
            workspace: workspace.clone(),
            focus,
            title_bar: cx.new(|cx| TitleBarView::new(session.clone(), editor.clone(), cx)),
            rail: cx.new(|cx| RailView::new(session.clone(), cx)),
            preview: cx.new(|cx| PreviewView::new(session.clone(), cx)),
            format_bar: cx.new(|cx| FormatBar::new(session.clone(), window, cx)),
            timeline: cx.new(|cx| TimelineView::new(session.clone(), cx)),
            right_panel: {
                let chat =
                    cx.new(|cx| ChatView::new(session.clone(), workspace.clone(), window, cx));
                cx.new(|cx| RightPanel::new(session.clone(), chat, window, cx))
            },
            media_panel: cx.new(|cx| MediaPanel::new(session.clone(), editor.clone(), cx)),
            text_panel: cx.new(|cx| TextPanel::new(session.clone(), window, cx)),
            captions_panel: cx.new(|cx| CaptionsPanel::new(session.clone(), window, cx)),
            sound_panel: cx.new(|cx| SoundPanel::new(session.clone(), editor.clone(), cx)),
            color_panel: cx.new(|cx| ColorPanel::new(session.clone(), window, cx)),
            effects_panel: cx.new(|cx| EffectsPanel::new(session.clone(), cx)),
            transitions_panel: cx.new(|cx| TransitionsPanel::new(session.clone(), cx)),
            overlay: None,
            files: None,
            full_screen: None,
            measured: None,
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            // A deleted thing takes the focus with it, and the shortcuts would stop.
            _focus_lost: cx.on_focus_lost(window, |editor, window, cx| {
                if editor.files.is_none() {
                    window.focus(&editor.focus, cx);
                }
            }),
            session,
        }
    }

    pub fn session(&self) -> &Entity<Session> {
        &self.session
    }

    pub fn show_projects(&self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| workspace.show_projects(window, cx));
        });
    }

    pub fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.read(cx).video().clips.is_empty() {
            return;
        }

        let session = self.session.clone();
        let editor = cx.weak_entity();
        self.overlay = Some(Overlay::Export(
            cx.new(|cx| ExportDialog::new(session, editor, window, cx)),
        ));
        cx.notify();
    }

    pub fn toggle_export_queue(&mut self, cx: &mut Context<Self>) {
        self.overlay = match self.overlay {
            Some(Overlay::Queue(_)) => None,
            _ => {
                let session = self.session.clone();
                Some(Overlay::Queue(cx.new(|cx| ExportQueue::new(session, cx))))
            }
        };
        cx.notify();
    }

    pub fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn show_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        let playback = self.session.read(cx).playback.clone();
        playback.update(cx, |playback, cx| {
            if playback.is_playing() {
                playback.toggle(window, cx);
            }
        });

        let session = self.session.clone();
        let editor = cx.weak_entity();
        self.files = Some(cx.new(|cx| ProjectFiles::new(session, editor, window, cx)));
        cx.notify();
    }

    pub fn close_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn show_settings_page(&self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.show_settings_page(page, window, cx);
            });
        });
    }

    pub fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        cx.spawn_in(window, async move |_, cx| {
            let Some(files) = rfd::AsyncFileDialog::new()
                .set_title(tr("Add files", "Добавить файлы"))
                .pick_files()
                .await
            else {
                return;
            };
            let paths: Vec<PathBuf> = files.iter().map(|file| file.path().to_owned()).collect();
            let _ = session.update_in(cx, |session, window, cx| session.import(paths, window, cx));
        })
        .detach();
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.full_screen.take() {
            Some(full_screen) => {
                if full_screen.has_taken_the_window && window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
            }
            None => {
                let has_taken_the_window = !window.is_fullscreen();
                if has_taken_the_window {
                    window.toggle_fullscreen();
                }
                self.overlay = None;
                self.full_screen = Some(FullScreen {
                    has_taken_the_window,
                });
            }
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn show_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.overlay = Some(Overlay::Shortcuts(focus));
        cx.notify();
    }

    fn close_top(&mut self, _: &CloseTop, window: &mut Window, cx: &mut Context<Self>) {
        if self.full_screen.is_some() {
            self.toggle_full_screen(window, cx);
            return;
        }
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
            return;
        }
        if self
            .color_panel
            .update(cx, |panel, cx| panel.stop_matching(cx))
        {
            return;
        }
        if crop::is_cropping(self.session.read(cx), cx) {
            crop::cancel(&self.session, window, cx);
            window.focus(&self.focus, cx);
            return;
        }

        self.session.update(cx, |session, cx| {
            if session.panel.take().is_some() {
                cx.notify();
            } else {
                session.select(None, cx);
            }
        });
        window.focus(&self.focus, cx);
    }

    /// The times since the last call, so one step of a test is measured alone.
    fn log_frame_times(&mut self, _: &LogFrameTimes, window: &mut Window, cx: &mut Context<Self>) {
        let now = window.frame_duration_snapshot();
        let input = window.input_latency_snapshot();
        let skipped = self.session.read(cx).playback.read(cx).skipped_frames;
        let measured = (now.clone(), input.clone(), skipped);
        let Some((before, input_before, skipped_before)) = self.measured.replace(measured) else {
            return;
        };

        for (name, mut times, before) in [
            (
                "input_to_present",
                input.latency_histogram,
                input_before.latency_histogram,
            ),
            (
                "dirty_to_present",
                now.dirty_to_present_histogram,
                before.dirty_to_present_histogram,
            ),
            (
                "draw",
                now.draw_duration_histogram,
                before.draw_duration_histogram,
            ),
            (
                "present_interval",
                now.present_interval_histogram,
                before.present_interval_histogram,
            ),
        ] {
            if times.subtract(&before).is_err() {
                continue;
            }
            let millis = |nanos: u64| nanos as f64 / 1e6;
            tracing::warn!(
                name,
                count = times.len(),
                p50 = millis(times.value_at_quantile(0.5)),
                p95 = millis(times.value_at_quantile(0.95)),
                p99 = millis(times.value_at_quantile(0.99)),
                max = millis(times.max()),
                "frame times in milliseconds"
            );
        }
        tracing::warn!(
            skipped = skipped - skipped_before,
            "video frames passed over"
        );
    }

    fn overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.overlay.as_ref()? {
            Overlay::Export(dialog) => Some(
                crate::parts::dialog_shade(
                    cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
                    dialog.clone().into_any_element(),
                )
                .into_any_element(),
            ),
            Overlay::Videos(focus) => Some(self.video_list(focus, cx)),
            Overlay::Shortcuts(focus) => Some(
                crate::parts::dialog_shade(
                    cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
                    shortcuts::list(focus, cx),
                )
                .into_any_element(),
            ),
            Overlay::Queue(queue) => Some(
                div()
                    .absolute()
                    .top(px(52.0))
                    .right(px(24.0))
                    .on_mouse_down_out(
                        cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
                    )
                    .child(queue.clone())
                    .into_any_element(),
            ),
        }
    }

    fn resize_timeline(&mut self, height: Option<f32>, cx: &mut Context<Self>) {
        Settings::change(|settings| settings.timeline_height = height, cx);
        // Both are drawn from their caches and depend on the height.
        self.rail.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn message(&self, timeline_height: Pixels, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.session.read(cx);
        // A change that is not on the disk matters more than any other news, and stays until it is.
        let is_unsaved = session.is_unsaved();
        let message = if is_unsaved {
            tr(
                "Not saved. Check the free disk space",
                "Не сохранено. Проверьте место на диске",
            )
            .to_owned()
        } else {
            session.message.clone()?
        };
        let button = if is_unsaved {
            quiet_button("save-again", tr("Retry", "Повторить")).on_click(
                cx.listener(|editor, _, _, cx| editor.session.update(cx, Session::save_again)),
            )
        } else {
            quiet_button("close-message", tr("Got it", "Понятно")).on_click(cx.listener(
                |editor, _, _, cx| {
                    editor.session.update(cx, |session, cx| {
                        session.message = None;
                        cx.notify();
                    });
                },
            ))
        };

        Some(
            crate::parts::popover_surface()
                .absolute()
                .bottom(timeline_height + px(16.0))
                .left(px(96.0))
                .pl(px(16.0))
                .pr(px(8.0))
                .h(px(48.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(icon("warning", px(20.0), theme::text()))
                .child(div().max_w(px(360.0)).truncate().child(message))
                .child(button.mx_0().px(px(8.0)))
                .into_any_element(),
        )
    }

    fn play(&mut self, is_wanted: bool, window: &mut Window, cx: &mut Context<Self>) {
        let playback = self.session.read(cx).playback.clone();
        playback.update(cx, |playback, cx| {
            if playback.is_playing() != is_wanted {
                playback.toggle(window, cx);
            }
        });
    }

    /// J stops and goes back a second: the player has no reverse.
    fn play_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let second = self
            .session
            .read(cx)
            .video()
            .frame_rate
            .micros_to_frames(1_000_000);
        self.play(false, window, cx);
        self.step(-second, window, cx);
    }

    fn go_to_cut(&mut self, is_forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let playback = session.playback.clone();
        let frame = session
            .video()
            .next_cut(playback.read(cx).frame(), is_forward);
        playback.update(cx, |playback, cx| playback.seek(frame, window, cx));
    }

    fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Session, &mut Window, &mut Context<Session>),
    ) {
        self.session
            .update(cx, |session, cx| act(session, window, cx));
    }

    fn step(&mut self, frames: i64, window: &mut Window, cx: &mut Context<Self>) {
        let playback = self.session.read(cx).playback.clone();
        playback.update(cx, |playback, cx| {
            playback.seek(playback.frame() + frames, window, cx);
        });
    }
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(files) = &self.files {
            return files.clone().into_any_element();
        }

        let session = self.session.read(cx);
        let panel_right = if session.panel.is_some() {
            PANEL_RIGHT
        } else {
            RAIL_WIDTH
        };

        let fill = StyleRefinement::default().size_full();
        let panel = session.panel.map(|panel| match panel {
            Panel::Media => self
                .media_panel
                .clone()
                .cached(fill.clone())
                .into_any_element(),
            Panel::Text => self
                .text_panel
                .clone()
                .cached(fill.clone())
                .into_any_element(),
            Panel::Captions => self
                .captions_panel
                .clone()
                .cached(fill.clone())
                .into_any_element(),
            Panel::Sound => self
                .sound_panel
                .clone()
                .cached(fill.clone())
                .into_any_element(),
            Panel::Effects => self
                .effects_panel
                .clone()
                .cached(fill.clone())
                .into_any_element(),
            Panel::Transitions => self
                .transitions_panel
                .clone()
                .cached(fill.clone())
                .into_any_element(),
            Panel::Color => self
                .color_panel
                .clone()
                .cached(fill.clone())
                .into_any_element(),
        });
        let timeline_height = px(timeline_height(window, cx));
        let overlay = self.overlay(cx);
        let message = self.message(timeline_height, cx);
        let moving_parts = self.timeline.read(cx).moving_parts(cx);

        div()
            .id("editor")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .on_action(cx.listener(|editor, _: &TogglePlayback, window, cx| {
                let playback = editor.session.read(cx).playback.clone();
                playback.update(cx, |playback, cx| playback.toggle(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &Undo, window, cx| {
                editor
                    .session
                    .update(cx, |session, cx| session.undo(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &Redo, window, cx| {
                editor
                    .session
                    .update(cx, |session, cx| session.redo(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &SplitClip, window, cx| {
                editor
                    .session
                    .update(cx, |session, cx| session.split_at_playhead(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &DeleteClip, window, cx| {
                editor
                    .session
                    .update(cx, |session, cx| session.delete_selected(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &StepBack, window, cx| editor.step(-1, window, cx)))
            .on_action(
                cx.listener(|editor, _: &StepForward, window, cx| editor.step(1, window, cx)),
            )
            .on_action(cx.listener(|editor, _: &GoToStart, window, cx| {
                editor.step(i64::from(i32::MIN), window, cx);
            }))
            .on_action(cx.listener(|editor, _: &GoToEnd, window, cx| {
                editor.step(i64::from(i32::MAX), window, cx);
            }))
            .on_action(cx.listener(|editor, _: &ZoomIn, _, cx| {
                editor
                    .timeline
                    .update(cx, |timeline, cx| timeline.zoom_by(1, cx));
            }))
            .on_action(cx.listener(|editor, _: &ZoomOut, _, cx| {
                editor
                    .timeline
                    .update(cx, |timeline, cx| timeline.zoom_by(-1, cx));
            }))
            .on_action(
                cx.listener(|editor, _: &ImportFiles, window, cx| editor.choose_files(window, cx)),
            )
            .on_action(
                cx.listener(|editor, _: &OpenExport, window, cx| editor.open_export(window, cx)),
            )
            .on_action(cx.listener(|editor, _: &TrimStart, window, cx| {
                editor.edit(window, cx, |session, window, cx| {
                    session.trim_to_playhead(Edge::Start, window, cx);
                });
            }))
            .on_action(cx.listener(|editor, _: &TrimEnd, window, cx| {
                editor.edit(window, cx, |session, window, cx| {
                    session.trim_to_playhead(Edge::End, window, cx);
                });
            }))
            .on_action(cx.listener(|editor, _: &ToggleMarker, window, cx| {
                editor.edit(window, cx, Session::toggle_marker);
            }))
            .on_action(cx.listener(|editor, _: &SelectAll, window, cx| {
                editor.edit(window, cx, |session, _, cx| session.pick_all(cx));
            }))
            .on_action(cx.listener(|editor, _: &CopyItems, window, cx| {
                editor.edit(window, cx, |session, _, _| session.copy_selected());
            }))
            .on_action(cx.listener(|editor, _: &CutItems, window, cx| {
                editor.edit(window, cx, Session::cut_selected);
            }))
            .on_action(cx.listener(|editor, _: &PasteItems, window, cx| {
                editor.edit(window, cx, Session::paste);
            }))
            .on_action(cx.listener(|editor, _: &DuplicateItems, window, cx| {
                editor.edit(window, cx, Session::duplicate_selected);
            }))
            .on_action(cx.listener(|editor, _: &MuteItems, window, cx| {
                editor.edit(window, cx, Session::mute_selected);
            }))
            .on_action(cx.listener(|editor, _: &PlayBack, window, cx| editor.play_back(window, cx)))
            .on_action(cx.listener(|editor, _: &Pause, window, cx| editor.play(false, window, cx)))
            .on_action(cx.listener(|editor, _: &Play, window, cx| editor.play(true, window, cx)))
            .on_action(cx.listener(|editor, _: &LeapBack, window, cx| {
                editor.step(-LEAP_FRAMES, window, cx);
            }))
            .on_action(cx.listener(|editor, _: &LeapForward, window, cx| {
                editor.step(LEAP_FRAMES, window, cx);
            }))
            .on_action(cx.listener(|editor, _: &PreviousCut, window, cx| {
                editor.go_to_cut(false, window, cx);
            }))
            .on_action(
                cx.listener(|editor, _: &NextCut, window, cx| editor.go_to_cut(true, window, cx)),
            )
            .on_action(cx.listener(|editor, _: &SelectPrevious, window, cx| {
                // A block that was clicked keeps its focus ring otherwise.
                window.focus(&editor.focus, cx);
                editor.timeline.update(cx, |timeline, cx| {
                    timeline.move_selection(Toward::Previous, cx)
                });
            }))
            .on_action(cx.listener(|editor, _: &SelectNext, window, cx| {
                // A block that was clicked keeps its focus ring otherwise.
                window.focus(&editor.focus, cx);
                editor
                    .timeline
                    .update(cx, |timeline, cx| timeline.move_selection(Toward::Next, cx));
            }))
            .on_action(cx.listener(|editor, _: &SelectAbove, window, cx| {
                // A block that was clicked keeps its focus ring otherwise.
                window.focus(&editor.focus, cx);
                editor.timeline.update(cx, |timeline, cx| {
                    timeline.move_selection(Toward::Above, cx)
                });
            }))
            .on_action(cx.listener(|editor, _: &SelectBelow, window, cx| {
                // A block that was clicked keeps its focus ring otherwise.
                window.focus(&editor.focus, cx);
                editor.timeline.update(cx, |timeline, cx| {
                    timeline.move_selection(Toward::Below, cx)
                });
            }))
            .on_action(cx.listener(|editor, _: &ToggleSnapping, _, cx| {
                editor
                    .timeline
                    .update(cx, |timeline, cx| timeline.toggle_snapping(cx));
            }))
            .on_action(cx.listener(|editor, _: &FitTimeline, _, cx| {
                editor.timeline.update(cx, |timeline, cx| timeline.fit(cx));
            }))
            .on_action(cx.listener(|editor, _: &ToggleFullScreen, window, cx| {
                editor.toggle_full_screen(window, cx);
            }))
            .on_action(cx.listener(|editor, _: &ShowShortcuts, window, cx| {
                editor.show_shortcuts(window, cx);
            }))
            .on_drag_move(cx.listener(
                |editor, event: &DragMoveEvent<ResizeTimeline>, window, cx| {
                    let height = window_room(window).height + window_paddings(window).top
                        - event.event.position.y;
                    editor.resize_timeline(Some(f32::from(height)), cx);
                },
            ))
            .on_action(cx.listener(Self::close_top))
            .on_action(cx.listener(|editor, _: &EditTextByEnter, window, cx| {
                // Enter on a focused button or panel is theirs.
                if !editor.focus.is_focused(window) {
                    cx.propagate();
                    return;
                }
                editor
                    .preview
                    .update(cx, |preview, cx| preview.edit_selected(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &EditText, window, cx| {
                editor
                    .preview
                    .update(cx, |preview, cx| preview.edit_selected(window, cx));
            }))
            .on_action(cx.listener(Self::log_frame_times))
            .on_drop(cx.listener(|editor, paths: &ExternalPaths, window, cx| {
                let paths = paths.paths().to_vec();
                editor
                    .session
                    .update(cx, |session, cx| session.import(paths, window, cx));
            }))
            .map(|root| {
                if self.full_screen.is_some() {
                    return root
                        .bg(theme::background())
                        .child(self.preview.clone().cached(fill.clone()));
                }

                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(TITLE_HEIGHT)
                        .child(self.title_bar.clone().cached(fill.clone())),
                )
                .child(
                    div()
                        .absolute()
                        .top(TITLE_HEIGHT)
                        .bottom(timeline_height)
                        .left_0()
                        .w(RAIL_WIDTH)
                        .child(self.rail.clone().cached(fill.clone())),
                )
                .children(panel.map(|panel| {
                    div()
                        .absolute()
                        .top(TITLE_HEIGHT)
                        .bottom(timeline_height)
                        .left(RAIL_WIDTH)
                        .w(PANEL_RIGHT - RAIL_WIDTH + px(1.0))
                        .border_r_1()
                        .border_color(theme::line())
                        .child(panel)
                }))
                .child(
                    div()
                        .absolute()
                        .top(TITLE_HEIGHT)
                        .bottom(timeline_height)
                        .left(panel_right)
                        .right(CHAT_WIDTH)
                        .child(self.preview.clone().cached(fill.clone())),
                )
                .child(
                    div()
                        .absolute()
                        .top(TITLE_HEIGHT)
                        .bottom(timeline_height)
                        .right_0()
                        .w(CHAT_WIDTH)
                        .border_l_1()
                        .border_color(theme::line())
                        .child(self.right_panel.clone().cached(fill.clone())),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w_full()
                        .h(timeline_height)
                        .border_t_1()
                        .border_color(theme::line())
                        .child(self.timeline.clone().cached(fill))
                        .child(moving_parts),
                )
                .child(
                    div()
                        .id("resize-timeline")
                        .absolute()
                        .bottom(timeline_height - RESIZE_REACH / 2.0)
                        .left_0()
                        .w_full()
                        .h(RESIZE_REACH)
                        .flex()
                        .justify_center()
                        .items_center()
                        .cursor(CursorStyle::ResizeUpDown)
                        .child(
                            div()
                                .w(px(40.0))
                                .h(px(4.0))
                                .rounded(px(2.0))
                                .bg(theme::muted().opacity(0.6)),
                        )
                        .on_drag(ResizeTimeline, |_, _, _, cx| cx.new(|_| Empty))
                        .on_click(cx.listener(|editor, event: &ClickEvent, _, cx| {
                            if event.click_count() == 2 {
                                editor.resize_timeline(None, cx);
                            }
                        })),
                )
                // In the empty middle of the title bar, so it never covers the picture.
                .child(
                    div()
                        .absolute()
                        .top((TITLE_HEIGHT - px(32.0)) / 2.0)
                        .left(panel_right)
                        .right(CHAT_WIDTH)
                        .flex()
                        .justify_center()
                        .child(self.format_bar.clone()),
                )
            })
            .children(message)
            .children(overlay)
            .into_any_element()
    }
}
