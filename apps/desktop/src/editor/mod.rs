mod brief_fields;
mod captions_panel;
pub(crate) mod chat;
mod clip_properties;
mod color_panel;
mod commands;
mod compare;
mod created;
mod crop;
mod dragged;
mod effects_panel;
mod export_choice;
mod export_dialog;
mod export_fields;
mod export_result;
mod font_items;
mod history_tab;
pub mod history_text;
mod look_edits;
mod media_match;
mod media_panel;
mod menus;
mod palette;
mod panel;
mod platform_view;
mod preview;
mod project_files;
mod properties_panel;
mod property_parts;
mod rail;
mod scene_dialog;
mod shortcuts;
mod sound_panel;
pub mod speech_job;
mod speech_tab;
mod status_bar;
mod style_sample;
mod text_panel;
mod text_properties;
mod timeline;
mod title_bar;
mod track_heads;
mod voice_tab;
pub(crate) use track_heads::track_name;
mod transition_properties;
mod transitions_panel;
mod video_list;

use std::time::{Duration, Instant};

use editor_core::{Edge, Split, VideoId};

use gpui::profiler::{FrameDurationSnapshot, InputLatencySnapshot};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, Entity, ExternalPaths, FocusHandle,
    Focusable, Global, InteractiveElement, IntoElement, KeyBinding, ParentElement, Pixels, Point,
    Render, SharedString, StyleRefinement, Styled, Subscription, WeakEntity, Window, actions, div,
    prelude::*, px,
};
use gpui::{
    ClickEvent, CursorStyle, DragMoveEvent, Empty, MouseDownEvent, ScrollHandle,
    StatefulInteractiveElement, Task,
};

use crate::app::Workspace;
use crate::language::tr;
use crate::parts::{BUTTON_SIZE, fade_in, icon, icon_button, quiet_button, veil};
use crate::parts::{opener, window_room};
use crate::session::{AddTo, ExportSummary, FileDropped, LeftArea, Panel, Session, VideoSwitched};
use crate::settings::Settings;
use crate::theme;
use gpui_component::window_paddings;

use captions_panel::{CaptionsPanel, import_subtitle_file, subtitle_file};
use chat::{ChatView, Making};
use color_panel::ColorPanel;
use commands::Run;
pub use crop::is_cropping;
pub use dragged::{DragGhost, Dragged, LibraryFile};
use effects_panel::EffectsPanel;
pub use export_choice::ExportChoice;
pub(crate) use export_choice::{YOUTUBE, platform_files};
use export_dialog::{ExportDialog, ExportQueue};
use export_result::ExportResult;
use media_panel::MediaPanel;
use palette::{Chosen, Palette};
use platform_view::FormatBar;
use preview::{AgentOutline, PreviewView};
use project_files::ProjectFiles;
use properties_panel::PropertiesPanel;
use rail::RailView;
use sound_panel::SoundPanel;
use speech_tab::SpeechTab;
use status_bar::StatusBar;
use text_panel::TextPanel;
use timeline::{TimelineView, Toward};
use title_bar::TitleBarView;
pub use transitions_panel::TRANSITIONS;
use transitions_panel::TransitionsPanel;

pub const TITLE_HEIGHT: Pixels = px(40.0);
const STATUS_HEIGHT: Pixels = px(28.0);
pub const TIMELINE_HEIGHT: f32 = 192.0;
/// The tools, the ruler and two rows.
const CLOSE_STAYS: Duration = Duration::from_secs(2);
const LOWEST_TIMELINE: f32 = 168.0;
const PLAY_BUTTON_EDGE: f32 = 32.0;
const PLAYBACK_HEIGHT: f32 = 40.0;
/// The seek line over the playback, there while the timeline is hidden.
const SEEK_HEIGHT: f32 = 22.0;
/// The picture never gets smaller than 200, plus the room around it.
const LOWEST_CENTER: f32 = 254.0 + PLAYBACK_HEIGHT;
const PALETTE_TOP: f32 = 64.0;
const RECENT_COMMANDS: usize = 5;
/// How close to the bottom of the editor something held opens a hidden timeline.
const TIMELINE_OPENS_WITHIN: f32 = 40.0;
const RESIZE_REACH: Pixels = px(6.0);
pub const RAIL_WIDTH: Pixels = px(72.0);
pub const PANEL_RIGHT: Pixels = px(372.0);
pub const CHAT_WIDTH: Pixels = px(372.0);
const COPY_NAME_WIDTH: f32 = 280.0;
/// What Shift with an arrow moves the playhead by.
const LEAP_FRAMES: i64 = 10;

const KEY_CONTEXT: &str = "Editor";
const EDITING_KEYS: &str = "Editor && !Input && !Dialog && !ColorPick";
/// The agent's panel: with the focus there, letters are the start of a message.
const CHAT_CONTEXT: &str = "Chat";
const STEP_KEYS: &str = "Editor && !Input && !Dialog && !Slider && !ColorPick";
const DIALOG_KEY_CONTEXT: &str = "Dialog";

actions!(
    editor,
    [
        TogglePlayback,
        Undo,
        Redo,
        SplitClip,
        JoinPhrases,
        FreezeFrame,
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
        ConfirmDialog,
        NextControl,
        PreviousControl,
        LogFrameTimes,
        TrimStart,
        TrimEnd,
        PlayBack,
        Pause,
        Play,
        ToggleSnapping,
        ToggleMaterials,
        ToggleProperties,
        ToggleTimeline,
        ToggleAgent,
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
        CopySettings,
        ReplaceSource,
        PlaceOverVideo,
        MuteItems,
        SplitStacked,
        SplitSideBySide,
        ToggleFullScreen,
        ShowShortcuts,
        ShowPalette,
        ToggleRange,
        RangeStart,
        RangeEnd,
        ClearRange,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let commands = commands::key_bindings(cx);
    cx.bind_keys(commands);

    // These are not commands: they move inside what is open.
    cx.bind_keys([
        KeyBinding::new("tab", NextControl, Some(DIALOG_KEY_CONTEXT)),
        KeyBinding::new("shift-tab", PreviousControl, Some(DIALOG_KEY_CONTEXT)),
        KeyBinding::new("enter", ConfirmDialog, Some(DIALOG_KEY_CONTEXT)),
        KeyBinding::new("escape", CloseTop, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", EditTextByEnter, Some(EDITING_KEYS)),
        // Deeper than the editor's keys, so these win while the words have the focus.
        KeyBinding::new("right", speech_tab::NextWord, Some(speech_tab::KEY_CONTEXT)),
        KeyBinding::new(
            "left",
            speech_tab::PreviousWord,
            Some(speech_tab::KEY_CONTEXT),
        ),
        KeyBinding::new(
            "shift-right",
            speech_tab::ExtendNext,
            Some(speech_tab::KEY_CONTEXT),
        ),
        KeyBinding::new(
            "shift-left",
            speech_tab::ExtendPrevious,
            Some(speech_tab::KEY_CONTEXT),
        ),
        KeyBinding::new(
            "down",
            speech_tab::NextPhrase,
            Some(speech_tab::KEY_CONTEXT),
        ),
        KeyBinding::new(
            "up",
            speech_tab::PreviousPhrase,
            Some(speech_tab::KEY_CONTEXT),
        ),
        KeyBinding::new(
            "delete",
            speech_tab::CutSpoken,
            Some(speech_tab::KEY_CONTEXT),
        ),
        KeyBinding::new(
            "backspace",
            speech_tab::CutSpoken,
            Some(speech_tab::KEY_CONTEXT),
        ),
        KeyBinding::new(
            "escape",
            speech_tab::ClearSpoken,
            Some(speech_tab::KEY_CONTEXT),
        ),
        // On a row of the video list these win over the keys of the timeline.
        KeyBinding::new("down", video_list::ListedNext, Some(video_list::KEYS)),
        KeyBinding::new("up", video_list::ListedPrevious, Some(video_list::KEYS)),
        KeyBinding::new("f2", video_list::RenameListed, Some(video_list::KEYS)),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-d"
            } else {
                "ctrl-d"
            },
            video_list::DuplicateListed,
            Some(video_list::KEYS),
        ),
        KeyBinding::new("delete", video_list::DeleteListed, Some(video_list::KEYS)),
        KeyBinding::new(
            "backspace",
            video_list::DeleteListed,
            Some(video_list::KEYS),
        ),
        KeyBinding::new("f12", LogFrameTimes, Some(KEY_CONTEXT)),
    ]);
}

pub struct EditorView {
    workspace: WeakEntity<Workspace>,
    session: Entity<Session>,
    focus: FocusHandle,
    /// The agent's panel itself, for a press there that no text field takes.
    chat_focus: FocusHandle,
    /// What the last mouse press left the focus on.
    clicked_focus: Option<FocusHandle>,
    /// What the open overlay came from, and whether a mouse press had put the focus there.
    opener: Option<FocusHandle>,
    files_opener: Option<FocusHandle>,
    title_bar: Entity<TitleBarView>,
    rail: Entity<RailView>,
    preview: Entity<PreviewView>,
    agent_outline: Entity<AgentOutline>,
    format_bar: Entity<FormatBar>,
    timeline: Entity<TimelineView>,
    chat: Entity<ChatView>,
    properties_panel: Entity<PropertiesPanel>,
    status_bar: Entity<StatusBar>,
    media_panel: Entity<MediaPanel>,
    text_panel: Entity<TextPanel>,
    captions_panel: Entity<CaptionsPanel>,
    sound_panel: Entity<SoundPanel>,
    color_panel: Entity<ColorPanel>,
    effects_panel: Entity<EffectsPanel>,
    transitions_panel: Entity<TransitionsPanel>,
    overlay: Option<Overlay>,
    /// The video whose name is being typed in the list.
    renaming_video: Option<video_list::Renaming>,
    /// The row the keys come back to after a rename or a question.
    listed_row: Option<(VideoId, FocusHandle)>,
    videos_scroll: ScrollHandle,
    /// What the rail, the left panel, the agent and the timeline show, and since when.
    areas: Option<[(Option<usize>, Option<Instant>); 4]>,
    /// Run from the palette in this session, the last one first.
    recent_commands: Vec<String>,
    /// Shown instead of the editor, which stays as it was.
    files: Option<Entity<ProjectFiles>>,
    full_screen: Option<FullScreen>,
    measured: Option<(FrameDurationSnapshot, InputLatencySnapshot, usize)>,
    _session_changed: Subscription,
    _video_switched: Subscription,
    _turn_changed: [Subscription; 2],
    _focus_lost: Subscription,
    _focus_moved: Subscription,
    _window_back: Subscription,
}

fn copying_notice(name: SharedString, percent: u64) -> Div {
    crate::parts::popover_surface()
        .px(px(16.0))
        .min_h(px(40.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(tr("Copying", "Копируется"))
        .child(div().max_w(px(COPY_NAME_WIDTH)).truncate().child(name))
        .child(format!("{percent}\u{a0}%"))
}

/// The video alone, over everything else.
struct FullScreen {
    /// Whether the window has to leave full screen again.
    has_taken_the_window: bool,
    /// Runs while the close button is on screen; the mouse starts it again.
    close_shown: Option<Task<()>>,
}

pub fn toggle_playback(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let playback = session.read(cx).playback.clone();
    playback.update(cx, |playback, cx| playback.toggle(window, cx));
}

/// Marks the drag of the timeline's top edge.
struct ResizeTimeline;

/// A hidden timeline that a drag opened. The setting stays as the person left it.
#[derive(Default, Clone, Copy, PartialEq)]
enum OpenedForDrag {
    #[default]
    No,
    Held,
    Kept,
}

impl Global for OpenedForDrag {}

fn opened_for_drag(cx: &App) -> OpenedForDrag {
    cx.try_global().copied().unwrap_or_default()
}

pub fn is_timeline_shown(cx: &App) -> bool {
    !cx.global::<Settings>().is_timeline_hidden || opened_for_drag(cx) != OpenedForDrag::No
}

/// A drop on a timeline that the drag opened leaves it open.
fn keep_opened_timeline(cx: &mut App) {
    if opened_for_drag(cx) == OpenedForDrag::Held {
        cx.set_global(OpenedForDrag::Kept);
    }
}

/// The height of the timeline as the person left it, kept where the window has room for it, and
/// none while it is hidden.
pub fn timeline_height(window: &Window, cx: &App) -> f32 {
    if !is_timeline_shown(cx) {
        return 0.0;
    }
    let settings = cx.global::<Settings>();
    let wanted = settings.timeline_height.unwrap_or(TIMELINE_HEIGHT);
    let room = window_room(window).height - TITLE_HEIGHT - STATUS_HEIGHT;
    let most = f32::from(room) - LOWEST_CENTER;

    wanted.min(most).max(LOWEST_TIMELINE)
}

/// What the agent column takes from the width of the window.
pub fn chat_width(cx: &App) -> Pixels {
    if cx.global::<Settings>().is_agent_hidden {
        px(0.0)
    } else {
        CHAT_WIDTH
    }
}

enum Overlay {
    Export(Entity<ExportDialog>),
    Queue(Entity<ExportQueue>),
    Result(Entity<ExportResult>),
    Videos(FocusHandle),
    Palette(Entity<Palette>),
    Shortcuts(FocusHandle),
}

fn move_dialog_focus(
    focus: &FocusHandle,
    step: fn(&mut Window, &mut App),
    window: &mut Window,
    cx: &mut App,
) {
    step(window, cx);
    while !focus.contains_focused(window, cx) {
        step(window, cx);
    }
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

        let speech_tab = cx.new(|cx| SpeechTab::new(session.clone(), cx));
        let chat = cx.new(|cx| ChatView::new(session.clone(), workspace.clone(), window, cx));
        let status_bar = cx.new(|cx| StatusBar::new(session.clone(), chat.clone(), cx));
        let assistant = chat.read(cx).assistant().clone();
        let preview = cx.new(|cx| PreviewView::new(session.clone(), cx));
        let layer = session.read(cx).agent_layer.clone();

        Self {
            workspace: workspace.clone(),
            focus,
            chat_focus: cx.focus_handle(),
            clicked_focus: None,
            opener: None,
            files_opener: None,
            title_bar: cx.new(|cx| TitleBarView::new(session.clone(), editor.clone(), cx)),
            rail: cx.new(|cx| RailView::new(session.clone(), cx)),
            agent_outline: cx.new(|cx| AgentOutline::new(layer, preview.clone(), cx)),
            preview,
            format_bar: cx.new(|cx| FormatBar::new(session.clone(), window, cx)),
            timeline: cx.new(|cx| TimelineView::new(session.clone(), cx)),
            chat,
            properties_panel: cx.new(|cx| PropertiesPanel::new(session.clone(), window, cx)),
            status_bar,
            media_panel: cx.new(|cx| MediaPanel::new(session.clone(), editor.clone(), window, cx)),
            text_panel: cx.new(|cx| TextPanel::new(session.clone(), window, cx)),
            captions_panel: cx
                .new(|cx| CaptionsPanel::new(session.clone(), speech_tab, window, cx)),
            sound_panel: cx.new(|cx| SoundPanel::new(session.clone(), editor.clone(), cx)),
            color_panel: cx.new(|cx| ColorPanel::new(session.clone(), window, cx)),
            effects_panel: cx.new(|cx| EffectsPanel::new(session.clone(), cx)),
            transitions_panel: cx.new(|cx| TransitionsPanel::new(session.clone(), cx)),
            overlay: None,
            renaming_video: None,
            listed_row: None,
            videos_scroll: ScrollHandle::new(),
            areas: None,
            recent_commands: Vec::new(),
            files: None,
            full_screen: None,
            measured: None,
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            _video_switched: cx.subscribe_in(
                &session,
                window,
                |editor, _, _: &VideoSwitched, window, cx| {
                    if matches!(editor.overlay, Some(Overlay::Export(_))) {
                        editor.dismiss_overlay(window, cx);
                    }
                },
            ),
            _turn_changed: [
                cx.observe(&assistant, |editor, _, cx| editor.tell_turn(cx)),
                cx.observe(&crate::creation::jobs(cx), |editor, _, cx| {
                    editor.tell_turn(cx)
                }),
            ],
            // The person may have put a missing file back while the window was away.
            _window_back: cx.observe_window_activation(window, |editor, window, cx| {
                if window.is_window_active() {
                    editor
                        .session
                        .update(cx, |session, cx| session.read_lost_again(cx));
                }
            }),
            // A deleted thing takes the focus with it, and the shortcuts would stop.
            _focus_lost: cx.on_focus_lost(window, |editor, window, cx| {
                if editor.files.is_none() {
                    let in_chat = window
                        .focus_lost_restore_target(cx)
                        .filter(|target| *target == editor.chat_focus);
                    window.focus(in_chat.as_ref().unwrap_or(&editor.focus), cx);
                }
            }),
            _focus_moved: cx.observe_keystrokes(|editor, event, _, _| {
                if event.keystroke.key == "tab" {
                    editor.clicked_focus = None;
                }
            }),
            session,
        }
    }

    pub fn session(&self) -> &Entity<Session> {
        &self.session
    }

    pub fn take_first_request(&self, cx: &mut App) -> Option<String> {
        self.chat.update(cx, |chat, _| chat.take_first())
    }

    pub fn show_projects(&self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| workspace.show_projects(window, cx));
        });
    }

    pub fn came_back_from_settings(&self, cx: &mut App) {
        self.chat.update(cx, |chat, cx| chat.read_catalog(cx));
    }

    pub fn cancel_trim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.timeline
            .update(cx, |timeline, cx| timeline.cancel_trim(window, cx));
    }

    /// The microphone must not stay on while its button is out of sight.
    pub fn drop_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.update(cx, |chat, cx| {
            chat.drop_dictation(window, cx);
        });
    }

    pub fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Result(_))) {
            self.close_overlay(window, cx);
        }
        if self.session.read(cx).video().clips.is_empty() {
            return;
        }

        self.remember_opener(window, cx);
        let session = self.session.clone();
        let editor = cx.weak_entity();
        self.overlay = Some(Overlay::Export(
            cx.new(|cx| ExportDialog::new(session, editor, window, cx)),
        ));
        cx.notify();
    }

    pub fn toggle_export_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Queue(_) | Overlay::Result(_))) {
            self.close_overlay(window, cx);
            return;
        }
        let session = self.session.read(cx);
        let ready =
            if !session.is_exporting() && session.export_summary() == Some(ExportSummary::Done) {
                let mut finished = session.exports.iter().rev().filter_map(|export| {
                    export
                        .rendered_project()
                        .map(|project| (export.video_id, project, export.edit().clone()))
                });
                finished
                    .clone()
                    .find(|(video_id, _, _)| *video_id == session.video_id())
                    .or_else(|| finished.next())
            } else {
                None
            };
        self.remember_opener(window, cx);
        let session = self.session.clone();
        self.overlay = if let Some((video_id, project, edit)) = ready {
            let editor = cx.weak_entity();
            Some(Overlay::Result(cx.new(|cx| {
                ExportResult::new(session, editor, video_id, project, edit, window, cx)
            })))
        } else {
            let editor = cx.weak_entity();
            Some(Overlay::Queue(
                cx.new(|cx| ExportQueue::new(session, editor, cx)),
            ))
        };
        cx.notify();
    }

    /// Saves what the person typed and has not left yet. False when the export post is refused.
    pub fn save_typed(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.properties_panel
            .update(cx, |panel, cx| panel.save_brief(window, cx));
        match &self.overlay {
            Some(Overlay::Result(dialog)) => {
                dialog.update(cx, |dialog, cx| dialog.save(false, window, cx))
            }
            _ => true,
        }
    }

    pub fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_video_rename(window, cx);
        // A refused post must not hold the dialog open.
        self.save_typed(window, cx);
        self.dismiss_overlay(window, cx);
    }

    fn owns_keys(&self, focused: &FocusHandle, window: &Window) -> bool {
        self.clicked_focus.as_ref() != Some(focused)
            || window
                .context_stack()
                .iter()
                .any(|context| context.contains("Input"))
    }

    /// Call before an overlay takes the focus. One that replaces another keeps the first opener,
    /// but the queue takes no focus and so has none.
    fn remember_opener(&mut self, window: &Window, cx: &App) {
        if matches!(self.overlay, None | Some(Overlay::Queue(_))) {
            // A button the mouse has pressed keeps the focus, but the keys are not its own.
            self.opener = opener(window, cx).filter(|focused| self.owns_keys(focused, window));
        }
    }

    fn dismiss_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opener = self.opener.take();
        // Under the queue the keyboard moves on, and stays where it got to.
        let has_own_keys = matches!(self.overlay.take(), Some(Overlay::Queue(_)))
            && window
                .focused(cx)
                .is_some_and(|focused| self.owns_keys(&focused, window));
        if !has_own_keys {
            window.focus(opener.as_ref().unwrap_or(&self.focus), cx);
        }
        cx.notify();
    }

    pub fn show_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_opener(window, cx);
        self.files_opener = self.opener.take();
        self.cancel_trim(window, cx);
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
        let opener = self.files_opener.take();
        window.focus(opener.as_ref().unwrap_or(&self.focus), cx);
        cx.notify();
    }

    /// Shows the agent and turns its input into the form.
    fn create(&mut self, making: Making, window: &mut Window, cx: &mut Context<Self>) {
        self.change_areas(|settings| settings.is_agent_hidden = false, cx);
        self.chat
            .update(cx, |chat, cx| chat.open_form(making, window, cx));
    }

    pub fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.choose_files(AddTo::Media, window, cx)
        });
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.full_screen.take() {
            Some(full_screen) => {
                if full_screen.has_taken_the_window && window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
            }
            None => {
                self.cancel_trim(window, cx);
                let has_taken_the_window = !window.is_fullscreen();
                if has_taken_the_window {
                    window.toggle_fullscreen();
                }
                self.overlay = None;
                self.drop_dictation(window, cx);
                self.full_screen = Some(FullScreen {
                    has_taken_the_window,
                    close_shown: None,
                });
            }
        }
        let is_full_screen = self.full_screen.is_some();
        self.preview.update(cx, |preview, cx| {
            preview.is_full_screen = is_full_screen;
            cx.notify();
        });
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn show_full_screen_close(&mut self, cx: &mut Context<Self>) {
        let Some(full_screen) = &mut self.full_screen else {
            return;
        };
        let was_hidden = full_screen.close_shown.is_none();
        full_screen.close_shown = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor().timer(CLOSE_STAYS).await;
            let _ = editor.update(cx, |editor, cx| {
                if let Some(full_screen) = &mut editor.full_screen {
                    full_screen.close_shown = None;
                    cx.notify();
                }
            });
        }));
        if was_hidden {
            cx.notify();
        }
    }

    pub fn show_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_opener(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.overlay = Some(Overlay::Shortcuts(focus));
        cx.notify();
    }

    fn show_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A dialog with work in it is not replaced.
        let is_busy = matches!(
            self.overlay,
            Some(Overlay::Export(_) | Overlay::Result(_) | Overlay::Palette(_))
        );
        if is_busy || self.full_screen.is_some() || self.files.is_some() {
            return;
        }

        let session = self.session.read(cx);
        let mut commands: Vec<_> = commands::table()
            .into_iter()
            .chain(commands::of_tracks(session))
            // It is already open.
            .filter(|command| {
                !matches!(&command.run, Run::Action(action) if action.partial_eq(&ShowPalette))
            })
            .map(|command| {
                let blocked = command.blocked(session, window, cx);
                (command, blocked)
            })
            .collect();
        commands.sort_by_key(|(command, _)| command.rank(&self.recent_commands));
        // An open list is drawn over the palette.
        self.format_bar.update(cx, |bar, cx| bar.close(window, cx));
        self.remember_opener(window, cx);
        let palette = cx.new(|cx| Palette::new(commands, window, cx));
        cx.subscribe_in(
            &palette,
            window,
            |editor, palette, chosen: &Chosen, window, cx| {
                let command = palette.update(cx, |palette, _| palette.take(chosen.0));
                editor.dismiss_overlay(window, cx);
                let used = command.id();
                editor.recent_commands.retain(|id| *id != used);
                editor.recent_commands.insert(0, used);
                editor.recent_commands.truncate(RECENT_COMMANDS);
                editor.run_command(command.run, window, cx);
            },
        )
        .detach();
        window.focus(&palette.focus_handle(cx), cx);
        self.overlay = Some(Overlay::Palette(palette));
        cx.notify();
    }

    fn close_top(&mut self, _: &CloseTop, window: &mut Window, cx: &mut Context<Self>) {
        // Something held is let go first, and what is open stays.
        if cx.stop_active_drag(window) {
            return;
        }
        if self.full_screen.is_some() {
            self.toggle_full_screen(window, cx);
            return;
        }
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
            return;
        }
        if self
            .chat
            .update(cx, |chat, cx| chat.take_back_first(window, cx))
        {
            return;
        }
        if self.session.read(cx).screen_pick.is_some() {
            self.session
                .update(cx, |session, cx| session.close_source_preview(cx));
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

        if self
            .timeline
            .update(cx, |timeline, cx| timeline.drop_range(cx))
        {
            window.focus(&self.focus, cx);
            return;
        }

        self.session.update(cx, |session, cx| {
            let left = session.left();
            if left.panel().is_some() || (left.has_properties() && !session.has_selection()) {
                session.show_panel(None, cx);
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
                    "export-in",
                    cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
                    dialog.clone().into_any_element(),
                )
                .into_any_element(),
            ),
            Overlay::Result(dialog) => Some(
                crate::parts::dialog_shade(
                    "result-in",
                    cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
                    dialog.clone().into_any_element(),
                )
                .into_any_element(),
            ),
            Overlay::Videos(focus) => Some(self.video_list(focus, cx)),
            Overlay::Palette(palette) => Some(
                crate::parts::dialog_shade(
                    "palette-in",
                    cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
                    palette.clone().into_any_element(),
                )
                // The title bar is behind the palette too.
                .top_0()
                .items_start()
                .pt(TITLE_HEIGHT + px(PALETTE_TOP))
                .into_any_element(),
            ),
            Overlay::Shortcuts(focus) => Some(
                crate::parts::dialog_shade(
                    "shortcuts-in",
                    cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
                    shortcuts::list(focus, cx),
                )
                .into_any_element(),
            ),
            Overlay::Queue(queue) => Some(
                crate::parts::drop_in(
                    "queue-in",
                    TITLE_HEIGHT,
                    div()
                        .absolute()
                        .right(px(24.0))
                        // The pressed thing decides where the focus goes.
                        .on_mouse_down_out(cx.listener(|editor, event: &MouseDownEvent, _, cx| {
                            // Closed here, the queue would open again from the click.
                            let button = &editor.title_bar.read(cx).export_status_place;
                            if button.get().contains(&event.position) {
                                return;
                            }
                            editor.overlay = None;
                            cx.notify();
                        }))
                        .child(queue.clone()),
                )
                .into_any_element(),
            ),
        }
    }

    /// The marks of the agent over the editor follow its turn.
    fn tell_turn(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let assistant = self.chat.read(cx).assistant().read(cx);
        let turn = status_bar::turn(assistant, session.folder(), cx);
        let (project, video_id) = (session.project().clone(), session.video_id());
        session
            .agent_layer
            .clone()
            .update(cx, |layer, cx| layer.set_turn(turn, &project, video_id, cx));
    }

    fn toggle_left(&mut self, toggle: fn(LeftArea) -> LeftArea, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.arrange_left(toggle(session.left()), cx);
        });
    }

    fn change_areas(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        Settings::change(change, cx);
        self.redraw_areas(cx);
    }

    fn redraw_areas(&mut self, cx: &mut Context<Self>) {
        // Drawn from their caches, and their room depends on the timeline.
        self.rail.update(cx, |_, cx| cx.notify());
        self.status_bar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn set_opened_for_drag(&mut self, opened: OpenedForDrag, cx: &mut Context<Self>) {
        if opened_for_drag(cx) != opened {
            cx.set_global(opened);
            self.redraw_areas(cx);
        }
    }

    fn open_timeline_for_drag(
        &mut self,
        is_at_once: bool,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        // No timeline is drawn in full screen.
        if self.full_screen.is_some() || is_timeline_shown(cx) {
            return;
        }
        let is_at_bottom =
            bounds.contains(&position) && bounds.bottom() - position.y <= px(TIMELINE_OPENS_WITHIN);
        if is_at_once || is_at_bottom {
            self.set_opened_for_drag(OpenedForDrag::Held, cx);
        }
    }

    fn show_timeline(&mut self, cx: &mut Context<Self>) {
        self.set_opened_for_drag(OpenedForDrag::No, cx);
        self.change_areas(|settings| settings.is_timeline_hidden = false, cx);
    }

    fn resize_timeline(&mut self, height: Option<f32>, cx: &mut Context<Self>) {
        Settings::change(|settings| settings.timeline_height = height, cx);
        // Both are drawn from their caches and depend on the height.
        self.rail.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// The news above the playback: how far a copy is, and under it a message.
    fn message(&self, bottom: Pixels, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.session.read(cx);
        // An empty video says it in the middle of the preview.
        let copying = session
            .importing()
            .filter(|_| !session.video().clips.is_empty())
            .map(|(name, percent)| fade_in("copying-in", copying_notice(name.clone(), *percent)));
        // A change that is not on the disk matters more than any other news, and stays until it is.
        let is_unsaved = session.is_unsaved();
        let message = if is_unsaved {
            Some(
                tr(
                    "Not saved. Check disk space and folder access",
                    "Не сохранено. Проверьте место на диске и доступ к папке",
                )
                .to_owned(),
            )
        } else {
            session
                .message
                .clone()
                .or_else(|| session.done_message.clone())
        };
        let mark = if is_unsaved || session.message.is_some() {
            "warning"
        } else {
            "check"
        };
        let message = message.map(|message| {
            let button = if is_unsaved {
                quiet_button("save-again", tr("Retry", "Повторить")).on_click(
                    cx.listener(|editor, _, _, cx| editor.session.update(cx, Session::save_again)),
                )
            } else {
                quiet_button("close-message", tr("Got it", "Понятно")).on_click(cx.listener(
                    |editor, _, _, cx| {
                        editor.session.update(cx, |session, cx| {
                            session.message = None;
                            session.done_message = None;
                            cx.notify();
                        });
                    },
                ))
            };

            let notice = crate::parts::popover_surface()
                .pl(px(16.0))
                .pr(px(8.0))
                .min_h(px(48.0))
                .py(px(8.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(icon(mark, px(20.0), theme::text()))
                // Not the whole notice: under a new id the button would lose the focus.
                .child(fade_in(
                    message.clone(),
                    div().w(px(360.0)).whitespace_normal().child(message),
                ))
                .child(button.mx_0().px(px(8.0)));

            fade_in("message-in", notice)
        });

        (copying.is_some() || message.is_some()).then(|| {
            div()
                .absolute()
                .bottom(bottom + px(16.0))
                .left(px(96.0))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(8.0))
                .children(copying)
                .children(message)
                .into_any_element()
        })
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
        // A timeline that is not drawn never hears the button come up.
        if self.files.is_some() || self.full_screen.is_some() || !is_timeline_shown(cx) {
            self.cancel_trim(window, cx);
        }

        if let Some(files) = &self.files {
            return files.clone().into_any_element();
        }

        let session = self.session.read(cx);
        let left = session.left();
        let panel_right = if !left.is_shown() {
            px(0.0)
        } else if left.has_properties() || left.panel().is_some() {
            PANEL_RIGHT
        } else {
            RAIL_WIDTH
        };

        let fill = StyleRefinement::default().size_full();
        let properties = left.has_properties().then(|| {
            let properties = self.properties_panel.clone();
            properties.cached(fill.clone()).into_any_element()
        });
        let panel = left.panel().map(|panel| match panel {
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
        let panel = properties.or(panel);
        // Here, because a hidden view does not render and the root does.
        if !cx.has_active_drag() {
            self.timeline
                .update(cx, |timeline, cx| timeline.let_go(window, cx));
            self.preview
                .update(cx, |preview, cx| preview.let_go(window, cx));
            // No drop on it took what opened it.
            if opened_for_drag(cx) == OpenedForDrag::Held {
                cx.set_global(OpenedForDrag::No);
                cx.defer_in(window, |editor, _, cx| editor.redraw_areas(cx));
            }
        }
        let has_timeline = is_timeline_shown(cx);
        let has_agent = !cx.global::<Settings>().is_agent_hidden;
        let chat_width = chat_width(cx);
        let playback_height = if has_timeline {
            px(PLAYBACK_HEIGHT)
        } else {
            px(PLAYBACK_HEIGHT + SEEK_HEIGHT)
        };
        let timeline_height = px(timeline_height(window, cx));
        // Where the areas over the status bar end.
        let areas_bottom = STATUS_HEIGHT + timeline_height;
        // What the selected item is may change under the properties without a new veil.
        let left_content = if left.has_properties() {
            Some(0)
        } else {
            left.panel().map(|panel| panel as usize + 1)
        };
        let shown = [
            left.is_shown().then_some(0),
            left_content,
            has_agent.then_some(0),
            has_timeline.then_some(0),
        ];
        let areas = self
            .areas
            .get_or_insert_with(|| shown.map(|content| (content, None)));
        for (area, content) in areas.iter_mut().zip(shown) {
            if area.0 != content {
                *area = (content, Some(Instant::now()));
            }
        }
        let [rail_veil, left_veil, agent_veil, timeline_veil] = [
            ("rail-veil", 0),
            ("left-veil", 1),
            ("agent-veil", 2),
            ("timeline-veil", 3),
        ]
        .map(|(name, index)| {
            let (content, since) = areas[index];
            veil((name, content.unwrap_or_default()), since?)
        });
        let overlay = self.overlay(cx);
        let message = self.message(areas_bottom + playback_height, cx);
        let moving_parts = self.timeline.read(cx).moving_parts();
        let agent_parts = self.timeline.read(cx).agent_parts();

        div()
            .id("editor")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .capture_any_mouse_down(cx.listener(|_, _, window, cx| {
                cx.defer_in(window, |editor, window, cx| {
                    editor.clicked_focus = window.focused(cx);
                });
            }))
            // The timeline's items and the video play before this is reached. Any other control the
            // keyboard is on takes Space itself; a mouse press alone does not give it the key.
            .on_action(cx.listener(|editor, _: &TogglePlayback, window, cx| {
                let is_on_a_control = window.focused(cx).is_some_and(|focused| {
                    focused != editor.focus
                        && focused != editor.chat_focus
                        && editor.owns_keys(&focused, window)
                });
                if is_on_a_control {
                    cx.propagate();
                } else {
                    toggle_playback(&editor.session, window, cx);
                }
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
            .on_action(cx.listener(|editor, _: &FreezeFrame, window, cx| {
                editor
                    .session
                    .update(cx, |session, cx| session.freeze_at_playhead(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &SplitClip, window, cx| {
                editor
                    .session
                    .update(cx, |session, cx| session.split_at_playhead(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &JoinPhrases, window, cx| {
                editor
                    .session
                    .update(cx, |session, cx| session.join_phrases(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &DeleteClip, window, cx| {
                if editor
                    .timeline
                    .update(cx, |timeline, cx| timeline.delete_keyframe(window, cx))
                {
                    return;
                }
                editor.session.update(cx, |session, cx| {
                    if session.range().is_some() {
                        session.delete_range(window, cx);
                    } else {
                        session.delete_selected(window, cx);
                    }
                });
            }))
            .on_action(cx.listener(|editor, _: &ToggleMaterials, _, cx| {
                editor.toggle_left(LeftArea::toggled_materials, cx);
            }))
            .on_action(cx.listener(|editor, _: &ToggleProperties, _, cx| {
                editor.toggle_left(LeftArea::toggled_properties, cx);
            }))
            .on_action(cx.listener(|editor, _: &ToggleTimeline, window, cx| {
                // It is not drawn while hidden, so a held target would wait in it.
                editor
                    .timeline
                    .update(cx, |timeline, cx| timeline.forget_drop(window, cx));
                let was_shown = is_timeline_shown(cx);
                // What opened it would open it again.
                if was_shown {
                    editor.cancel_trim(window, cx);
                    cx.stop_active_drag(window);
                }
                editor.set_opened_for_drag(OpenedForDrag::No, cx);
                editor.change_areas(|settings| settings.is_timeline_hidden = was_shown, cx);
            }))
            .on_action(cx.listener(|editor, _: &ToggleAgent, _, cx| {
                editor.change_areas(|settings| settings.is_agent_hidden ^= true, cx);
            }))
            .on_action(cx.listener(|editor, _: &ToggleRange, _, cx| {
                editor.show_timeline(cx);
                editor
                    .timeline
                    .update(cx, |timeline, cx| timeline.toggle_range_tool(cx));
            }))
            .on_action(cx.listener(|editor, _: &RangeStart, window, cx| {
                editor.edit(window, cx, |session, _, cx| {
                    session.start_range_at_playhead(cx);
                });
            }))
            .on_action(cx.listener(|editor, _: &RangeEnd, window, cx| {
                editor.edit(window, cx, |session, _, cx| {
                    session.end_range_at_playhead(cx);
                });
            }))
            .on_action(cx.listener(|editor, _: &ClearRange, window, cx| {
                editor.edit(window, cx, |session, _, cx| {
                    session.clear_range(cx);
                });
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
            .on_action(cx.listener(|editor, _: &CopySettings, window, cx| {
                editor
                    .session
                    .update(cx, |session, cx| session.copy_settings(window, cx));
            }))
            .on_action(cx.listener(|editor, _: &DuplicateItems, window, cx| {
                editor.edit(window, cx, Session::duplicate_selected);
            }))
            .on_action(cx.listener(|editor, _: &MuteItems, window, cx| {
                editor.edit(window, cx, Session::mute_selected);
            }))
            .on_action(cx.listener(|editor, _: &SplitStacked, window, cx| {
                editor.edit(window, cx, |session, window, cx| {
                    session.split_screen(Split::Stacked, window, cx);
                });
            }))
            .on_action(cx.listener(|editor, _: &SplitSideBySide, window, cx| {
                editor.edit(window, cx, |session, window, cx| {
                    session.split_screen(Split::SideBySide, window, cx);
                });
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
            .on_action(cx.listener(|editor, _: &ShowPalette, window, cx| {
                editor.show_palette(window, cx);
            }))
            .on_action(cx.listener(|editor, _: &ShowShortcuts, window, cx| {
                editor.show_shortcuts(window, cx);
            }))
            .on_drag_move(
                cx.listener(|editor, event: &DragMoveEvent<Dragged>, _, cx| {
                    let is_at_once = event.drag(cx).is_timeline_only();
                    let position = event.event.position;
                    editor.open_timeline_for_drag(is_at_once, position, event.bounds, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|editor, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let position = event.event.position;
                    editor.open_timeline_for_drag(false, position, event.bounds, cx);
                }),
            )
            .on_drag_move(cx.listener(
                |editor, event: &DragMoveEvent<ResizeTimeline>, window, cx| {
                    let bottom = window_room(window).height + window_paddings(window).top;
                    let height = bottom - STATUS_HEIGHT - event.event.position.y;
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
                let position = window.mouse_position();
                let preview = editor.preview.read(cx);
                let pointed = preview.pointed_at(position, cx);
                if let Some(path) =
                    subtitle_file(&paths).filter(|_| preview.is_over_picture(position))
                {
                    if pointed.is_some() {
                        let session = editor.session.clone();
                        import_subtitle_file(session, path.clone(), window, cx);
                    }
                    return;
                }
                editor.session.update(cx, |session, cx| match pointed {
                    Some(place) => {
                        let files = paths.into_iter().map(FileDropped::outside).collect();
                        session.drop_files(files, place, window, cx);
                    }
                    None => session.import(paths, AddTo::Media, window, cx),
                });
            }))
            .map(|root| {
                if let Some(full_screen) = &self.full_screen {
                    let close = full_screen.close_shown.is_some().then(|| {
                        let label = tr("Close full screen", "Закрыть полный экран");
                        icon_button("close-full-screen", "close", label, theme::text())
                            .absolute()
                            .top(px(12.0))
                            .right(px(12.0))
                            .bg(theme::raised())
                            .on_click(cx.listener(|editor, _, window, cx| {
                                editor.toggle_full_screen(window, cx);
                            }))
                    });
                    return root
                        .bg(theme::background())
                        .on_mouse_move(cx.listener(|editor, _, _, cx| {
                            editor.show_full_screen_close(cx);
                        }))
                        .child(self.preview.clone().cached(fill.clone()))
                        .children(close);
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
                .children(left.is_shown().then(|| {
                    div()
                        .absolute()
                        .top(TITLE_HEIGHT)
                        .bottom(areas_bottom)
                        .left_0()
                        .w(RAIL_WIDTH)
                        .child(self.rail.clone().cached(fill.clone()))
                        .children(rail_veil)
                }))
                .children(panel.map(|panel| {
                    div()
                        .absolute()
                        .top(TITLE_HEIGHT)
                        .bottom(areas_bottom)
                        .left(RAIL_WIDTH)
                        .w(PANEL_RIGHT - RAIL_WIDTH + px(1.0))
                        .border_r_1()
                        .border_color(theme::line())
                        .child(panel)
                        .children(left_veil)
                }))
                .child(
                    div()
                        .absolute()
                        .top(TITLE_HEIGHT)
                        .bottom(areas_bottom)
                        .left(panel_right)
                        .right(chat_width)
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .bottom(playback_height)
                                .child(self.preview.clone().cached(fill.clone()))
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .size_full()
                                        .child(self.agent_outline.clone().cached(fill.clone())),
                                ),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(playback_height)
                                .child(self.timeline.read(cx).play_controls()),
                        ),
                )
                .children(has_agent.then(|| {
                    let chat = self.chat.clone();
                    let label = tr("Close the panel", "Закрыть панель");
                    let close = icon_button("close-agent", "close", label, theme::muted())
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleAgent), cx);
                        });

                    div()
                        .key_context(CHAT_CONTEXT)
                        .track_focus(&self.chat_focus)
                        // A pressed button takes no focus, and a menu gives it back where it was.
                        .capture_any_mouse_down(cx.listener(|editor, _, window, cx| {
                            if !editor.chat_focus.contains_focused(window, cx) {
                                window.focus(&editor.chat_focus, cx);
                            }
                        }))
                        .on_action(move |_: &CloseTop, window, cx| {
                            chat.update(cx, |chat, cx| chat.escape(window, cx));
                        })
                        .absolute()
                        .top(TITLE_HEIGHT)
                        .bottom(STATUS_HEIGHT)
                        .right_0()
                        .w(CHAT_WIDTH)
                        .flex()
                        .flex_col()
                        .border_l_1()
                        .border_color(theme::line())
                        .child(panel::titled(tr("Agent", "Агент"), close))
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .child(self.chat.clone().cached(fill.clone())),
                        )
                        .children(agent_veil)
                }))
                .children(has_timeline.then(|| {
                    div()
                        .absolute()
                        .bottom(STATUS_HEIGHT)
                        .left_0()
                        .right(chat_width)
                        .h(timeline_height)
                        .border_t_1()
                        .border_color(theme::line())
                        .child(self.timeline.clone().cached(fill.clone()))
                        // Under the playhead, which stays readable over a change.
                        .child(agent_parts)
                        .child(moving_parts)
                        .children(timeline_veil)
                }))
                .children(has_timeline.then(|| {
                    div()
                        .id("resize-timeline")
                        .absolute()
                        .bottom(areas_bottom - RESIZE_REACH / 2.0)
                        .left_0()
                        .right(chat_width)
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
                        }))
                }))
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w_full()
                        .h(STATUS_HEIGHT)
                        .child(self.status_bar.clone().cached(fill)),
                )
                // In the empty middle of the title bar, so it never covers the picture.
                .child(
                    div()
                        .absolute()
                        .top((TITLE_HEIGHT - BUTTON_SIZE) / 2.0)
                        .left(panel_right)
                        .right(chat_width)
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
