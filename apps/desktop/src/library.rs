use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use editor_core::MediaKind;
use editor_library::{Filter, Item, Library, LibraryError, LibraryId, Origin, source_host};
use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyboardButton, ListAlignment, ListState, ObjectFit,
    ParentElement, Render, RenderImage, SharedString, Stateful, StatefulInteractiveElement, Styled,
    StyledImage, Subscription, Task, Window, div, img, list, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

use crate::editor::{DragGhost, Dragged, LibraryFile};
use crate::files;
use crate::language::tr;
use crate::parts::{
    TILE_HEIGHT, TILE_WIDTH, button, clock_text, field_ring, icon, length_badge, opener,
    plain_button, primary_button, quiet_button,
};
use crate::playback::Listening;
use crate::session::{Session, refused_text};
use crate::theme;

// shortcut: one query returns at most this many, page the query when a library outgrows it.
const MAX_ITEMS: u32 = 5_000;
const MAX_THUMBNAILS: usize = 300;
const MIN_THUMBNAIL_HEIGHT: u32 = 192;
const MAX_THUMBNAIL_HEIGHT: u32 = 448;
const TILE_ROW_HEIGHT: f32 = TILE_HEIGHT + 8.0;
const NAMED_ROW_HEIGHT: f32 = TILE_HEIGHT + 28.0;
const SOUND_ROW_HEIGHT: f32 = 40.0;
const OVERDRAW: f32 = 200.0;
const MICRO_DOLLARS_PER_CENT: i64 = 10_000;

const FILTERS: [Filter; 3] = [Filter::All, Filter::Created, Filter::Memes];

struct Entry {
    item: Item,
    /// `None` when the file is gone or must not be read.
    path: Option<PathBuf>,
}

enum State {
    Loading,
    Ready(Vec<Entry>),
    Failed(&'static str),
}

enum Footer {
    Actions,
    Editing,
    ConfirmDelete,
}

enum Thumbnail {
    Pending,
    Ready(Arc<RenderImage>),
    Failed,
}

#[derive(Clone, Copy)]
enum Cell {
    Item(usize),
    Add,
}

enum Row {
    Tiles(Vec<Cell>),
    Sound(usize),
}

pub struct LibraryView {
    session: Entity<Session>,
    search: Entity<InputState>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    filter: Filter,
    state: State,
    rows: Vec<Row>,
    list: ListState,
    selected: Option<LibraryId>,
    footer: Footer,
    edit_focus: FocusHandle,
    delete_focus: FocusHandle,
    cancel_focus: FocusHandle,
    /// Set when the keyboard opened the form or the question: the keys go in and come back.
    form_opener: Option<FocusHandle>,
    thumbnails: HashMap<LibraryId, Thumbnail>,
    focus: HashMap<LibraryId, (FocusHandle, Subscription)>,
    is_adding: bool,
    is_inserting: bool,
    listening: Listening,
    loading: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl LibraryView {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder(Filter::All)));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Name", "Название")));
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("What is in it, for search", "Что там, для поиска"))
        });
        let searched = cx.subscribe(&search, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.reload(cx);
            }
        });
        let named = cx.subscribe_in(&name, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.save_changes(window, cx);
            }
        });

        Self {
            session,
            search,
            name,
            description,
            filter: Filter::All,
            state: State::Loading,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            selected: None,
            footer: Footer::Actions,
            edit_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            delete_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            cancel_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            form_opener: None,
            thumbnails: HashMap::new(),
            focus: HashMap::new(),
            listening: Listening::default(),
            is_adding: false,
            is_inserting: false,
            loading: None,
            _subscriptions: [searched, named],
        }
    }

    /// A newer query replaces the running one.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter;
        let query = self.search.read(cx).value().to_string();

        self.loading = Some(cx.spawn(async move |view, cx| {
            let loaded = cx
                .background_spawn(async move { load(filter, &query) })
                .await;
            let _ = view.update(cx, |view, cx| view.show(loaded, cx));
        }));
    }

    fn show(&mut self, loaded: Result<Vec<Entry>, LibraryError>, cx: &mut Context<Self>) {
        self.state = match loaded {
            Ok(entries) => State::Ready(entries),
            Err(error) => {
                tracing::warn!(%error, "cannot read the library");
                State::Failed(match error {
                    LibraryError::Newer => tr(
                        "The library was made by a newer version of the app. Update the app to open it",
                        "Библиотека создана более новой версией приложения. Обновите приложение, чтобы открыть её",
                    ),
                    _ => tr(
                        "Could not open the library. Restart the app and try again",
                        "Не удалось открыть библиотеку. Перезапустите приложение и повторите",
                    ),
                })
            }
        };
        if self.selected_entry().is_none() {
            self.selected = None;
            self.footer = Footer::Actions;
        }
        self.lay_out(cx);
        cx.notify();
    }

    fn lay_out(&mut self, cx: &mut Context<Self>) {
        let entries = self.entries();
        let is_searching = !self.search.read(cx).value().trim().is_empty();
        let is_audio = |index: &usize| entries[*index].item.kind == MediaKind::Audio;
        let can_add = self.filter != Filter::Created && !is_searching;

        let cells: Vec<Cell> = (0..entries.len())
            .filter(|index| !is_audio(index))
            .map(Cell::Item)
            .chain(can_add.then_some(Cell::Add))
            .collect();
        let rows: Vec<Row> = cells
            .chunks(2)
            .map(|cells| Row::Tiles(cells.to_vec()))
            .chain((0..entries.len()).filter(is_audio).map(Row::Sound))
            .collect();
        self.rows = rows;

        let top = self.list.logical_scroll_top();
        self.list.reset(self.rows.len());
        self.list.scroll_to(top);
    }

    fn entries(&self) -> &[Entry] {
        match &self.state {
            State::Ready(entries) => entries,
            State::Loading | State::Failed(_) => &[],
        }
    }

    fn entry(&self, library_id: LibraryId) -> Option<&Entry> {
        self.entries()
            .iter()
            .find(|entry| entry.item.library_id == library_id)
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.entry(self.selected?)
    }

    fn select(&mut self, library_id: LibraryId, cx: &mut Context<Self>) {
        if self.selected != Some(library_id) {
            self.selected = Some(library_id);
            self.footer = Footer::Actions;
            cx.notify();
        }
    }

    fn insert(&mut self, library_id: LibraryId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(library_id) else {
            return;
        };
        let Some(path) = entry.path.clone() else {
            return;
        };
        if self.is_inserting {
            return;
        }

        let folder = self.session.read(cx).folder().to_owned();
        let project = self.session.read(cx).project().clone();
        let video_id = self.session.read(cx).video_id();
        let name = entry.item.name.clone();
        let is_meme = entry.item.is_meme;
        let is_generated = matches!(entry.item.origin, Origin::Created { .. });
        self.is_inserting = true;
        cx.notify();

        cx.spawn_in(window, async move |view, cx| {
            let copied = name.clone();
            let imported = cx
                .background_spawn(async move {
                    let taken =
                        files::take_from_library(&folder, &project, &path, copied, is_generated);
                    taken.map(|(media, _)| media)
                })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.is_inserting = false;
                view.session.update(cx, |session, cx| match imported {
                    Ok(media) => session.insert_from_library(media, is_meme, video_id, window, cx),
                    Err(_) => {
                        tracing::info!(%library_id, "cannot insert from the library");
                        session.message = Some(refused_text(&[name]));
                        cx.notify();
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_files(&mut self, cx: &mut Context<Self>) {
        if self.is_adding {
            return;
        }
        let is_meme = self.filter == Filter::Memes;

        cx.spawn(async move |view, cx| {
            let Some(files) = rfd::AsyncFileDialog::new()
                .set_title(tr("Add files", "Добавить файлы"))
                .pick_files()
                .await
            else {
                return;
            };
            let paths: Vec<PathBuf> = files.iter().map(|file| file.path().to_owned()).collect();
            let _ = view.update(cx, |view, cx| {
                view.is_adding = true;
                cx.notify();
            });

            let refused = cx
                .background_spawn(async move {
                    let mut refused = Vec::new();
                    for path in paths {
                        let name = path
                            .file_stem()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if files::save_to_library(&path, name.clone(), is_meme, false).is_err() {
                            refused.push(name);
                        }
                    }
                    refused
                })
                .await;

            let _ = view.update(cx, |view, cx| {
                view.is_adding = false;
                if !refused.is_empty() {
                    tracing::info!(count = refused.len(), "files refused by the library");
                    view.session.update(cx, |session, cx| {
                        session.message = Some(refused_text(&refused));
                        cx.notify();
                    });
                }
                view.reload(cx);
            });
        })
        .detach();
    }

    fn change(
        &mut self,
        work: impl FnOnce(&mut Library) -> Result<(), LibraryError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.footer = Footer::Actions;
        cx.notify();

        cx.spawn(async move |view, cx| {
            let changed = cx
                .background_spawn(
                    async move { work(&mut Library::open(&files::library_folder())?) },
                )
                .await;
            let _ = view.update(cx, |view, cx| {
                if let Err(error) = changed {
                    tracing::warn!(%error, "cannot change the library");
                    view.session.update(cx, |session, cx| {
                        session.message = Some(
                            tr(
                                "Could not change the library. Check the free disk space and try again",
                                "Не удалось изменить библиотеку. Проверьте место на диске и повторите",
                            )
                            .into(),
                        );
                        cx.notify();
                    });
                }
                view.reload(cx);
            });
        })
        .detach();
    }

    fn start_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let name = entry.item.name.clone();
        let description = entry.item.description.clone();
        self.form_opener = opener(window, cx);

        self.name.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        self.description
            .update(cx, |input, cx| input.set_value(description, window, cx));
        self.footer = Footer::Editing;
        cx.notify();
    }

    fn save_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let library_id = entry.item.library_id;
        let is_meme = entry.item.is_meme;
        let name = self.name.read(cx).value().trim().to_owned();
        let description = self.description.read(cx).value().to_string();
        if name.is_empty() {
            return;
        }

        self.leave_form(window, cx);
        self.change(
            move |library| library.update(library_id, &name, &description, is_meme),
            cx,
        );
    }

    fn toggle_meme(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let item = entry.item.clone();

        self.change(
            move |library| {
                library.update(
                    item.library_id,
                    &item.name,
                    &item.description,
                    !item.is_meme,
                )
            },
            cx,
        );
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        if let Some(library_id) = self.selected {
            self.change(move |library| library.remove(library_id), cx);
        }
    }

    fn thumbnail(&mut self, entry: usize, cx: &mut Context<Self>) -> Option<&Thumbnail> {
        let entry = &self.entries()[entry];
        let library_id = entry.item.library_id;
        let path = entry.path.clone()?;
        // A tall picture is cut at the sides, so it needs more height to stay sharp.
        let height = (2 * TILE_WIDTH as u32)
            .saturating_mul(entry.item.height)
            .checked_div(entry.item.width)
            .unwrap_or(0)
            .clamp(MIN_THUMBNAIL_HEIGHT, MAX_THUMBNAIL_HEIGHT);

        if !self.thumbnails.contains_key(&library_id) {
            if self.thumbnails.len() >= MAX_THUMBNAILS {
                for (_, thumbnail) in self.thumbnails.drain() {
                    if let Thumbnail::Ready(picture) = thumbnail {
                        cx.drop_image(picture, None);
                    }
                }
            }
            self.thumbnails.insert(library_id, Thumbnail::Pending);
            cx.spawn(async move |view, cx| {
                let picture = cx
                    .background_spawn(async move { files::picture(&path, 0, height) })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    let thumbnail = picture.map_or(Thumbnail::Failed, Thumbnail::Ready);
                    view.thumbnails.insert(library_id, thumbnail);
                    cx.notify();
                });
            })
            .detach();
        }

        self.thumbnails.get(&library_id)
    }

    fn choice(
        &mut self,
        library_id: LibraryId,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let thumbnail = match self.thumbnails.get(&library_id) {
            Some(Thumbnail::Ready(picture)) => Some(picture.clone()),
            _ => None,
        };
        let dragged = self.entry(library_id).and_then(|entry| {
            let file = LibraryFile {
                path: entry.path.clone()?,
                name: entry.item.name.clone(),
                is_generated: matches!(entry.item.origin, Origin::Created { .. }),
                is_meme: entry.item.is_meme,
                kind: entry.item.kind,
                micros: entry.item.duration_micros,
                size: (entry.item.width, entry.item.height),
                thumbnail,
            };
            Some((SharedString::from(file.name.clone()), Dragged::File(file)))
        });

        let (focus, _) = self.focus.entry(library_id).or_insert_with(|| {
            let focus = cx.focus_handle().tab_index(0).tab_stop(true);
            let focused = cx.on_focus(&focus, window, move |view, _, cx| {
                view.select(library_id, cx);
            });
            (focus, focused)
        });

        plain_button(gpui::SharedString::from(library_id.to_string()), label)
            .track_focus(focus)
            .when_some(dragged, |tile, (name, dragged)| {
                tile.on_drag(dragged, move |_, grabbed, _, cx| {
                    cx.new(|_| DragGhost(name.clone(), grabbed))
                })
            })
            .aria_selected(self.selected == Some(library_id))
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                view.select(library_id, cx);
                let is_enter = matches!(
                    event,
                    ClickEvent::Keyboard(key) if key.button == KeyboardButton::Enter
                );
                if is_enter || event.click_count() == 2 {
                    view.insert(library_id, window, cx);
                }
            }))
    }

    fn tile(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let item = self.entries()[index].item.clone();
        let is_missing = self.entries()[index].path.is_none();
        let is_selected = self.selected == Some(item.library_id);
        let is_named = self.filter == Filter::Memes;

        let thumbnail = self.thumbnail(index, cx);
        let is_broken = is_missing || matches!(thumbnail, Some(Thumbnail::Failed));
        let picture = match thumbnail {
            Some(Thumbnail::Ready(picture)) => Some(picture.clone()),
            _ => None,
        };

        let frame = div()
            .relative()
            .w(px(TILE_WIDTH))
            .h(px(TILE_HEIGHT))
            .rounded(px(8.0))
            .overflow_hidden()
            .bg(theme::raised())
            .children(picture.map(|picture| {
                img(picture)
                    .size_full()
                    .rounded(px(8.0))
                    .object_fit(ObjectFit::Cover)
            }))
            .when(is_broken, |frame| {
                frame.child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(theme::muted())
                        .child(icon("warning", px(20.0), theme::muted()))
                        .child(tr("File is missing", "Файл пропал")),
                )
            })
            .when(item.kind == MediaKind::Video && !is_broken, |frame| {
                frame.child(length_badge(item.duration_micros))
            })
            .when(is_selected, |frame| {
                frame.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(8.0))
                        .border(px(1.5))
                        .border_color(theme::white()),
                )
            });

        self.choice(item.library_id, item.name.clone(), window, cx)
            .w(px(TILE_WIDTH))
            .flex_col()
            .items_start()
            .hover(|style| style.opacity(0.9))
            .child(frame)
            .when(is_named, |tile| {
                tile.child(
                    div()
                        .mt(px(4.0))
                        .w_full()
                        .truncate()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(if is_selected {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .child(item.name),
                )
            })
            .into_any_element()
    }

    fn add_tile(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = if self.is_adding {
            tr("Copying…", "Копируется…")
        } else {
            tr("Add files", "Добавить файлы")
        };

        plain_button("add-to-library", label)
            .w(px(TILE_WIDTH))
            .h(px(TILE_HEIGHT))
            .flex_col()
            .justify_center()
            .gap(px(8.0))
            .bg(theme::raised())
            .hover(|style| style.bg(theme::track()))
            .text_size(px(11.0))
            .line_height(px(16.0))
            .on_click(cx.listener(|view, _, _, cx| view.choose_files(cx)))
            .child(icon("plus", px(20.0), theme::text()))
            .child(label)
            .into_any_element()
    }

    fn sound(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let entry = &self.entries()[index];
        let is_missing = entry.path.is_none();
        let item = entry.item.clone();
        let is_selected = self.selected == Some(item.library_id);
        let mark = if is_missing { "warning" } else { "sound" };
        let micros = item.duration_micros;
        let play = entry.path.clone().map(|path| {
            let is_playing = self.listening.is_playing(&path);
            let label = if is_playing {
                tr("Stop", "Остановить")
            } else {
                tr("Play", "Слушать")
            };
            button(("play-sound", index), format!("{label}: {}", item.name))
                .size(px(24.0))
                .justify_center()
                .child(icon(
                    if is_playing { "pause" } else { "play" },
                    px(16.0),
                    theme::text(),
                ))
                .on_click(cx.listener(move |view, _, _, cx| {
                    // The row under the button only selects.
                    cx.stop_propagation();
                    view.listening.toggle(
                        path.clone(),
                        micros,
                        |view: &mut Self| &mut view.listening,
                        cx,
                    );
                }))
        });

        self.choice(item.library_id, item.name.clone(), window, cx)
            .w_full()
            .h(px(SOUND_ROW_HEIGHT))
            .pl(px(8.0))
            .pr(px(12.0))
            .gap(px(12.0))
            .hover(|style| style.bg(theme::raised()))
            .when(is_selected, |row| row.bg(theme::raised()))
            .child(icon(mark, px(16.0), theme::muted()))
            .child(div().flex_1().min_w_0().truncate().child(item.name))
            .children(play)
            .child(
                div()
                    .text_size(px(11.0))
                    .line_height(px(16.0))
                    .text_color(theme::muted())
                    .child(clock_text(item.duration_micros / 1_000_000)),
            )
            .into_any_element()
    }

    fn row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match &self.rows[index] {
            Row::Tiles(cells) => {
                let height = self.row_height(&self.rows[index]);
                let tiles: Vec<AnyElement> = cells
                    .clone()
                    .into_iter()
                    .map(|cell| match cell {
                        Cell::Item(entry) => self.tile(entry, window, cx),
                        Cell::Add => self.add_tile(cx),
                    })
                    .collect();

                div()
                    .h(px(height))
                    .px(px(20.0))
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .children(tiles)
                    .into_any_element()
            }
            Row::Sound(entry) => {
                let entry = *entry;
                div()
                    .px(px(8.0))
                    .child(self.sound(entry, window, cx))
                    .into_any_element()
            }
        }
    }

    fn row_height(&self, row: &Row) -> f32 {
        match row {
            Row::Tiles(_) if self.filter == Filter::Memes => NAMED_ROW_HEIGHT,
            Row::Tiles(_) => TILE_ROW_HEIGHT,
            Row::Sound(_) => SOUND_ROW_HEIGHT,
        }
    }

    fn search_field(&self) -> Div {
        input_box()
            .child(icon("search", px(16.0), theme::muted()))
            .child(Input::new(&self.search).appearance(false).px_0())
            .child(field_ring(&self.search, 12.0))
    }

    fn filters(&self, cx: &mut Context<Self>) -> Div {
        let labels = [
            tr("All", "Всё"),
            tr("Created", "Созданное"),
            tr("Memes", "Мемы"),
        ];
        let options =
            FILTERS
                .into_iter()
                .zip(labels)
                .enumerate()
                .map(|(index, (filter, label))| {
                    let is_current = filter == self.filter;

                    plain_button(("library-filter", index), label)
                        .aria_selected(is_current)
                        .h(px(24.0))
                        .hover(|style| style.opacity(0.8))
                        .text_color(if is_current {
                            theme::text()
                        } else {
                            theme::muted()
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.search.update(cx, |search, cx| {
                                search.set_placeholder(search_placeholder(filter), window, cx);
                            });
                            view.filter = filter;
                            view.list.reset(0);
                            view.reload(cx);
                        }))
                        .child(label)
                });

        div().flex().gap(px(16.0)).children(options)
    }

    fn content(&self, cx: &mut Context<Self>) -> Div {
        let entries = match &self.state {
            State::Loading => return note(tr("Loading…", "Загрузка…")),
            State::Failed(message) => {
                let retry = quiet_button("retry-library", tr("Try again", "Повторить"))
                    .text_color(theme::text())
                    .on_click(cx.listener(|view, _, _, cx| view.reload(cx)));
                return note(message).child(div().flex().child(retry));
            }
            State::Ready(entries) => entries,
        };

        let is_searching = !self.search.read(cx).value().trim().is_empty();
        if entries.is_empty() && !is_searching && self.filter == Filter::All {
            let add = primary_button(
                "add-to-library",
                if self.is_adding {
                    tr("Copying…", "Копируется…")
                } else {
                    tr("Add files", "Добавить файлы")
                },
            )
            .on_click(cx.listener(|view, _, _, cx| view.choose_files(cx)));
            return note(tr(
                "Keep videos, pictures, sounds and memes here to use them in any project",
                "Храните здесь видео, картинки, звуки и мемы, чтобы брать их в любой проект",
            ))
            .child(div().flex().child(add));
        }

        let hint = entries.is_empty().then(|| match self.filter {
            _ if is_searching => tr("Nothing found", "Ничего не нашлось"),
            Filter::Created => tr("Nothing created yet", "Созданного пока нет"),
            Filter::Memes => tr("No memes yet", "Мемов пока нет"),
            Filter::All => "",
        });
        let height: f32 = self.rows.iter().map(|row| self.row_height(row)).sum();
        let rows = list(
            self.list.clone(),
            cx.processor(|view, index, window, cx| view.row(index, window, cx)),
        )
        .size_full();

        // It only shrinks, so the footer of a short list sits right under it.
        div()
            .min_h_0()
            .flex()
            .flex_col()
            .children(hint.map(|hint| note(hint).pb(px(12.0))))
            .child(div().h(px(height)).min_h_0().child(rows))
    }

    fn footer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let entry = self.selected_entry()?;
        let item = &entry.item;
        let footer = div()
            .flex_none()
            .px(px(20.0))
            .pt(px(8.0))
            .pb(px(16.0))
            .flex()
            .flex_col()
            .gap(px(8.0));

        Some(match self.footer {
            Footer::Actions => {
                let library_id = item.library_id;
                let is_missing = entry.path.is_none();
                let source = if is_missing {
                    tr(
                        "The file is missing from the library. Delete this entry and save the file again",
                        "Файла нет в библиотеке. Удалите эту запись и сохраните файл заново",
                    )
                    .into()
                } else {
                    source_text(&item.origin)
                };
                let label = if self.is_inserting {
                    tr("Copying…", "Копируется…")
                } else {
                    tr("Insert", "Вставить")
                };
                let insert = primary_button("insert", label)
                    .when(is_missing, |button| button.opacity(0.4))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.insert(library_id, window, cx);
                    }));

                let edit = quiet_button("edit-item", tr("Edit", "Изменить"))
                    .track_focus(&self.edit_focus)
                    .on_click(cx.listener(|view, _, window, cx| view.start_editing(window, cx)));
                let meme = quiet_button(
                    "toggle-meme",
                    if item.is_meme {
                        tr("Not a meme", "Не мем")
                    } else {
                        tr("Mark as meme", "В мемы")
                    },
                )
                .on_click(cx.listener(|view, _, _, cx| view.toggle_meme(cx)));
                let delete = quiet_button("delete-item", tr("Delete", "Удалить"))
                    .track_focus(&self.delete_focus)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.form_opener = opener(window, cx);
                        if view.form_opener.is_some() {
                            window.focus(&view.cancel_focus, cx);
                        }
                        view.footer = Footer::ConfirmDelete;
                        cx.notify();
                    }));

                let description = (!item.description.is_empty()).then(|| {
                    div()
                        .line_clamp(3)
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .child(item.description.clone())
                });

                footer
                    .children(description)
                    .child(
                        div()
                            .text_size(px(11.0))
                            .line_height(px(16.0))
                            .text_color(theme::muted())
                            .child(source),
                    )
                    .children(model_page(&item.origin))
                    .child(insert)
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(edit)
                            .child(meme)
                            .child(delete),
                    )
            }
            Footer::Editing => {
                let save = primary_button("save-item", tr("Save", "Сохранить"))
                    .on_click(cx.listener(|view, _, window, cx| view.save_changes(window, cx)));

                footer
                    .child(
                        input_box()
                            .child(Input::new(&self.name).appearance(false).px_0())
                            .child(field_ring(&self.name, 12.0)),
                    )
                    .child(
                        input_box()
                            .child(Input::new(&self.description).appearance(false).px_0())
                            .child(field_ring(&self.description, 12.0)),
                    )
                    .child(save)
                    .child(self.cancel(cx))
            }
            Footer::ConfirmDelete => {
                let delete = primary_button("confirm-delete", tr("Delete", "Удалить"))
                    .on_click(cx.listener(|view, _, _, cx| view.remove(cx)));

                footer
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr("Delete from the library?", "Удалить из библиотеки?")),
                    )
                    .child(div().text_color(theme::muted()).child(tr(
                        "Projects keep their copies.",
                        "В проектах копии останутся.",
                    )))
                    .child(delete)
                    .child(self.cancel(cx))
            }
        })
    }

    fn leave_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(opener) = self.form_opener.take() {
            window.focus(&opener, cx);
        }
    }

    fn cancel(&self, cx: &mut Context<Self>) -> Div {
        let cancel = quiet_button("cancel-change", tr("Cancel", "Отмена"))
            .track_focus(&self.cancel_focus)
            .on_click(cx.listener(|view, _, window, cx| {
                view.leave_form(window, cx);
                view.footer = Footer::Actions;
                cx.notify();
            }));

        div().flex().justify_center().child(cancel)
    }
}

impl Render for LibraryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_none().px(px(20.0)).child(self.search_field()))
            .child(
                div()
                    .flex_none()
                    .px(px(20.0))
                    .pt(px(8.0))
                    .pb(px(8.0))
                    .child(self.filters(cx)),
            )
            .child(self.content(cx))
            .children(self.footer(cx))
    }
}

fn load(filter: Filter, query: &str) -> Result<Vec<Entry>, LibraryError> {
    let library = Library::open(&files::library_folder())?;
    let entries = library
        .list(filter, query, MAX_ITEMS)?
        .into_iter()
        .map(|item| {
            let path = library.path_of(&item).ok().filter(|path| path.is_file());
            Entry { item, path }
        })
        .collect();

    Ok(entries)
}

fn search_placeholder(filter: Filter) -> &'static str {
    match filter {
        Filter::Memes => tr("Find a meme", "Найти мем"),
        Filter::All | Filter::Created => tr("Search the library", "Найти в библиотеке"),
    }
}

fn input_box() -> Div {
    div()
        .h(px(28.0))
        .flex_none()
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .rounded(px(12.0))
        .bg(theme::raised())
        .relative()
}

fn note(text: &'static str) -> Div {
    div()
        .px(px(20.0))
        .pt(px(16.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(16.0))
        .text_center()
        .text_color(theme::muted())
        .child(text)
}

/// The terms of a created file are on the page of its model.
fn model_page(origin: &Origin) -> Option<impl IntoElement + use<>> {
    let Origin::Created { model, .. } = origin else {
        return None;
    };
    if model.is_empty() {
        return None;
    }
    let address = format!("https://openrouter.ai/{model}");
    let label = tr("Model page and terms", "Страница модели и условия");

    Some(
        quiet_button("model-page", label)
            .on_click(move |_, _, cx: &mut gpui::App| cx.open_url(&address)),
    )
}

fn source_text(origin: &Origin) -> String {
    match origin {
        Origin::Own => tr(
            "Your file. The rights are yours to check",
            "Свой файл. Права проверяете вы",
        )
        .into(),
        Origin::Created { model, .. } if model.is_empty() => tr("Made by AI", "Создано ИИ").into(),
        // No price is known: a zero would read as free.
        Origin::Created {
            model,
            cost_micro_dollars: 0,
            ..
        } => model.clone(),
        Origin::Created {
            model,
            cost_micro_dollars,
            ..
        } => {
            let cents = cost_micro_dollars / MICRO_DOLLARS_PER_CENT;
            format!("{model}, ${}.{:02}", cents / 100, cents % 100)
        }
        Origin::Found {
            source_url,
            author,
            license,
        } => {
            let rights = if license.is_empty() {
                tr("rights unknown", "права неизвестны")
            } else {
                license
            };
            let site = source_host(source_url).unwrap_or(tr("Found online", "Из сети"));
            [site, author, rights]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        }
    }
}
