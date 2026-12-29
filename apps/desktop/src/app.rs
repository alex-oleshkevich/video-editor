use std::path::{Path, PathBuf};
use std::sync::Arc;

use editor_core::{OpenedProject, Platform, StorageError};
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
use crate::projects::{ProjectsView, centered_text};
use crate::session::{Session, refused_text};
use crate::settings::{Page, Settings, SettingsView};
use crate::{files, session, theme};

const QUESTION_WIDTH: f32 = 420.0;

pub struct Workspace {
    screen: Screen,
    /// A newer open replaces the one that still reads its project.
    opening: Option<Task<()>>,
    closing: Option<Task<()>>,
    close_question: Option<CloseQuestion>,
}

/// Open while the person decides whether closing may lose work.
struct CloseQuestion {
    reason: CloseReason,
    /// Of the button that loses nothing, which Enter presses.
    keep: FocusHandle,
    dialog: FocusHandle,
    previous: Option<FocusHandle>,
    _export_end: Option<Subscription>,
}

#[derive(Clone)]
enum CloseReason {
    Exporting(Entity<Session>, bool),
    NotSaved(Option<Entity<Session>>),
}

struct OpenWorkspace(WeakEntity<Workspace>);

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
        let mut workspace = Self {
            screen: Screen::Projects(Self::projects(None, window, cx)),
            opening: None,
            closing: None,
            close_question: None,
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
        message: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ProjectsView> {
        let workspace = cx.weak_entity();
        cx.new(|cx| ProjectsView::new(workspace, message, window, cx))
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = match &self.screen {
            Screen::Editor(editor) | Screen::Settings(_, Some(editor)) => {
                if !editor.update(cx, |editor, cx| editor.save_export_post(window, cx)) {
                    return;
                }
                Some(editor.read(cx).session().clone())
            }
            _ => None,
        };
        match session {
            Some(session) if session.read(cx).is_exporting() => {
                self.ask_before_close(CloseReason::Exporting(session, false), window, cx);
            }
            session => self.save_and_close(session, window, cx),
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
        // Once the export is over there is nothing left to lose, so the question goes away.
        let export_end = match &reason {
            CloseReason::Exporting(session, _) => {
                Some(
                    cx.observe_in(session, window, |workspace, session, window, cx| {
                        if !session.read(cx).is_exporting() {
                            workspace.stay_open(window, cx);
                        }
                    }),
                )
            }
            CloseReason::NotSaved(_) => None,
        };
        self.close_question = Some(CloseQuestion {
            _export_end: export_end,
            reason,
            keep,
            dialog: cx.focus_handle(),
            previous,
        });
        cx.notify();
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
        match self.close_question.take().map(|question| question.reason) {
            Some(CloseReason::Exporting(session, true)) => {
                self.closing = Some(session.update(cx, |session, cx| session.close(cx)));
                self.open_projects(window, cx);
            }
            Some(CloseReason::Exporting(session, false)) => {
                self.save_and_close(Some(session), window, cx);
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
        let is_exporting = matches!(question.reason, CloseReason::Exporting(..));
        let is_returning = matches!(question.reason, CloseReason::Exporting(_, true));
        let (title, message, lose, keep) = if is_exporting {
            (
                tr("A video is being exported", "Видео ещё экспортируется"),
                if is_returning {
                    tr(
                        "Going back to projects cancels the export",
                        "Если вернуться к проектам, экспорт отменится",
                    )
                } else {
                    tr(
                        "Closing the window cancels the export",
                        "Если закрыть окно, экспорт отменится",
                    )
                },
                if is_returning {
                    tr("Cancel export and go back", "Отменить экспорт и вернуться")
                } else {
                    tr("Cancel export and close", "Отменить экспорт и закрыть")
                },
                tr("Keep exporting", "Продолжить экспорт"),
            )
        } else {
            (
                tr("Changes could not be saved", "Не удалось сохранить правки"),
                tr(
                    "Closing now loses unsaved changes. Check the disk before retrying",
                    "Если закрыть окно сейчас, несохранённые правки пропадут. Проверьте диск перед повтором",
                ),
                tr("Close without saving", "Закрыть без сохранения"),
                tr("Retry", "Повторить"),
            )
        };
        let cancel = quiet_button("close-anyway", lose)
            .mx_0()
            .px(px(8.0))
            .on_click(cx.listener(|workspace, _, window, cx| workspace.close_anyway(window, cx)));
        let keep = primary_button("keep-work", keep)
            .track_focus(&question.keep)
            .on_click(cx.listener(move |workspace, _, window, cx| {
                if is_exporting {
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
                    .text_size(px(15.0))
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
        self.closing = Some(cx.spawn_in(window, async move |workspace, cx| {
            if let Some(session) = &session {
                session.update(cx, |session, cx| session.close(cx)).await;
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
            _ => None,
        };
        let view = cx.new(|cx| SettingsView::new(workspace, page, window, cx));
        self.screen = Screen::Settings(view, editor);
        cx.notify();
    }

    pub fn leave_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.screen {
            Screen::Settings(_, Some(editor)) => {
                let editor = editor.clone();
                window.focus(&editor.focus_handle(cx), cx);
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
        self.start(load, paths, String::new(), window, cx);
    }

    pub fn create(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.create_video(paths, None, String::new(), window, cx);
    }

    pub fn create_video(
        &mut self,
        paths: Vec<PathBuf>,
        format: Option<((u32, u32), Option<Platform>)>,
        idea: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offered = paths.clone();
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
            let name = first
                .and_then(|path| path.file_stem())
                .map_or(tr("New video", "Новое видео").into(), |name| {
                    name.to_string_lossy().into_owned()
                });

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
        self.start(load, paths, idea, window, cx);
    }

    /// Reads or makes a project and its playback in the background, then shows the editor.
    fn start(
        &mut self,
        load: impl FnOnce() -> Result<(PathBuf, OpenedProject, bool), String> + Send + 'static,
        paths: Vec<PathBuf>,
        idea: String,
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
                    Ok::<_, String>((folder, opened, is_outside, video_id, playback))
                })
                .await;

            let _ = workspace.update_in(cx, |workspace, window, cx| match loaded {
                Ok((folder, opened, is_outside, video_id, playback)) => {
                    if is_outside {
                        Settings::remember_project(folder.clone(), cx);
                    }
                    let session = Session::open(folder, opened, video_id, playback, cx);
                    session.update(cx, |session, cx| {
                        session.starting_idea = idea;
                        session.import(paths, None, window, cx);
                    });
                    workspace.show_editor(session, window, cx);
                }
                Err(message) => {
                    let view = Self::projects(Some(message), window, cx);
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
            if !editor.update(cx, |editor, cx| editor.save_export_post(window, cx)) {
                return;
            }
            let session = editor.read(cx).session().clone();
            if session.read(cx).is_exporting() {
                self.ask_before_close(CloseReason::Exporting(session, true), window, cx);
                return;
            }
        }
        self.open_projects(window, cx);
    }

    fn open_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Projects(Self::projects(None, window, cx));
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
            .text_size(px(13.0))
            .line_height(px(20.0));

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

fn open_error(error: &StorageError) -> &'static str {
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
