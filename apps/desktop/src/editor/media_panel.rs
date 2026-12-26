use std::collections::HashSet;

use editor_core::{Media, MediaId};
use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Entity, InteractiveElement, IntoElement,
    KeyboardButton, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription,
    WeakEntity, Window, div, prelude::*, px,
};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};

use super::EditorView;
use super::create_tab::{CreateTab, Section};
use super::dragged::{DragGhost, DraggedMedia};
use super::panel::panel_header;
use crate::files;
use crate::language::tr;
use crate::library::LibraryView;
use crate::parts::{
    Segmented, TILE_HEIGHT, TILE_WIDTH, button, icon, media_tile_content, plain_button,
};
use crate::session::Session;
use crate::theme;

const PROJECT_TAB: usize = 0;
const LIBRARY_TAB: usize = 1;
const CREATE_TAB: usize = 2;

pub struct MediaPanel {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    library: Option<Entity<LibraryView>>,
    shown: usize,
    create: Option<Entity<CreateTab>>,
    saved: HashSet<MediaId>,
    selected: Option<MediaId>,
    _session_changed: Subscription,
}

impl MediaPanel {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            editor,
            library: None,
            shown: PROJECT_TAB,
            create: None,
            saved: HashSet::new(),
            selected: None,
        }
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

    fn save_to_library(&mut self, media: &Media, cx: &mut Context<Self>) {
        let Some(path) = self.session.read(cx).media_file(media) else {
            return;
        };
        let media_id = media.media_id;
        let name = media.name.clone();
        if !self.saved.insert(media_id) {
            return;
        }
        cx.notify();

        cx.spawn(async move |panel, cx| {
            let saved = cx
                .background_spawn(async move { files::save_to_library(&path, name, false) })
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

    /// After the selected clip, or at the end.
    fn insert(&mut self, media: &Media, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            let index = session
                .selected_clip()
                .map_or(session.video().clips.len(), |placed| placed.index + 1);
            session.add_to_timeline(media, index, window, cx);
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
        let dragged = DraggedMedia(media.clone());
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
            .context_menu(move |menu, _, _| {
                let (panel, inserted) = (panel.clone(), inserted.clone());
                let name = tr("Add to the timeline", "Добавить на таймлайн");
                menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                    let _ = panel.update(cx, |panel, cx| panel.insert(&inserted, window, cx));
                }))
            })
            .into_any_element()
    }

    fn project_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let project = self.session.read(cx).project().clone();
        let tiles: Vec<AnyElement> = project
            .media
            .iter()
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
            .text_size(px(12.0))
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
            .child(
                div()
                    .px(px(20.0))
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
                    .px(px(20.0))
                    .flex_none()
                    .child(tabs),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
