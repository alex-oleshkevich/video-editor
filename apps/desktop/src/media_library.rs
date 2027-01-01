use std::collections::BTreeSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use editor_core::{MediaKind, media_path};
use editor_library::{CopyError, copy_out, remove_leftovers};
use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FocusHandle, FontWeight, Global,
    InteractiveElement, IntoElement, KeyDownEvent, ObjectFit, ParentElement, Render, Role,
    ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, Task, UniformListScrollHandle, WeakEntity, Window, div, img, prelude::*, px,
    uniform_list,
};
use gpui_component::FocusTrapElement;
use gpui_component::input::{InputEvent, InputState};

use crate::app::Workspace;
use crate::files::{self, Catalog, LibraryItem};
use crate::grid::{self, CARD_WIDTH, LIBRARY, SIDE_PADDING};
use crate::language::{Language, tr};
use crate::parts::{
    Segmented, WindowBar, dialog_shade, icon, icon_button, length_badge, opener, popover_surface,
    primary_button, quiet_button, search_field, window_bar, window_bar_group,
};
use crate::previews::Previews;
use crate::projects::{centered_text, grid_row, message_bar, plural, ring};
use crate::settings::Settings;
use crate::theme;

const TABS_WIDTH: f32 = 300.0;
const SEARCH_WIDTH: f32 = 260.0;
const FINISHED_GRID_TOP: f32 = 16.0;
const ORIGINALS_GRID_TOP: f32 = 24.0;
const FINISHED_COVER_HEIGHT: f32 = 317.0;
const ORIGINAL_COVER_HEIGHT: f32 = 237.0;
// The room under a cover: two lines of text and the gap to the next row.
const UNDER_COVER: f32 = 80.0;
const FINISHED_UNDER_COVER: f32 = 76.0;
const BAR_HEIGHT: f32 = 64.0;
const DIALOG_WIDTH: f32 = 420.0;
const DIALOG_ROW_HEIGHT: f32 = 36.0;
const DIALOG_ROWS: usize = 8;
const BYTES_PER_MEGABYTE: u64 = 1_000_000;
const PROGRESS_POLL: Duration = Duration::from_millis(100);
const QUIT_POLL: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Finished,
    Originals,
}

/// The copy of the library and what came of it. It lives apart from the screens, so it goes on and
/// stays in sight when the person leaves the library.
#[derive(Default)]
pub struct Copies {
    running: Option<Copying>,
    notice: Option<Notice>,
}

struct SharedCopies(Entity<Copies>);

impl Global for SharedCopies {}

struct Copying {
    is_done: Arc<AtomicBool>,
    total_files: usize,
    total_bytes: u64,
    files: Arc<AtomicUsize>,
    bytes: Arc<AtomicU64>,
    is_cancelled: Arc<AtomicBool>,
    _tick: Task<()>,
}

struct Notice {
    text: String,
    is_problem: bool,
    copied: Option<PathBuf>,
}

/// The dialog that asks which project gets the files.
struct Picker {
    cursor: usize,
    focus: FocusHandle,
    dialog: FocusHandle,
    /// What the dialog was opened from.
    opener: Option<FocusHandle>,
    scroll: UniformListScrollHandle,
}

pub fn init(cx: &mut App) {
    let copies = cx.new(|_| Copies::default());
    cx.set_global(SharedCopies(copies.clone()));

    // A copy that runs at quit is cancelled and removes its part file before the app goes.
    cx.on_app_quit(move |cx| {
        let running = copies.read(cx).running.as_ref();
        let is_done = running.map(|copying| {
            copying.is_cancelled.store(true, Ordering::Relaxed);
            copying.is_done.clone()
        });
        copy_end(is_done, cx)
    })
    .detach();
}

/// For a quit handler: a cancelled copy removes what it wrote before the app goes.
pub(crate) fn copy_end(is_done: Option<Arc<AtomicBool>>, cx: &App) -> Task<()> {
    let executor = cx.background_executor().clone();
    cx.background_spawn(async move {
        while is_done
            .as_ref()
            .is_some_and(|is_done| !is_done.load(Ordering::Acquire))
        {
            executor.timer(QUIT_POLL).await;
        }
    })
}

pub fn copies(cx: &App) -> Entity<Copies> {
    cx.global::<SharedCopies>().0.clone()
}

impl Copies {
    fn start(
        &mut self,
        chosen: Vec<(PathBuf, PathBuf, u64)>,
        target: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let copying = Copying {
            is_done: Arc::default(),
            total_files: chosen.len(),
            total_bytes: chosen.iter().map(|(_, _, bytes)| bytes).sum(),
            files: Arc::default(),
            bytes: Arc::default(),
            is_cancelled: Arc::default(),
            _tick: cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor().timer(PROGRESS_POLL).await;
                    if view.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }),
        };
        let files_done = copying.files.clone();
        let bytes_done = copying.bytes.clone();
        let is_cancelled = copying.is_cancelled.clone();
        let is_done = copying.is_done.clone();
        self.running = Some(copying);
        self.notice = None;
        cx.notify();

        let folder = target.clone();
        let job = cx.background_spawn(async move {
            remove_leftovers(&folder);
            let mut failure = None;
            for (project, file, _) in chosen {
                let copied = copy_out(&project, &file, &folder, |count| {
                    bytes_done.fetch_add(count, Ordering::Relaxed);
                    !is_cancelled.load(Ordering::Relaxed)
                });
                match copied {
                    Ok(_) => {
                        files_done.fetch_add(1, Ordering::Relaxed);
                    }
                    // One lost file does not stop the others.
                    Err(error @ (CopyError::MissingSource | CopyError::Outside)) => {
                        failure = Some(error);
                    }
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            is_done.store(true, Ordering::Release);
            (files_done.load(Ordering::Relaxed), failure)
        });

        cx.spawn(async move |view, cx| {
            let (copied, failure) = job.await;
            if let Some(error) = &failure {
                tracing::warn!(%error, copied, "cannot copy from the media library");
            }
            let _ = view.update(cx, |view, cx| {
                view.running = None;
                view.notice = Some(Notice {
                    text: copy_text(copied, failure.as_ref()),
                    is_problem: failure.is_some(),
                    copied: (copied > 0).then_some(target),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

pub(crate) fn bar_frame() -> Div {
    div()
        .h(px(BAR_HEIGHT))
        .flex_none()
        .px(px(SIDE_PADDING))
        .flex()
        .items_center()
        .gap(px(16.0))
        .border_t_1()
        .border_color(theme::line())
        .bg(theme::surface())
}

/// The bar of a running copy, with its Cancel.
pub fn progress_bar(copies: &Entity<Copies>, cx: &App) -> Option<Div> {
    let copying = copies.read(cx).running.as_ref()?;
    let done = copying.bytes.load(Ordering::Relaxed);
    let percent = (done * 100 / copying.total_bytes.max(1)).min(100);
    let current = (copying.files.load(Ordering::Relaxed) + 1).min(copying.total_files);
    let text = match Language::current() {
        Language::English => format!(
            "Copying {current} of {}, {percent}\u{a0}%",
            copying.total_files
        ),
        Language::Russian => format!(
            "Копирую {current} из {}, {percent}\u{a0}%",
            copying.total_files
        ),
    };
    let is_cancelled = copying.is_cancelled.clone();
    let cancel = quiet_button("cancel-copy", tr("Cancel", "Отменить"))
        .mx_0()
        .px(px(8.0))
        .on_click(move |_, _, _| is_cancelled.store(true, Ordering::Relaxed));

    Some(bar_frame().child(div().flex_1().child(text)).child(cancel))
}

/// What came of the last copy. Closing it gives the keys back to `focus`.
pub fn notice_bar(copies: &Entity<Copies>, focus: Option<FocusHandle>, cx: &App) -> Option<Div> {
    let notice = copies.read(cx).notice.as_ref()?;
    let show = notice.copied.clone().map(|folder| {
        quiet_button("show-copies", tr("Show in folder", "Показать в папке"))
            .mx_0()
            .px(px(8.0))
            .on_click(move |_, _, cx| cx.reveal_path(&folder))
    });
    let copies = copies.clone();
    let close = icon_button(
        "close-notice",
        "close",
        tr("Close", "Закрыть"),
        theme::text(),
    )
    .on_click(move |_, window, cx| {
        copies.update(cx, |copies, cx| {
            copies.notice = None;
            cx.notify();
        });
        if let Some(focus) = &focus {
            window.focus(focus, cx);
        }
    });

    Some(
        message_bar(notice.text.clone(), notice.is_problem)
            .children(show)
            .child(close),
    )
}

pub struct MediaLibrary {
    workspace: WeakEntity<Workspace>,
    tab: Tab,
    /// `None` while the folders are being read.
    catalog: Option<Catalog>,
    /// The items of the tab that match the search.
    shown: Vec<usize>,
    selected: BTreeSet<usize>,
    /// A position in `shown`, and the one a range grows from.
    cursor: Option<usize>,
    anchor: usize,
    is_keyboard: bool,
    search: Entity<InputState>,
    previews: Entity<Previews>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    copies: Entity<Copies>,
    picker: Option<Picker>,
    _subscriptions: [Subscription; 3],
}

impl MediaLibrary {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Search", "Поиск")));
        let searched = cx.subscribe(&search, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.filter(cx);
            }
        });
        let previews = cx.new(|_| Previews::default());
        let previewed = cx.observe(&previews, |_, _, cx| cx.notify());
        let copies = copies(cx);
        let copied = cx.observe(&copies, |_, _, cx| cx.notify());
        let focus = cx.focus_handle().tab_stop(true);
        window.focus(&focus, cx);

        let remembered = cx.global::<Settings>().projects.clone();
        cx.spawn(async move |view, cx| {
            let catalog = cx
                .background_spawn(async move {
                    files::read_catalog(&files::projects_folder(), &remembered)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.catalog = Some(catalog);
                view.filter(cx);
            });
        })
        .detach();

        Self {
            workspace,
            tab: Tab::Finished,
            catalog: None,
            shown: Vec::new(),
            selected: BTreeSet::new(),
            cursor: None,
            anchor: 0,
            is_keyboard: false,
            search,
            previews,
            focus,
            scroll: UniformListScrollHandle::new(),
            copies,
            picker: None,
            _subscriptions: [searched, previewed, copied],
        }
    }

    fn items(&self) -> &[LibraryItem] {
        let Some(catalog) = &self.catalog else {
            return &[];
        };
        match self.tab {
            Tab::Finished => &catalog.finished,
            Tab::Originals => &catalog.originals,
        }
    }

    fn selection(&self) -> impl Iterator<Item = &LibraryItem> {
        let items = self.items();
        self.selected.iter().filter_map(|index| items.get(*index))
    }

    /// The selection is cleared, so no action reaches an item that is not on screen.
    fn filter(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_lowercase();
        let shown = self
            .items()
            .iter()
            .enumerate()
            .filter(|(_, item)| item.search.contains(&query))
            .map(|(index, _)| index)
            .collect();
        self.shown = shown;
        self.selected.clear();
        self.cursor = None;
        cx.notify();
    }

    fn select_only(&mut self, position: usize) {
        self.selected = self.shown.get(position).copied().into_iter().collect();
        self.cursor = Some(position);
        self.anchor = position;
    }

    fn select_range(&mut self, position: usize) {
        let (from, to) = (self.anchor.min(position), self.anchor.max(position));
        self.selected = self.shown.iter().take(to + 1).skip(from).copied().collect();
        self.cursor = Some(position);
    }

    fn toggle(&mut self, position: usize) {
        let Some(&index) = self.shown.get(position) else {
            return;
        };
        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
        self.cursor = Some(position);
        self.anchor = position;
    }

    fn click(
        &mut self,
        position: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        self.is_keyboard = false;
        if event.click_count() == 2 {
            self.select_only(position);
            self.play(position, cx);
        } else if event.modifiers().shift {
            self.select_range(position);
        } else if event.modifiers().secondary(cx) {
            self.toggle(position);
        } else {
            self.select_only(position);
        }
        cx.notify();
    }

    fn grid_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let columns = LIBRARY.columns(window);

        if let Some(position) = grid::step(keystroke, self.cursor, columns, self.shown.len()) {
            if keystroke.modifiers.shift {
                self.select_range(position);
            } else if keystroke.modifiers.secondary(cx) {
                self.cursor = Some(position);
            } else {
                self.select_only(position);
            }
            self.scroll
                .scroll_to_item(position / columns, ScrollStrategy::Nearest);
        } else if keystroke.key == "a" && keystroke.modifiers.secondary(cx) {
            self.selected = self.shown.iter().copied().collect();
        } else if let (Some(position), "space") = (self.cursor, keystroke.key.as_str()) {
            self.toggle(position);
        } else if let (Some(position), "enter") = (self.cursor, keystroke.key.as_str()) {
            self.play(position, cx);
        } else {
            return;
        }
        self.is_keyboard = true;
        cx.stop_propagation();
        cx.notify();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.picker.take() {
            window.focus(picker.opener.as_ref().unwrap_or(&self.focus), cx);
        } else if !self.selected.is_empty() {
            self.selected.clear();
            // The bar goes away with whatever had the focus on it.
            window.focus(&self.focus, cx);
        } else {
            self.leave(window, cx);
        }
        cx.notify();
    }

    fn in_workspace(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| act(workspace, window, cx));
        });
    }

    fn leave(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.in_workspace(window, cx, |workspace, window, cx| {
            workspace.show_projects(window, cx);
        });
    }

    fn problem(&mut self, text: &str, cx: &mut Context<Self>) {
        let notice = Notice {
            text: text.into(),
            is_problem: true,
            copied: None,
        };
        self.copies.update(cx, |copies, cx| {
            copies.notice = Some(notice);
            cx.notify();
        });
    }

    fn missing(&mut self, cx: &mut Context<Self>) {
        self.problem(
            tr(
                "The file is missing. Put it back into the project folder",
                "Файла нет на месте. Верните его в папку проекта",
            ),
            cx,
        );
    }

    /// Checked again at the moment of use: a link may have appeared since the folders were read.
    fn existing_path(item: &LibraryItem) -> Option<PathBuf> {
        // The target of a link is checked too: the system opens what the link leads to.
        media_path(&item.folder, &item.file).filter(|path| {
            path.is_file() && path.canonicalize().is_ok_and(|real| files::is_media(&real))
        })
    }

    fn play(&mut self, position: usize, cx: &mut Context<Self>) {
        let item = self
            .shown
            .get(position)
            .and_then(|&index| self.items().get(index));
        let path = item.and_then(Self::existing_path);
        match path {
            Some(path) => cx.open_with_system(&path),
            None => self.missing(cx),
        }
    }

    fn show_in_folder(&mut self, cx: &mut Context<Self>) {
        let path = self.selection().next().and_then(Self::existing_path);
        match path {
            Some(path) => cx.reveal_path(&path),
            None => self.missing(cx),
        }
    }

    fn open_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.selection().next().map(|item| item.folder.clone()) else {
            return;
        };
        self.in_workspace(window, cx, move |workspace, window, cx| {
            workspace.open(&folder, window, cx);
        });
    }

    /// The files of the selection that can go into a project, or a message that one is gone.
    fn selected_paths(&mut self, cx: &mut Context<Self>) -> Option<Vec<PathBuf>> {
        let paths: Option<Vec<PathBuf>> = self.selection().map(Self::existing_path).collect();
        if paths.is_none() {
            self.missing(cx);
        }
        paths
    }

    fn new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paths) = self.selected_paths(cx) else {
            return;
        };
        self.in_workspace(window, cx, move |workspace, window, cx| {
            workspace.create(paths, window, cx);
        });
    }

    fn choose_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opener = opener(window, cx);
        let focus = cx.focus_handle().tab_stop(true);
        window.focus(&focus, cx);
        self.picker = Some(Picker {
            cursor: 0,
            focus,
            opener,
            dialog: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
        });
        cx.notify();
    }

    fn add_to(&mut self, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        window.focus(&self.focus, cx);
        let folder = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.projects.get(project))
            .map(|(folder, _)| folder.clone());
        let (Some(folder), Some(paths)) = (folder, self.selected_paths(cx)) else {
            return;
        };
        self.in_workspace(window, cx, move |workspace, window, cx| {
            workspace.open_and_import(&folder, paths, window, cx);
        });
    }

    fn picker_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let count = self
            .catalog
            .as_ref()
            .map_or(0, |catalog| catalog.projects.len());
        let Some(picker) = &mut self.picker else {
            return;
        };

        if let Some(cursor) = grid::step(&event.keystroke, Some(picker.cursor), 1, count) {
            picker.cursor = cursor;
            picker
                .scroll
                .scroll_to_item(cursor, ScrollStrategy::Nearest);
            cx.notify();
        } else if event.keystroke.key == "enter" {
            let cursor = picker.cursor;
            self.add_to(cursor, window, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The button goes away while copying, so the keys go back to the files.
        window.focus(&self.focus, cx);
        let chosen: Vec<(PathBuf, PathBuf, u64)> = self
            .selection()
            .map(|item| {
                let bytes = item.bytes.unwrap_or(0);
                (item.folder.clone(), item.file.clone(), bytes)
            })
            .collect();

        cx.spawn_in(window, async move |view, cx| {
            let Some(folder) = rfd::AsyncFileDialog::new()
                .set_title(tr("Where to copy", "Куда скопировать"))
                .pick_folder()
                .await
            else {
                return;
            };
            let target = folder.path().to_owned();
            let _ = view.update(cx, |view, cx| {
                view.copies
                    .update(cx, |copies, cx| copies.start(chosen, target, cx))
            });
        })
        .detach();
    }

    fn header(&self, cx: &mut Context<Self>) -> WindowBar {
        let back = icon_button("back", "back", tr("Back", "Назад"), theme::text())
            .on_click(cx.listener(|view, _, window, cx| view.leave(window, cx)));
        let view = cx.weak_entity();
        let tabs = Segmented::new(
            "library-tabs",
            [
                tr("Finished videos", "Готовые видео"),
                tr("Originals", "Оригиналы"),
            ],
            self.tab as usize,
            move |index, _, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.tab = [Tab::Finished, Tab::Originals][index];
                    view.copies.update(cx, |copies, _| copies.notice = None);
                    view.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    view.filter(cx);
                });
            },
        );

        window_bar()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(1.0))
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(window_bar_group().child(back))
                    .child(tr("Media library", "Медиатека")),
            )
            .child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(window_bar_group().child(div().w(px(TABS_WIDTH)).child(tabs))),
            )
            .child(
                window_bar_group()
                    .mr(px(12.0))
                    .child(search_field(&self.search, SEARCH_WIDTH)),
            )
    }

    fn tile(
        &self,
        position: usize,
        is_focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let index = *self.shown.get(position)?;
        let item = self.items().get(index)?;
        let is_selected = self.selected.contains(&index);
        let has_cursor = is_focused && self.is_keyboard && self.cursor == Some(position);
        let is_missing = item.bytes.is_none();
        let preview = (!is_missing && item.kind != MediaKind::Audio)
            .then(|| {
                self.previews
                    .update(cx, |previews, cx| previews.get(&item.path(), 0, cx))
            })
            .flatten();

        let (cover_height, title, detail) = match self.tab {
            Tab::Finished => {
                let size = size_text(item.bytes.unwrap_or(0));
                let detail = match item.detail.as_str() {
                    "" => size,
                    detail => format!("{detail}, {size}"),
                };
                (FINISHED_COVER_HEIGHT, item.project.clone(), detail)
            }
            Tab::Originals => (
                ORIGINAL_COVER_HEIGHT,
                item.file_name(),
                item.project.clone(),
            ),
        };
        let micros = item
            .micros
            .or_else(|| preview.as_ref().map(|preview| preview.micros));

        let center = |name: &str, text: Option<&'static str>| {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(icon(name, px(20.0), theme::text()))
                .children(text)
        };
        let cover = div()
            .w(px(CARD_WIDTH))
            .h(px(cover_height))
            .rounded(px(8.0))
            .overflow_hidden()
            .bg(theme::raised())
            .children(
                preview
                    .and_then(|preview| preview.picture.clone())
                    .map(|picture| {
                        img(picture)
                            .size_full()
                            .rounded(px(8.0))
                            .object_fit(ObjectFit::Cover)
                    }),
            )
            .when(is_missing, |cover| {
                cover.child(center("warning", Some(tr("File is missing", "Файла нет"))))
            })
            .when(!is_missing && item.kind == MediaKind::Audio, |cover| {
                cover.child(center("sound", None))
            });

        let frame = if has_cursor {
            Some(ring(theme::accent()))
        } else {
            is_selected.then(|| ring(theme::white()))
        };
        let check = is_selected.then(|| {
            div()
                .absolute()
                .top(px(8.0))
                .right(px(8.0))
                .size(px(24.0))
                .rounded(px(12.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::white())
                .child(icon("check", px(16.0), theme::black()))
        });

        Some(
            div()
                .id(("item", position))
                .role(Role::ListBoxOption)
                .aria_label(SharedString::from(format!("{title}, {detail}")))
                .aria_selected(is_selected)
                .w(px(CARD_WIDTH))
                .flex_none()
                .cursor_pointer()
                .on_click(cx.listener(move |view, event, window, cx| {
                    view.click(position, event, window, cx);
                }))
                .child(
                    div()
                        .relative()
                        .child(cover)
                        .children(
                            micros
                                .filter(|&micros| micros > 0 && !is_missing)
                                .map(length_badge),
                        )
                        .children(frame)
                        .children(check),
                )
                .child(div().mt(px(8.0)).truncate().child(title))
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(theme::muted())
                        .child(detail),
                )
                .into_any_element(),
        )
    }

    fn content(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.catalog.is_none() {
            return centered_text(tr("Loading…", "Загрузка…")).into_any_element();
        }
        if self.items().is_empty() {
            let text = match self.tab {
                Tab::Finished => tr(
                    "No finished videos yet. Export one and it shows up here",
                    "Готовых видео пока нет. Сделайте экспорт, и он появится здесь",
                ),
                Tab::Originals => tr(
                    "No originals yet. Add videos to a project and they show up here",
                    "Оригиналов пока нет. Добавьте видео в проект, и они появятся здесь",
                ),
            };
            return centered_text(text).into_any_element();
        }
        if self.shown.is_empty() {
            return centered_text(tr("Nothing found", "Ничего не нашлось")).into_any_element();
        }

        let columns = LIBRARY.columns(window);
        let (top, row_height) = match self.tab {
            Tab::Finished => (
                FINISHED_GRID_TOP,
                FINISHED_COVER_HEIGHT + FINISHED_UNDER_COVER,
            ),
            Tab::Originals => (
                ORIGINALS_GRID_TOP,
                ORIGINAL_COVER_HEIGHT + UNDER_COVER + 4.0,
            ),
        };
        let row_count = self.shown.len().div_ceil(columns);
        let list = uniform_list(
            "library-grid",
            row_count,
            cx.processor(move |view, rows: Range<usize>, window, cx| {
                // uniform_list asks for row 0 alone, twice a frame, only to measure its height.
                if rows == (0..1) && row_count > 1 {
                    return vec![grid_row(row_height, &LIBRARY, window)];
                }
                let is_focused = view.focus.is_focused(window);
                rows.map(|row| {
                    let tiles = (row * columns..(row + 1) * columns)
                        .filter_map(|position| view.tile(position, is_focused, cx));
                    grid_row(row_height, &LIBRARY, window).children(tiles)
                })
                .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();

        div().size_full().pt(px(top)).child(list).into_any_element()
    }

    fn selection_text(&self, cx: &mut Context<Self>) -> String {
        let count = self.selected.len();
        let single = self.selection().next().filter(|_| count == 1);
        let Some(item) = single else {
            return match Language::current() {
                Language::English => format!("{count} files selected"),
                Language::Russian => format!(
                    "Выбрано {count} {}",
                    plural(count as u64, ["файл", "файла", "файлов"])
                ),
            };
        };

        let name = match self.tab {
            Tab::Finished => item.project.clone(),
            Tab::Originals => item.file_name(),
        };
        let path = item.path();
        let preview = item.bytes.and_then(|_| {
            self.previews
                .update(cx, |previews, cx| previews.get(&path, 0, cx))
        });
        match preview.filter(|preview| preview.width > 0) {
            Some(preview) => format!("{name}, {} × {}", preview.width, preview.height),
            None => name,
        }
    }

    fn bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if let Some(progress) = progress_bar(&self.copies, cx) {
            return Some(progress);
        }
        if self.selected.is_empty() {
            return None;
        }

        let is_single = self.selected.len() == 1;
        let is_finished = self.tab == Tab::Finished;
        let text = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(theme::muted())
            .child(self.selection_text(cx));
        let play = (is_finished && is_single).then(|| {
            action("play", Some("play"), tr("Watch", "Смотреть")).on_click(cx.listener(
                |view, _, _, cx| {
                    let selected = view.selected.first().copied();
                    let position = view.shown.iter().position(|&index| Some(index) == selected);
                    if let Some(position) = position {
                        view.play(position, cx);
                    }
                },
            ))
        });
        let reveal = is_single.then(|| {
            action(
                "reveal",
                Some("folder"),
                tr("Show in folder", "Показать в папке"),
            )
            .on_click(cx.listener(|view, _, _, cx| view.show_in_folder(cx)))
        });
        let open = (is_finished && is_single).then(|| {
            action(
                "open-its-project",
                None,
                tr("Open project", "Открыть проект"),
            )
            .on_click(cx.listener(|view, _, window, cx| view.open_project(window, cx)))
        });

        let takes_into_project = !(is_finished && is_single);
        let add = takes_into_project.then(|| {
            action(
                "add-to-project",
                None,
                tr("Add to project", "Добавить в проект"),
            )
            .on_click(cx.listener(|view, _, window, cx| view.choose_project(window, cx)))
        });
        let new_label = if self.selected.len() == 1 {
            tr("New project from it", "Новый проект из него")
        } else {
            tr("New project from them", "Новый проект из них")
        };
        let new = takes_into_project.then(|| {
            let button = if is_finished {
                action("new-from-selected", None, new_label)
            } else {
                primary_button("new-from-selected", new_label)
            };
            button.on_click(cx.listener(|view, _, window, cx| view.new_project(window, cx)))
        });
        let download_label = tr("Download", "Скачать");
        let download = if is_finished {
            primary_button("download", download_label)
        } else {
            action("download", Some("download"), download_label)
        }
        .on_click(cx.listener(|view, _, window, cx| view.download(window, cx)));

        let bar = bar_frame()
            .child(text)
            .children(play)
            .children(reveal)
            .children(open);
        Some(if is_finished {
            bar.children(add).children(new).child(download)
        } else {
            bar.child(download).children(add).children(new)
        })
    }

    fn dialog(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let picker = self.picker.as_ref()?;
        let count = self.catalog.as_ref()?.projects.len();
        let list = uniform_list(
            "project-choice",
            count,
            cx.processor(|view, rows: Range<usize>, _, cx| {
                let cursor = view.picker.as_ref().map_or(0, |picker| picker.cursor);
                let catalog = view.catalog.as_ref();
                let projects = catalog.map_or(&[][..], |catalog| &catalog.projects);
                rows.filter_map(|row| {
                    let (_, name) = projects.get(row)?;
                    let name = SharedString::from(name.clone());
                    Some(
                        div()
                            .id(("choice", row))
                            .role(Role::ListBoxOption)
                            .aria_label(name.clone())
                            .aria_selected(row == cursor)
                            .h(px(DIALOG_ROW_HEIGHT))
                            .w_full()
                            .px(px(12.0))
                            .flex()
                            .items_center()
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::raised()))
                            .when(row == cursor, |row| row.bg(theme::track()))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.add_to(row, window, cx);
                            }))
                            .child(div().truncate().child(name)),
                    )
                })
                .collect()
            }),
        )
        .track_scroll(&picker.scroll)
        .h(px(DIALOG_ROW_HEIGHT * count.min(DIALOG_ROWS) as f32));

        let cancel = quiet_button("cancel-choice", tr("Cancel", "Отменить"))
            .mx_0()
            .px(px(8.0))
            .on_click(cx.listener(|view, _, window, cx| view.escape(window, cx)));
        let dialog = popover_surface()
            .w(px(DIALOG_WIDTH))
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .px(px(12.0))
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("Add to project", "Добавить в проект")),
            )
            .child(
                div()
                    .track_focus(&picker.focus)
                    .on_key_down(cx.listener(Self::picker_key))
                    .child(list),
            )
            .child(div().flex().justify_end().child(cancel))
            .focus_trap("add-to-project", &picker.dialog);
        let view = cx.weak_entity();

        Some(dialog_shade(
            "library-in",
            move |_, window, cx| {
                let _ = view.update(cx, |view, cx| view.escape(window, cx));
            },
            dialog.into_any_element(),
        ))
    }
}

impl Render for MediaLibrary {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let grid = div()
            .id("library-focus")
            .role(Role::ListBox)
            .aria_label(tr("Media library", "Медиатека"))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::grid_key))
            .size_full()
            .child(self.content(window, cx));

        div()
            .id("media-library")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.escape(window, cx);
                }
            }))
            .child(self.header(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(grid)
                    .children(notice_bar(&self.copies, Some(self.focus.clone()), cx)),
            )
            .children(self.bar(cx))
            .children(self.dialog(cx))
    }
}

fn action(id: &'static str, picture: Option<&str>, label: &'static str) -> Stateful<Div> {
    let picture = picture.map(|name| icon(name, px(16.0), theme::text()));

    crate::parts::button(id, label)
        .h(px(28.0))
        .px(px(8.0))
        .gap(px(8.0))
        .font_weight(FontWeight::SEMIBOLD)
        .children(picture)
        .child(label)
}

pub(crate) fn size_text(bytes: u64) -> String {
    format!("{} {}", bytes.div_ceil(BYTES_PER_MEGABYTE), tr("MB", "МБ"))
}

fn copy_text(copied: usize, failure: Option<&CopyError>) -> String {
    let count = match Language::current() {
        Language::English if copied == 1 => "1 file copied".to_owned(),
        Language::English => format!("{copied} files copied"),
        Language::Russian => format!("Скопировано файлов: {copied}"),
    };
    let problem = match failure {
        None => return count,
        Some(CopyError::Cancelled) => tr("Copying cancelled", "Копирование отменено"),
        Some(CopyError::MissingSource) => tr(
            "A file is missing. Put it back into the project folder",
            "Одного из файлов нет. Верните его в папку проекта",
        ),
        Some(CopyError::DiskFull) => tr(
            "The disk is full. Free some space or choose another disk",
            "Диск заполнен. Освободите место или выберите другой диск",
        ),
        Some(CopyError::NoAccess) => tr(
            "No access to the file or folder. Choose another folder",
            "Нет доступа к файлу или папке. Выберите другую папку",
        ),
        Some(CopyError::Outside | CopyError::Io(_)) => tr(
            "Could not copy a file. Try another folder",
            "Не удалось скопировать файл. Выберите другую папку",
        ),
    };

    if copied == 0 {
        problem.to_owned()
    } else {
        format!("{problem}. {count}")
    }
}
