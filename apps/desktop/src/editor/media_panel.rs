use std::collections::HashSet;
use std::mem;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use editor_core::{Media, MediaId, MediaKind, Operation, can_replace_source};
use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Entity, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, KeyboardButton, ObjectFit, ParentElement, Render,
    ScrollHandle, StatefulInteractiveElement, Styled, StyledImage, StyledText, Subscription, Task,
    WeakEntity, Window, div, img, prelude::*, px, uniform_list,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};

use super::create_tab::{CreateTab, Section};
use super::dragged::{DragGhost, DraggedMedia};
use super::media_match::{self, Moment};
use super::panel::panel_header;
use super::scene_dialog;
use super::{EditorView, PlaceOverVideo, ReplaceSource};
use crate::files;
use crate::language::tr;
use crate::library::LibraryView;
use crate::parts::{
    Segmented, TILE_HEIGHT, TILE_WIDTH, button, clock_text, icon, media_tile_content, plain_button,
    search_field,
};
use crate::session::Session;
use crate::theme;

const PROJECT_TAB: usize = 0;
const LIBRARY_TAB: usize = 1;
const CREATE_TAB: usize = 2;
const SEARCH_WIDTH: f32 = 260.0;
const RESULT_HEIGHT: f32 = 44.0;
const RESULT_PICTURE_WIDTH: f32 = 48.0;
const RESULT_PICTURE_HEIGHT: f32 = 28.0;
const RESULT_ADD_WIDTH: f32 = 28.0;
const PREVIEW_HEIGHT: u32 = 540;
const MICROS_PER_SECOND: i64 = 1_000_000;
const SEARCH_DELAY: Duration = Duration::from_millis(100);
const MAX_QUERY_CHARS: usize = 200;

pub struct MediaPanel {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    library: Option<Entity<LibraryView>>,
    shown: usize,
    create: Option<Entity<CreateTab>>,
    saved: HashSet<MediaId>,
    selected: Option<MediaId>,
    search: Entity<InputState>,
    hits: Arc<Vec<Moment>>,
    query: Option<Task<()>>,
    has_notes: bool,
    analysis_revision: usize,
    scroll: ScrollHandle,
    _search_changed: Subscription,
    _session_changed: Subscription,
}

impl MediaPanel {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("Find in footage", "Найти в кадре"))
        });
        Self {
            _search_changed: cx.subscribe(&search, |panel, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    panel.search(cx);
                }
            }),
            search,
            hits: Arc::default(),
            query: None,
            has_notes: false,
            analysis_revision: session.read(cx).analysis_revision,
            _session_changed: cx.observe_in(&session, window, |panel, session, window, cx| {
                if session.update(cx, |session, _| mem::take(&mut session.is_media_revealed)) {
                    panel.show_added(window, cx);
                }
                let revision = session.read(cx).analysis_revision;
                if panel.analysis_revision != revision {
                    panel.analysis_revision = revision;
                    panel.search(cx);
                }
                cx.notify();
            }),
            session,
            editor,
            library: None,
            shown: PROJECT_TAB,
            create: None,
            saved: HashSet::new(),
            selected: None,
            scroll: ScrollHandle::new(),
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query: String = self
            .search
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(MAX_QUERY_CHARS)
            .collect();
        let is_searching = self.query.is_some();
        self.query = None;
        if query.is_empty() || !is_searching {
            self.hits = Arc::default();
            cx.notify();
        }
        if query.is_empty() {
            return;
        }

        let session = self.session.read(cx);
        let folder = session.folder().to_owned();
        let project = session.project().clone();
        self.query = Some(cx.spawn(async move |panel, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            let (hits, has_notes) = cx
                .background_spawn(async move {
                    let media: Vec<Media> = project.listed_media().cloned().collect();
                    media_match::find(&folder, &media, &query)
                })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                panel.hits = Arc::new(hits);
                panel.has_notes = has_notes;
                panel.query = None;
                cx.notify();
            });
        }));
    }

    fn result_row(&self, index: usize, hit: &Moment, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let Some(media) = session.project().media(hit.media_id) else {
            return div().h(px(RESULT_HEIGHT)).into_any_element();
        };
        let ticks = media
            .time_base
            .micros_to_ticks(hit.start)
            .clamp(0, (media.duration - 1).max(0));
        let picture = session
            .filmstrip(hit.media_id)
            .and_then(|strip| strip.at(ticks))
            .cloned();
        let media_id = hit.media_id;
        let range = hit.start..hit.end;
        let dragged = DraggedMedia(media.clone(), Some(range.clone()));
        let seconds = hit.start / MICROS_PER_SECOND;
        let highlight = HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..HighlightStyle::default()
        };
        let text = StyledText::new(hit.text.clone())
            .with_highlights(hit.highlights().map(|range| (range, highlight)));
        div()
            .w_full()
            .h(px(RESULT_HEIGHT))
            .flex()
            .items_center()
            .child(
                button(("found-moment", index), hit.text.clone())
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .children(picture.map(|picture| {
                        img(picture)
                            .w(px(RESULT_PICTURE_WIDTH))
                            .h(px(RESULT_PICTURE_HEIGHT))
                            .flex_none()
                            .object_fit(ObjectFit::Cover)
                    }))
                    .child(clock_text(seconds))
                    .child(div().min_w_0().truncate().child(text))
                    .on_drag(dragged, |dragged, _, _, cx| {
                        cx.new(|_| DragGhost(dragged.0.name.clone().into()))
                    })
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.session.update(cx, |session, cx| {
                            session.preview_source(media_id, ticks, PREVIEW_HEIGHT, cx);
                        });
                    })),
            )
            .child(
                plain_button(
                    ("add-moment", index),
                    tr("Add to timeline", "Добавить на таймлайн"),
                )
                .w(px(RESULT_ADD_WIDTH))
                .flex_none()
                .justify_center()
                .child(icon("plus", px(16.0), theme::text()))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.session.update(cx, |session, cx| {
                        let Some(media) = session.project().media(media_id).cloned() else {
                            return;
                        };
                        session.insert_media(&media, Some(&range), window, cx);
                    });
                })),
            )
            .into_any_element()
    }

    fn results(&self, cx: &mut Context<Self>) -> AnyElement {
        let hits = self.hits.clone();
        let status = if self.query.is_some() {
            Some(tr("Searching…", "Поиск…"))
        } else if hits.is_empty() {
            Some(tr("Nothing found", "Ничего не найдено"))
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .px(px(16.0))
            .children(status)
            .when(
                self.session.read(cx).has_speech_model == Some(false),
                |panel| {
                    panel.child(tr(
                        "Install a model from Captions to recognize new speech.",
                        "Установите модель в разделе «Субтитры» для распознавания новой речи.",
                    ))
                },
            )
            .when(!self.has_notes, |panel| {
                panel.child(tr(
                    "For picture matches, ask the agent to describe scenes (paid).",
                    "Для поиска по кадрам попросите агента описать сцены (платно).",
                ))
            })
            .child(
                uniform_list(
                    "media-moments",
                    hits.len(),
                    cx.processor(move |panel, range: Range<usize>, _, cx| {
                        range
                            .map(|index| panel.result_row(index, &hits[index], cx))
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0(),
            )
            .into_any_element()
    }

    fn show_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = tab;
        if tab == CREATE_TAB {
            let create = self.create.get_or_insert_with(|| {
                let (session, editor) = (self.session.clone(), self.editor.clone());
                let create =
                    cx.new(|cx| CreateTab::new(Section::Media, session, editor, window, cx));
                // The panel is drawn from its cache, so a change in the tab has to reach it.
                cx.observe(&create, |_, _, cx| cx.notify()).detach();
                create
            });
            create.update(cx, |create, cx| create.shown(cx));
        }
        if tab == LIBRARY_TAB {
            let library = self.library.get_or_insert_with(|| {
                let session = self.session.clone();
                cx.new(|cx| LibraryView::new(session, window, cx))
            });
            library.update(cx, |library, cx| library.reload(cx));
        }
        cx.notify();
    }

    /// The files just added are at the end of the project's own tab.
    fn show_added(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = PROJECT_TAB;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.scroll.scroll_to_bottom();
    }

    fn save_to_library(&mut self, media: &Media, cx: &mut Context<Self>) {
        let Some(path) = self.session.read(cx).media_file(media) else {
            return;
        };
        let media_id = media.media_id;
        let name = media.name.clone();
        let is_generated = media.is_generated;
        if !self.saved.insert(media_id) {
            return;
        }
        cx.notify();

        cx.spawn(async move |panel, cx| {
            let saved = cx
                .background_spawn(async move {
                    files::save_to_library(&path, name, false, is_generated)
                })
                .await;
            if saved.is_err() {
                tracing::warn!(%media_id, "cannot save to the library");
                let _ = panel.update(cx, |panel, cx| {
                    panel.saved.remove(&media_id);
                    panel.session.update(cx, |session, cx| {
                        session.message = Some(
                            tr(
                                "Could not save to the library. Check the free disk space",
                                "Не удалось сохранить в библиотеку. Проверьте место на диске",
                            )
                            .into(),
                        );
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }

    fn insert(&mut self, media: &Media, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.insert_media(media, None, window, cx);
        });
    }

    fn tile(&self, index: usize, media: &Media, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let picture = session
            .filmstrip(media.media_id)
            .and_then(|strip| strip.at(0))
            .cloned();
        let media_id = media.media_id;
        let is_selected = self.selected == Some(media_id);
        let (clicked, added, inserted) = (media.clone(), media.clone(), media.clone());
        let dragged = DraggedMedia(media.clone(), None);
        let panel = cx.weak_entity();
        let saved = media.clone();
        let is_saved = self.saved.contains(&media.media_id);

        let tile = button(("media", index), media.name.clone())
            .relative()
            .w(px(TILE_WIDTH))
            .h(px(TILE_HEIGHT))
            .overflow_hidden()
            .bg(theme::raised())
            .aria_selected(is_selected)
            .when(media.kind != MediaKind::Audio, |tile| {
                let over = media.clone();
                tile.on_action(cx.listener(move |panel, _: &ReplaceSource, window, cx| {
                    panel.session.update(cx, |session, cx| {
                        session.replace_source(media_id, window, cx);
                    });
                }))
                .on_action(cx.listener(
                    move |panel, _: &PlaceOverVideo, window, cx| {
                        panel.session.update(cx, |session, cx| {
                            session.add_overlay(over.clone(), window, cx);
                        });
                    },
                ))
            })
            // A click only selects, so that nothing lands on the timeline by accident.
            .on_click(cx.listener(move |panel, event: &ClickEvent, window, cx| {
                panel.selected = Some(media_id);
                let is_enter = matches!(
                    event,
                    ClickEvent::Keyboard(key) if key.button == KeyboardButton::Enter
                );
                if is_enter || event.click_count() == 2 {
                    panel.insert(&clicked, window, cx);
                }
                cx.notify();
            }))
            .on_drag(dragged, |dragged, _, _, cx| {
                cx.new(|_| DragGhost(dragged.0.name.clone().into()))
            })
            .children(media_tile_content(media, picture))
            .when(is_selected, |tile| {
                tile.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(8.0))
                        .border(px(1.5))
                        .border_color(theme::white()),
                )
            });
        let insert = plain_button(
            ("insert-media", index),
            format!(
                "{}: {}",
                tr("Add to the timeline", "Добавить на таймлайн"),
                media.name
            ),
        )
        .absolute()
        .bottom(px(4.0))
        .left(px(4.0))
        .size(px(24.0))
        .justify_center()
        .bg(theme::shade())
        .hover(|style| style.bg(theme::black()))
        .when(!is_selected, |insert| {
            insert
                .opacity(0.0)
                .group_hover("media-tile", |style| style.opacity(1.0))
                .focus_visible(|style| style.opacity(1.0))
        })
        .on_click(cx.listener(move |panel, _, window, cx| {
            cx.stop_propagation();
            panel.insert(&added, window, cx);
        }))
        .child(icon("plus", px(16.0), theme::white()));

        let label = if is_saved {
            tr("Saved to the library", "Сохранено в библиотеке")
        } else {
            tr("Save to the library", "Сохранить в библиотеку")
        };
        let save = plain_button(("save-media", index), format!("{label}: {}", media.name))
            .absolute()
            .top(px(4.0))
            .right(px(4.0))
            .size(px(24.0))
            .justify_center()
            .bg(theme::shade())
            .hover(|style| style.bg(theme::black()))
            .when(!is_saved, |save| {
                save.opacity(0.0)
                    .group_hover("media-tile", |style| style.opacity(1.0))
                    .focus_visible(|style| style.opacity(1.0))
            })
            .on_click(cx.listener(move |panel, _, _, cx| {
                // The tile under the button must not add the clip to the timeline.
                cx.stop_propagation();
                panel.save_to_library(&saved, cx);
            }))
            .child(icon(
                if is_saved { "check" } else { "bookmark" },
                px(16.0),
                theme::white(),
            ));

        div()
            .group("media-tile")
            .relative()
            .child(tile)
            .child(save)
            .child(insert)
            .context_menu(move |menu, _, cx| {
                let replacement = inserted.media_id;
                let (described, described_panel) = (inserted.clone(), panel.clone());
                let is_visual = inserted.kind != MediaKind::Audio;
                let inserted_media = inserted.clone();
                let (replace_panel, remove_panel) = (panel.clone(), panel.clone());
                let (over_panel, over_media) = (panel.clone(), inserted.clone());
                let (panel, inserted) = (panel.clone(), inserted.clone());
                let name = tr("Add to the timeline", "Добавить на таймлайн");
                let menu = menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                    let _ = panel.update(cx, |panel, cx| panel.insert(&inserted, window, cx));
                }));
                let menu = if is_visual {
                    let is_empty = over_panel.upgrade().is_some_and(|panel| {
                        panel.read(cx).session.read(cx).video().duration() == 0
                    });
                    let name = tr("Over the video", "Поверх видео");
                    let item = PopupMenuItem::new(name).disabled(is_empty);
                    let menu = menu.item(item.on_click(move |_, window, cx| {
                        let _ = over_panel.update(cx, |panel, cx| {
                            panel.session.update(cx, |session, cx| {
                                session.add_overlay(over_media.clone(), window, cx);
                            });
                        });
                    }));
                    let is_too_short = replace_panel.upgrade().is_some_and(|panel| {
                        let session = panel.read(cx).session.read(cx);
                        session.selected_clip().is_some_and(|placed| {
                            !can_replace_source(session.video(), &inserted_media, placed.clip)
                        })
                    });
                    let name = if is_too_short {
                        tr(
                            "Cannot replace: shorter than the clip",
                            "Не заменить: файл короче клипа",
                        )
                    } else {
                        tr(
                            "Replace selected clip source",
                            "Заменить исходник выбранного клипа",
                        )
                    };
                    let has_no_clip = replace_panel.upgrade().is_some_and(|panel| {
                        panel.read(cx).session.read(cx).selected_clip().is_none()
                    });
                    let item = PopupMenuItem::new(name).disabled(is_too_short || has_no_clip);
                    let menu = menu.item(item.on_click(move |_, window, cx| {
                        let _ = replace_panel.update(cx, |panel, cx| {
                            panel.session.update(cx, |session, cx| {
                                session.replace_source(replacement, window, cx);
                            });
                        });
                    }));
                    let name = tr("Scene descriptions", "Описания сцен");
                    menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                        if let Some(panel) = described_panel.upgrade() {
                            let session = panel.read(cx).session.clone();
                            scene_dialog::open(session, &described, window, cx);
                        }
                    }))
                } else {
                    menu
                };
                let is_used = remove_panel.upgrade().is_some_and(|panel| {
                    let session = panel.read(cx).session.read(cx);
                    session.project().is_media_used(replacement)
                });
                let name = if is_used {
                    tr("The file is in a video", "Файл стоит в видео")
                } else {
                    tr("Remove from project", "Убрать из проекта")
                };
                let item = PopupMenuItem::new(name).disabled(is_used);
                menu.item(item.on_click(move |_, window, cx| {
                    let _ = remove_panel.update(cx, |panel, cx| {
                        panel.session.update(cx, |session, cx| {
                            let removed = Operation::SetMediaRemoved {
                                media_id: replacement,
                                is_removed: true,
                            };
                            session.apply(removed, window, cx);
                        });
                    });
                }))
            })
            .into_any_element()
    }

    fn project_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let project = self.session.read(cx).project().clone();
        let tiles: Vec<AnyElement> = project
            .listed_media()
            .enumerate()
            .map(|(index, media)| self.tile(index, media, cx))
            .collect();

        let add_files = plain_button("add-files", tr("Add files", "Добавить файлы"))
            .w(px(TILE_WIDTH))
            .h(px(TILE_HEIGHT))
            .flex_col()
            .justify_center()
            .gap(px(8.0))
            .bg(theme::raised())
            .hover(|style| style.bg(theme::track()))
            .text_size(px(11.0))
            .line_height(px(16.0))
            .on_click(cx.listener(|panel, _, window, cx| {
                let _ = panel
                    .editor
                    .update(cx, |editor, cx| editor.choose_files(window, cx));
            }))
            .child(icon("plus", px(20.0), theme::text()))
            .child(tr("Add files", "Добавить файлы"));

        div()
            .id("project-media")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .px(px(16.0))
                    .pb(px(20.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .children(tiles)
                    .child(add_files),
            )
            .into_any_element()
    }
}

impl Render for MediaPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let tabs = Segmented::new(
            "media-tabs",
            [
                tr("Project", "Проект"),
                tr("Library", "Библиотека"),
                tr("Create", "Создать"),
            ],
            self.shown,
            move |index, window, cx| {
                let _ = panel.update(cx, |panel, cx| panel.show_tab(index, window, cx));
            },
        );
        let content = match (&self.library, &self.create) {
            (Some(library), _) if self.shown == LIBRARY_TAB => library.clone().into_any_element(),
            (_, Some(create)) if self.shown == CREATE_TAB => create.clone().into_any_element(),
            _ if !self.search.read(cx).value().trim().is_empty() => self.results(cx),
            _ => self.project_tab(cx),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(panel_header(tr("Media", "Медиа"), &self.session))
            .child(
                div()
                    .mt(px(16.0))
                    .mb(px(12.0))
                    .px(px(16.0))
                    .flex_none()
                    .child(tabs),
            )
            .when(self.shown == PROJECT_TAB, |panel| {
                panel.child(
                    div()
                        .px(px(16.0))
                        .mb(px(8.0))
                        .flex()
                        .flex_col()
                        .flex_none()
                        .gap_1()
                        .text_size(px(11.0))
                        .text_color(theme::muted())
                        .child(search_field(&self.search, SEARCH_WIDTH).text_color(theme::text()))
                        .children(self.session.read(cx).analysis_progress.map(
                            |(through, total)| {
                                if through == 0 {
                                    return tr("Analyzing footage…", "Идёт разбор видео…")
                                        .to_owned();
                                }
                                let time = |micros| clock_text(micros / MICROS_PER_SECOND);
                                format!(
                                    "{} {} / {}",
                                    tr("Still listening", "Идёт распознавание"),
                                    time(through),
                                    time(total)
                                )
                            },
                        )),
                )
            })
            .child(div().flex_1().min_h_0().child(content))
    }
}
