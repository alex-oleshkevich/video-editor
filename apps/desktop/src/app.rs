use std::path::{Path, PathBuf};
use std::sync::Arc;

use editor_core::{MediaKind, OpenedProject, Platform, StorageError, read_chat};
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, Global,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window, div, prelude::*,
    px,
};
use gpui_component::FocusTrapElement;

use crate::editor::EditorView;
use crate::language::tr;
use crate::media_library::MediaLibrary;
use crate::parts::{dialog_shade, popover_surface, primary_button, quiet_button, window_bar};
use crate::playback::Playback;
use crate::projects::{ProjectsView, RequestForm, centered_text, duplication, suggested_format};
use crate::session::{AddTo, Session, StartingRequest, refused_text};
use crate::settings::{Page, Settings, SettingsView};
use crate::{files, session, theme};

const QUESTION_WIDTH: f32 = 420.0;

pub struct Workspace {
    screen: Screen,
    /// A newer open replaces the one that still reads its project.
    opening: Option<Task<()>>,
    closing: Option<Task<()>>,
    close_question: Option<CloseQuestion>,
    /// Kept for the life of the window, so what was typed survives a visit elsewhere.
    request_form: Entity<RequestForm>,
}

/// Open while the person decides whether closing may lose work.
struct CloseQuestion {
    reason: CloseReason,
    /// Of the button that loses nothing, which Enter presses.
    keep: FocusHandle,
    dialog: FocusHandle,
    previous: Option<FocusHandle>,
    _work_end: Vec<Subscription>,
}

#[derive(Clone)]
enum CloseReason {
    /// Work is under way. The flag says whether the person is going back to Projects.
    Busy(Option<Entity<Session>>, bool),
    NotSaved(Option<Entity<Session>>),
}

struct OpenWorkspace(WeakEntity<Workspace>);

/// Whether leaving now would lose work.
fn is_busy(session: Option<&Entity<Session>>, is_returning: bool, cx: &App) -> bool {
    // Going back to projects leaves the duplicate of a project running.
    let is_duplicating = !is_returning && duplication(cx).read(cx).is_running();

    is_duplicating
        || session.is_some_and(|session| {
            let session = session.read(cx);
            session.is_exporting()
                || session.is_importing()
                || session.is_recording()
                || session.pending_trim.is_some()
        })
}

/// The title, the message and the two buttons of the question about work under way.
fn busy_question(
    session: Option<&Session>,
    is_duplicating: bool,
    is_returning: bool,
) -> (&'static str, String, &'static str, &'static str) {
    let is_exporting = session.is_some_and(Session::is_exporting);
    let is_importing = session.is_some_and(Session::is_importing);
    let is_recording = session.is_some_and(Session::is_recording);
    let is_trimming = session.is_some_and(|session| session.pending_trim.is_some());
    let trim_loss = tr(
        "If you leave, the pending trim is discarded",
        "Если выйти, ожидающая подрезка будет отменена",
    );
    if is_trimming && !is_exporting && !is_importing && !is_duplicating && !is_recording {
        return (
            tr("A trim is still being prepared", "Подрезка ещё готовится"),
            trim_loss.to_owned(),
            tr("Leave without the trim", "Выйти без подрезки"),
            tr("Wait for the trim", "Дождаться подрезки"),
        );
    }
    if is_recording && !is_exporting && !is_importing && !is_duplicating {
        let recording_loss = tr(
            "If you leave, the recording is lost",
            "Если выйти, запись не сохранится",
        );
        return (
            tr("A voice is being recorded", "Идёт запись голоса"),
            if is_trimming {
                format!("{recording_loss}. {trim_loss}")
            } else {
                recording_loss.to_owned()
            },
            tr("Leave without it", "Выйти без записи"),
            tr("Keep recording", "Продолжить запись"),
        );
    }

    let (title, message, lose, keep) = match (
        is_exporting,
        is_importing || is_duplicating,
        is_returning,
    ) {
        (true, false, false) => (
            tr("A video is being exported", "Видео ещё экспортируется"),
            tr(
                "Closing the window cancels the export",
                "Если закрыть окно, экспорт отменится",
            ),
            tr("Cancel export and close", "Отменить экспорт и закрыть"),
            tr("Keep exporting", "Продолжить экспорт"),
        ),
        (true, false, true) => (
            tr("A video is being exported", "Видео ещё экспортируется"),
            tr(
                "Going back to projects cancels the export",
                "Если вернуться к проектам, экспорт отменится",
            ),
            tr("Cancel export and go back", "Отменить экспорт и вернуться"),
            tr("Keep exporting", "Продолжить экспорт"),
        ),
        (false, _, false) if !is_importing => (
            tr("A project is still being copied", "Проект ещё копируется"),
            tr(
                "Closing the window stops the copy, and the new project is not made",
                "Если закрыть окно, копирование прервётся, и копия проекта не появится",
            ),
            tr("Stop copying and close", "Прервать и закрыть"),
            tr("Keep copying", "Дождаться копирования"),
        ),
        (false, _, false) => (
            tr("Files are still being copied", "Файлы ещё копируются"),
            tr(
                "Closing the window stops the copy, and what has not arrived is not added",
                "Если закрыть окно, копирование прервётся, и что не успело, не добавится",
            ),
            tr("Stop copying and close", "Прервать и закрыть"),
            tr("Keep copying", "Дождаться копирования"),
        ),
        (false, _, true) => (
            tr("Files are still being copied", "Файлы ещё копируются"),
            tr(
                "Going back to projects stops the copy, and what has not arrived is not added",
                "Если вернуться к проектам, копирование прервётся, и что не успело, не добавится",
            ),
            tr("Stop copying and go back", "Прервать и вернуться"),
            tr("Keep copying", "Дождаться копирования"),
        ),
        (true, true, false) => (
            tr(
                "An export and a copy of files are running",
                "Идут экспорт и копирование файлов",
            ),
            tr(
                "Closing the window cancels the export and stops the copy",
                "Если закрыть окно, экспорт отменится, а копирование прервётся",
            ),
            tr("Stop both and close", "Прервать всё и закрыть"),
            tr("Keep them running", "Дождаться"),
        ),
        (true, true, true) => (
            tr(
                "An export and a copy of files are running",
                "Идут экспорт и копирование файлов",
            ),
            tr(
                "Going back to projects cancels the export and stops the copy",
                "Если вернуться к проектам, экспорт отменится, а копирование прервётся",
            ),
            tr("Stop both and go back", "Прервать всё и вернуться"),
            tr("Keep them running", "Дождаться"),
        ),
    };
    // The recording is named too, whatever else runs.
    let mut message = if is_recording {
        let lost = tr(
            "The voice recording is lost too",
            "Запись голоса тоже не сохранится",
        );
        format!("{message}. {lost}")
    } else {
        message.to_owned()
    };
    if is_trimming {
        message.push_str(". ");
        message.push_str(trim_loss);
    }

    (title, message, lose, keep)
}

impl Global for OpenWorkspace {}

pub fn close_window(window: &mut Window, cx: &mut App) {
    let workspace = cx.global::<OpenWorkspace>().0.clone();
    let _ = workspace.update(cx, |workspace, cx| workspace.close(window, cx));
}

enum Screen {
    /// A project is being read or made.
    Starting,
    Projects(Entity<ProjectsView>),
    Library(Entity<MediaLibrary>),
    Editor(Entity<EditorView>),
    /// The editor that waits behind, with its chat, when the settings were opened from it.
    Settings(Entity<SettingsView>, Option<Entity<EditorView>>),
}

impl Workspace {
    pub fn new(project: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        let request_form = cx.new(|cx| RequestForm::new(weak, window, cx));
        let projects = Self::projects(request_form.clone(), None, window, cx);
        let mut workspace = Self {
            screen: Screen::Projects(projects),
            opening: None,
            closing: None,
            close_question: None,
            request_form,
        };
        let open = OpenWorkspace(cx.weak_entity());
        cx.set_global(open);
        window.on_window_should_close(cx, |window, cx| {
            close_window(window, cx);
            false
        });
        if let Some(folder) = project {
            workspace.open(&folder, window, cx);
        }

        workspace
    }

    fn projects(
        request_form: Entity<RequestForm>,
        message: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ProjectsView> {
        let workspace = cx.weak_entity();
        cx.new(|cx| ProjectsView::new(workspace, request_form, message, window, cx))
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = match &self.screen {
            Screen::Editor(editor) | Screen::Settings(_, Some(editor)) => {
                if !editor.update(cx, |editor, cx| editor.save_typed(window, cx)) {
                    return;
                }
                Some(editor.read(cx).session().clone())
            }
            _ => None,
        };
        if is_busy(session.as_ref(), false, cx) {
            self.ask_before_close(CloseReason::Busy(session, false), window, cx);
        } else {
            self.save_and_close(session, window, cx);
        }
    }

    fn ask_before_close(
        &mut self,
        reason: CloseReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.close_question.is_some() {
            return;
        }
        let keep = cx.focus_handle().tab_stop(true);
        let previous = window.focused(cx);
        window.focus(&keep, cx);
        // Once the work is over there is nothing left to lose, so the question goes away.
        let work_end = match &reason {
            CloseReason::Busy(session, _) => {
                let duplication = duplication(cx);
                let copy_end = cx.observe_in(&duplication, window, |workspace, _, window, cx| {
                    workspace.follow_work(window, cx);
                });
                let session_end = session.as_ref().map(|session| {
                    cx.observe_in(session, window, |workspace, _, window, cx| {
                        workspace.follow_work(window, cx);
                    })
                });
                [Some(copy_end), session_end]
                    .into_iter()
                    .flatten()
                    .collect()
            }
            CloseReason::NotSaved(_) => Vec::new(),
        };
        self.close_question = Some(CloseQuestion {
            _work_end: work_end,
            reason,
            keep,
            dialog: cx.focus_handle(),
            previous,
        });
        cx.notify();
    }

    fn follow_work(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(CloseReason::Busy(session, is_returning)) = self
            .close_question
            .as_ref()
            .map(|question| &question.reason)
        else {
            return;
        };
        if is_busy(session.as_ref(), *is_returning, cx) {
            // One of two works may have ended: the question names what is left.
            cx.notify();
        } else {
            self.stay_open(window, cx);
        }
    }

    fn stay_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(question) = self.close_question.take() {
            if let Some(previous) = question.previous {
                window.focus(&previous, cx);
            }
            cx.notify();
        }
    }

    /// The person's choice to close although something is lost by it.
    fn close_anyway(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reason = self.close_question.take().map(|question| question.reason);
        if matches!(reason, Some(CloseReason::Busy(..)))
            && let Screen::Editor(editor) | Screen::Settings(_, Some(editor)) = &self.screen
        {
            editor.update(cx, |editor, cx| editor.cancel_trim(window, cx));
        }
        match reason {
            Some(CloseReason::Busy(Some(session), true)) => {
                if let Screen::Editor(editor) = &self.screen
                    && let Some(text) =
                        editor.update(cx, |editor, cx| editor.take_first_request(cx))
                {
                    self.request_form
                        .update(cx, |form, cx| form.set_text(text, window, cx));
                }
                self.closing = Some(session.update(cx, |session, cx| session.close(cx)));
                self.open_projects(window, cx);
            }
            Some(CloseReason::Busy(session, _)) => {
                self.save_and_close(session, window, cx);
            }
            Some(CloseReason::NotSaved(_)) => window.remove_window(),
            None => {}
        }
    }

    fn retry_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reason) = self
            .close_question
            .as_ref()
            .map(|question| question.reason.clone())
        else {
            return;
        };
        self.stay_open(window, cx);
        if let CloseReason::NotSaved(session) = reason {
            self.save_and_close(session, window, cx);
        }
    }

    fn close_question(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let question = self.close_question.as_ref()?;
        let is_working = matches!(question.reason, CloseReason::Busy(..));
        let (title, message, lose, keep) = match &question.reason {
            CloseReason::Busy(session, is_returning) => busy_question(
                session.as_ref().map(|session| session.read(cx)),
                !is_returning && duplication(cx).read(cx).is_running(),
                *is_returning,
            ),
            CloseReason::NotSaved(_) => (
                tr("Changes could not be saved", "Не удалось сохранить правки"),
                tr(
                    "Closing now loses unsaved changes. Check the disk before retrying",
                    "Если закрыть окно сейчас, несохранённые правки пропадут. Проверьте диск перед повтором",
                )
                .to_owned(),
                tr("Close without saving", "Закрыть без сохранения"),
                tr("Retry", "Повторить"),
            ),
        };
        let cancel = quiet_button("close-anyway", lose)
            .mx_0()
            .px(px(8.0))
            .on_click(cx.listener(|workspace, _, window, cx| workspace.close_anyway(window, cx)));
        let keep = primary_button("keep-work", keep)
            .track_focus(&question.keep)
            .on_click(cx.listener(move |workspace, _, window, cx| {
                if is_working {
                    workspace.stay_open(window, cx);
                } else {
                    workspace.retry_save(window, cx);
                }
            }));
        let dialog = popover_surface()
            .w(px(QUESTION_WIDTH))
            .p(px(24.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().text_color(theme::muted()).child(message))
            .child(
                div()
                    .mt(px(12.0))
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(cancel)
                    .child(keep),
            )
            .on_key_down(cx.listener(|workspace, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    workspace.stay_open(window, cx);
                }
                // Nothing under the dialog hears a key.
                cx.stop_propagation();
            }))
            .focus_trap("close-question", &question.dialog);
        let workspace = cx.weak_entity();

        Some(dialog_shade(
            "quit-in",
            move |_, window, cx| {
                let _ = workspace.update(cx, |workspace, cx| workspace.stay_open(window, cx));
            },
            dialog.into_any_element(),
        ))
    }

    /// Closes the window once every project is on the disk, or asks.
    fn save_and_close(
        &mut self,
        session: Option<Entity<Session>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Started here: a copy that ends before the task runs must not send the first request.
        let closed = session
            .as_ref()
            .map(|session| session.update(cx, |session, cx| session.close(cx)));
        self.closing = Some(cx.spawn_in(window, async move |workspace, cx| {
            if let Some(closed) = closed {
                closed.await;
            }
            let failed = cx
                .background_spawn(async { session::write_waiting() })
                .await;
            let _ = workspace.update_in(cx, |workspace, window, cx| {
                if failed.is_empty() {
                    window.remove_window();
                } else {
                    workspace.ask_before_close(CloseReason::NotSaved(session), window, cx);
                }
            });
        }));
    }

    pub fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings_page(Page::General, window, cx);
    }

    pub fn show_settings_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        let editor = match &self.screen {
            Screen::Editor(editor) => Some(editor.clone()),
            Screen::Settings(_, editor) => editor.clone(),
            _ => None,
        };
        if let Some(editor) = &editor {
            editor.update(cx, |editor, cx| {
                editor.cancel_trim(window, cx);
                editor.drop_dictation(window, cx);
            });
        }
        let view = cx.new(|cx| SettingsView::new(workspace, page, window, cx));
        self.screen = Screen::Settings(view, editor);
        cx.notify();
    }

    pub fn leave_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.screen {
            Screen::Settings(_, Some(editor)) => {
                let editor = editor.clone();
                window.focus(&editor.focus_handle(cx), cx);
                editor.update(cx, |editor, cx| editor.came_back_from_settings(cx));
                self.screen = Screen::Editor(editor);
                cx.notify();
            }
            _ => self.show_projects(window, cx),
        }
    }

    pub fn show_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        self.screen = Screen::Library(cx.new(|cx| MediaLibrary::new(workspace, window, cx)));
        cx.notify();
    }

    pub fn open(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.open_and_import(folder, Vec::new(), window, cx);
    }

    /// Opens the project and copies `paths` into it.
    pub fn open_and_import(
        &mut self,
        folder: &Path,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = folder.to_owned();
        let load = move || {
            // A folder that is gone fails in `open_project`, with the message that names the fix.
            let folder = folder.canonicalize().unwrap_or(folder);
            let loaded = session::open_project(&folder).map(|opened| {
                let usual = files::projects_folder().canonicalize();
                let is_outside = !usual.is_ok_and(|usual| folder.starts_with(usual));
                (folder, opened, is_outside)
            });
            loaded.map_err(|error| {
                tracing::warn!(%error, "cannot open the project");
                open_error(&error).to_owned()
            })
        };
        self.start(load, paths, None, window, cx);
    }

    pub fn create(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.create_video(paths, None, None, None, window, cx);
    }

    pub fn create_video(
        &mut self,
        paths: Vec<PathBuf>,
        format: Option<((u32, u32), Option<Platform>)>,
        // Files not looked at yet, when nothing has settled the format.
        unread: Option<Vec<PathBuf>>,
        request: Option<StartingRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offered = paths.clone();
        let is_for_agent = request
            .as_ref()
            .is_some_and(|request| request.agent.is_some());
        let load = move || {
            let first = offered.iter().find(|path| files::is_importable(path));
            // A project is not made for files that would all be refused.
            if first.is_none() && !offered.is_empty() {
                let names = offered.iter().filter_map(|path| path.file_name());
                let names: Vec<String> = names
                    .map(|name| name.to_string_lossy().into_owned())
                    .collect();
                return Err(refused_text(&names));
            }
            // A song names the project only when there is no video or photo.
            let seen = offered.iter().find(|path| {
                files::probe_media(path).is_ok_and(|probed| probed.kind != MediaKind::Audio)
            });
            let name = seen
                .or(first)
                .and_then(|path| path.file_stem())
                .map_or(tr("New video", "Новое видео").into(), |name| {
                    name.to_string_lossy().into_owned()
                });

            let format = format.or_else(|| suggested_format(&unread?, is_for_agent));
            files::create_project(&files::projects_folder(), &name, format)
                .and_then(|(folder, _)| {
                    let folder = folder.canonicalize()?;
                    let opened = session::open_project(&folder)?;
                    Ok((folder, opened, false))
                })
                .map_err(|error| {
                    tracing::warn!(error = format!("{error:#}"), "cannot create a project");
                    tr(
                        "Could not create the project. Check the free disk space",
                        "Не удалось создать проект. Проверьте место на диске",
                    )
                    .to_owned()
                })
        };
        self.start(load, paths, request, window, cx);
    }

    /// Reads or makes a project and its playback in the background, then shows the editor.
    fn start(
        &mut self,
        load: impl FnOnce() -> Result<(PathBuf, OpenedProject, bool), String> + Send + 'static,
        paths: Vec<PathBuf>,
        request: Option<StartingRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.screen = Screen::Starting;
        cx.notify();

        let last_videos = cx.global::<Settings>().last_videos.clone();
        self.opening = Some(cx.spawn_in(window, async move |workspace, cx| {
            let loaded = cx
                .background_spawn(async move {
                    let (folder, opened, is_outside) = load()?;
                    let last = last_videos.get(&opened.project.project_id).copied();
                    let video_id = opened.project.video_or_first(last).video_id;
                    let project = Arc::new(opened.project.clone());
                    let playback =
                        Playback::new(folder.clone(), project, video_id).map_err(|error| {
                            tracing::warn!(error = format!("{error:#}"), "cannot start playback");
                            tr(
                                "Could not start playback for this project. Restart the app",
                                "Не удалось запустить воспроизведение. Перезапустите приложение",
                            )
                            .to_owned()
                        })?;
                    let chat = read_chat(&folder);
                    Ok::<_, String>((folder, opened, is_outside, video_id, playback, chat))
                })
                .await;

            let _ = workspace.update_in(cx, |workspace, window, cx| match loaded {
                Ok((folder, opened, is_outside, video_id, playback, chat)) => {
                    if is_outside {
                        Settings::remember_project(folder.clone(), cx);
                    }
                    let is_from_form = request.is_some();
                    let has_agent = request
                        .as_ref()
                        .is_some_and(|request| request.agent.is_some());
                    let to = if has_agent {
                        AddTo::Request
                    } else {
                        AddTo::Video(None)
                    };
                    if has_agent {
                        Settings::change(|settings| settings.is_agent_hidden = false, cx);
                    }
                    let session = Session::open(folder, opened, video_id, playback, cx);
                    session.update(cx, |session, cx| {
                        session.starting_request = request;
                        session.restored_chat = chat;
                        session.import(paths, to, window, cx);
                    });
                    workspace.show_editor(session, window, cx);
                    if is_from_form {
                        let form = workspace.request_form.clone();
                        form.update(cx, |form, cx| form.clear(window, cx));
                    }
                }
                Err(message) => {
                    let form = workspace.request_form.clone();
                    let view = Self::projects(form, Some(message), window, cx);
                    workspace.screen = Screen::Projects(view);
                    cx.notify();
                }
            });
        }));
    }

    fn show_editor(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = cx.weak_entity();
        self.screen = Screen::Editor(cx.new(|cx| EditorView::new(session, workspace, window, cx)));
        cx.notify();
    }

    pub fn show_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Editor(editor) = &self.screen {
            if !editor.update(cx, |editor, cx| editor.save_typed(window, cx)) {
                return;
            }
            let session = editor.read(cx).session().clone();
            if is_busy(Some(&session), true, cx) {
                self.ask_before_close(CloseReason::Busy(Some(session), true), window, cx);
                return;
            }
        }
        self.open_projects(window, cx);
    }

    fn open_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.request_form.clone();
        self.screen = Screen::Projects(Self::projects(form, None, window, cx));
        cx.notify();
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close_question = self.close_question(cx);
        let content = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme::background())
            .text_color(theme::text())
            .font_family(theme::FONT)
            .text_size(px(12.0))
            .line_height(px(17.0));

        let content = match &self.screen {
            Screen::Starting => content
                .flex()
                .flex_col()
                .child(window_bar())
                .child(centered_text(tr(
                    "Opening the project…",
                    "Открываем проект…",
                ))),
            Screen::Projects(view) => content.child(view.clone()),
            Screen::Library(view) => content.child(view.clone()),
            Screen::Editor(view) => content.child(view.clone()),
            Screen::Settings(view, _) => content.child(view.clone()),
        };

        content.children(close_question)
    }
}

pub(crate) fn open_error(error: &StorageError) -> &'static str {
    match error {
        StorageError::NotAProject => tr(
            "This folder is not a project. Choose the folder that holds project.json",
            "Это не папка проекта. Выберите папку, в которой лежит project.json",
        ),
        StorageError::NewerVersion => tr(
            "This project was made by a newer version. Update the app to open it",
            "Проект создан более новой версией. Обновите приложение, чтобы открыть его",
        ),
        StorageError::AlreadyOpen => tr(
            "This project is already open in another copy of the app. Close it there first",
            "Проект уже открыт в другой копии приложения. Сначала закройте его там",
        ),
        StorageError::Damaged(_) => tr(
            "The project file is damaged. Restore project.json from a copy",
            "Файл проекта повреждён. Восстановите project.json из копии",
        ),
        StorageError::Io(_) => tr(
            "Cannot read the project folder. Check that it is there and you have access",
            "Не удаётся прочитать папку проекта. Проверьте, что она на месте и доступна",
        ),
    }
}
