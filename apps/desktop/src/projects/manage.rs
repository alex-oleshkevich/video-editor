use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use editor_core::StorageError;
use editor_engine::free_path;
use editor_library::copy_project;
use gpui::{
    App, AppContext, Context, Div, Entity, Focusable, Global, ParentElement, SharedString, Styled,
    Subscription, Task, Window, div, px,
};
use gpui_component::WindowExt;
use gpui_component::input::{InputEvent, InputState};

use super::ProjectsView;
use crate::app::open_error;
use crate::creation;
use crate::files;
use crate::language::{Language, tr};
use crate::media_library::{bar_frame, copy_end};
use crate::session;

const PROGRESS_POLL: Duration = Duration::from_millis(100);
const MAX_PROJECT_NAME_CHARS: usize = 200;

pub(super) struct Renaming {
    pub(super) folder: PathBuf,
    pub(super) input: Entity<InputState>,
    _typed: Subscription,
}

/// The project being duplicated. It lives apart from the screens, so it goes on when the person
/// leaves them.
#[derive(Default)]
pub struct Duplication {
    running: Option<Copying>,
    failure: Option<&'static str>,
}

struct Copying {
    name: SharedString,
    percent: Arc<AtomicU64>,
    is_cancelled: Arc<AtomicBool>,
    is_done: Arc<AtomicBool>,
    _redraw: Task<()>,
}

struct SharedDuplication(Entity<Duplication>);

impl Global for SharedDuplication {}

pub fn init(cx: &mut App) {
    let duplication = cx.new(|_| Duplication::default());
    cx.set_global(SharedDuplication(duplication.clone()));

    cx.on_app_quit(move |cx| {
        let running = duplication.read(cx).running.as_ref();
        let is_done = running.map(|copying| {
            copying.is_cancelled.store(true, Ordering::Relaxed);
            copying.is_done.clone()
        });
        copy_end(is_done, cx)
    })
    .detach();
}

pub fn duplication(cx: &App) -> Entity<Duplication> {
    cx.global::<SharedDuplication>().0.clone()
}

impl Duplication {
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Why the last copy was not made, once.
    pub(super) fn take_failure(&mut self) -> Option<&'static str> {
        self.failure.take()
    }

    fn start(&mut self, folder: PathBuf, original: String, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let name = format!("{original} {}", tr("copy", "копия"));
        let percent = Arc::new(AtomicU64::new(0));
        let is_cancelled = Arc::new(AtomicBool::new(false));
        let is_done = Arc::new(AtomicBool::new(false));
        let redraw = cx.spawn(async move |duplication, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_POLL).await;
                if duplication.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        self.running = Some(Copying {
            name: original.into(),
            percent: percent.clone(),
            is_cancelled: is_cancelled.clone(),
            is_done: is_done.clone(),
            _redraw: redraw,
        });
        cx.notify();

        let job = cx.background_spawn(async move {
            let root = files::projects_folder();
            let made = std::fs::create_dir_all(&root)
                .map_err(StorageError::from)
                .and_then(|()| {
                    let target = free_path(&root, &files::safe_name(&name), "");
                    copy_project(&folder, &target, &name, |done, total| {
                        percent.store(done * 100 / total.max(1), Ordering::Relaxed);
                        !is_cancelled.load(Ordering::Relaxed)
                    })
                });
            is_done.store(true, Ordering::Release);
            made
        });

        cx.spawn(async move |duplication, cx| {
            let made = job.await;
            let _ = duplication.update(cx, |duplication, cx| {
                duplication.running = None;
                duplication.failure = made.err().map(|error| {
                    tracing::warn!("cannot duplicate a project");
                    match error {
                        StorageError::Io(_) => tr(
                            "Could not copy the project. Check the free disk space",
                            "Не удалось скопировать проект. Проверьте место на диске",
                        ),
                        other => open_error(&other),
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }
}

pub(super) fn copy_bar(cx: &App) -> Option<Div> {
    let duplication = duplication(cx);
    let copying = duplication.read(cx).running.as_ref()?;
    let percent = copying.percent.load(Ordering::Relaxed).min(100);
    let name = &copying.name;
    let text = match Language::current() {
        Language::English => format!("Copying “{name}”, {percent}\u{a0}%"),
        Language::Russian => format!("Копирую «{name}», {percent}\u{a0}%"),
    };

    Some(
        bar_frame().child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.0))
                .child(text),
        ),
    )
}

impl ProjectsView {
    fn name_of(&self, folder: &Path) -> Option<String> {
        let card = self
            .cards
            .iter()
            .flatten()
            .find(|card| card.folder == folder);
        card.map(|card| card.name.clone())
    }

    pub(super) fn rename_card(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.name_of(&folder) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let typed = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                view.end_rename(window, cx);
            }
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.message = None;
        self.point_at(&folder);
        self.renaming = Some(Renaming {
            folder,
            input,
            _typed: typed,
        });
        cx.notify();
    }

    pub(super) fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        cx.notify();
        // After a click elsewhere the keys stay where the person put them.
        if renaming.input.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        let written = renaming.input.read(cx).value();
        let name: String = written
            .trim()
            .chars()
            .take(MAX_PROJECT_NAME_CHARS)
            .collect();
        let folder = renaming.folder;
        let mut cards = self.cards.iter_mut().flatten();
        let Some(card) = cards.find(|card| card.folder == folder) else {
            return;
        };
        if name.is_empty() || name == card.name {
            return;
        }
        card.name.clone_from(&name);

        cx.spawn_in(window, async move |view, cx| {
            let renamed = cx
                .background_spawn(async move { session::rename_project(&folder, name) })
                .await;
            if let Err(error) = renamed {
                let _ = view.update_in(cx, |view, window, cx| {
                    view.message = Some(open_error(&error).into());
                    view.load(window, cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn duplicate_card(
        &mut self,
        folder: PathBuf,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(original) = self.name_of(&folder) else {
            return;
        };
        self.message = None;
        cx.notify();
        duplication(cx).update(cx, |duplication, cx| {
            duplication.start(folder, original, cx);
        });
    }

    /// The copy of a project went on or ended.
    pub(super) fn follow_duplication(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let duplication = duplication(cx);
        if duplication.read(cx).is_running() {
            cx.notify();
            return;
        }
        if let Some(failure) = duplication.update(cx, |duplication, _| duplication.take_failure()) {
            self.message = Some(failure.into());
        }
        self.load(window, cx);
    }

    pub(super) fn ask_to_delete(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.name_of(&folder) else {
            return;
        };
        let title: SharedString = match Language::current() {
            Language::English => format!("Delete the project “{name}”?"),
            Language::Russian => format!("Удалить проект «{name}»?"),
        }
        .into();
        let view = cx.weak_entity();
        self.message = None;
        // The question gives the focus back to the list, with the ring on this card.
        self.point_at(&folder);
        window.focus(&self.focus, cx);
        cx.notify();

        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (view, folder) = (view.clone(), folder.clone());
            dialog
                .confirm()
                .centered()
                .title(title.clone())
                .description(tr(
                    "Its folder goes to the system trash, with its files and finished videos.",
                    "Папка проекта попадёт в корзину системы вместе с файлами и готовыми видео.",
                ))
                .ok_text(tr("Move to trash", "В корзину"))
                .cancel_text(tr("Cancel", "Отмена"))
                .on_ok(move |_, window, cx| {
                    let folder = folder.clone();
                    let _ = view.update(cx, |view, cx| view.delete_card(folder, window, cx));
                    true
                })
        });
    }

    fn delete_card(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |view, cx| {
            let trashed = folder.clone();
            let deleted = cx
                .background_spawn(async move { trash_project(&trashed) })
                .await;
            let _ = view.update_in(cx, |view, window, cx| match deleted {
                Ok(()) => {
                    creation::jobs(cx).update(cx, |jobs, cx| jobs.drop_waiting(&folder, cx));
                    view.forget(&folder, window, cx);
                }
                Err(message) => {
                    view.message = Some(message.into());
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// Puts the folder of a project into the system trash. It is never removed for good.
fn trash_project(folder: &Path) -> Result<(), &'static str> {
    // A link in the place of the folder would send the trash somewhere else.
    if !std::fs::symlink_metadata(folder).is_ok_and(|found| found.is_dir()) {
        return Err(open_error(&StorageError::NotAProject));
    }
    // Opening proves that it is a project and that no other copy of the app holds it.
    drop(session::open_project(folder).map_err(|error| open_error(&error))?);

    trash::delete(folder).map_err(|_| {
        tracing::warn!("cannot move a project to the trash");
        tr(
            "The system trash did not take the project, so it stays where it is. You can delete its folder in your file manager",
            "Корзина системы не приняла проект, поэтому он остался на месте. Его папку можно удалить в файловом менеджере",
        )
    })
}
