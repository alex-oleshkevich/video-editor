use std::ops::Range;
use std::path::PathBuf;

use editor_core::{Media, MediaKind};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, Render, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, WeakEntity, Window, div, img, prelude::*, px, uniform_list,
};

use super::{CloseTop, EditorView, KEY_CONTEXT, TITLE_HEIGHT};
use crate::files::{self, RenderedFile};
use crate::language::{Language, tr};
use crate::parts::{
    Segmented, TILE_HEIGHT, TILE_WIDTH, icon_button, media_tile_content, primary_button,
    quiet_button, raised_button,
};
use crate::projects::{day_text, plural};
use crate::session::Session;
use crate::theme;

const TABS_WIDTH: f32 = 372.0;
const NAME_WIDTH: f32 = 320.0;
const COLUMN_WIDTH: f32 = 664.0;
const TILES_PER_ROW: usize = 5;
const TILE_ROW_HEIGHT: f32 = 136.0;
const RENDER_ROW_HEIGHT: f32 = 161.0;
const COVER_WIDTH: f32 = 72.0;
const COVER_HEIGHT: f32 = 128.0;
const BYTES_PER_MEGABYTE: u64 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Sources,
    Finished,
}

const TABS: [Tab; 2] = [Tab::Sources, Tab::Finished];

pub struct ProjectFiles {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    focus: FocusHandle,
    tab: Tab,
    /// `None` while the folder is being read.
    renders: Option<Vec<RenderedFile>>,
    _session_changed: Subscription,
    edit_unavailable: bool,
}

impl ProjectFiles {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let folder = session.read(cx).folder().to_owned();
        cx.spawn(async move |view, cx| {
            let renders = cx
                .background_spawn(async move { files::list_renders(&folder) })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.renders = Some(renders);
                cx.notify();
            });
        })
        .detach();

        Self {
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            editor,
            focus,
            tab: Tab::Sources,
            renders: None,
            edit_unavailable: false,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.clone();
        window.defer(cx, move |window, cx| {
            let _ = editor.update(cx, |editor, cx| editor.close_files(window, cx));
        });
    }

    fn open_version(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let folder = session.read(cx).folder().to_owned();
        cx.spawn_in(window, async move |view, cx| {
            let edit = cx
                .background_spawn(async move { files::render_edit(&folder, &path) })
                .await;
            let _ = view.update_in(cx, |view, window, cx| {
                if let Some(edit) = edit {
                    if session.update(cx, |session, cx| {
                        session.open_render_edit(&edit, window, cx)
                    }) {
                        view.close(window, cx);
                    }
                } else {
                    view.edit_unavailable = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.session.read(cx).project().name.clone();
        let back = icon_button(
            "back",
            "back",
            tr("Back to the editor", "Назад в редактор"),
            theme::text(),
        )
        .on_click(cx.listener(|view, _, window, cx| view.close(window, cx)));

        let view = cx.weak_entity();
        let tabs = Segmented::new(
            "file-tabs",
            [
                tr("Sources", "Исходники"),
                tr("Finished videos", "Готовые видео"),
            ],
            self.tab as usize,
            move |index, _, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.tab = TABS[index];
                    cx.notify();
                });
            },
        );

        div()
            .relative()
            .h(TITLE_HEIGHT)
            .flex_none()
            .pl(px(11.0))
            .flex()
            .items_center()
            .gap(px(1.0))
            .child(back)
            .child(
                div()
                    .max_w(px(NAME_WIDTH))
                    .truncate()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(name),
            )
            .child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(div().w(px(TABS_WIDTH)).child(tabs)),
            )
    }

    fn sources(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self
            .session
            .read(cx)
            .project()
            .media
            .iter()
            .filter(|media| !media.is_sticker_canvas())
            .count();
        if count == 0 {
            let add_files = primary_button("add-files", tr("Add files", "Добавить файлы"))
                .on_click(cx.listener(|view, _, window, cx| {
                    window.focus(&view.focus, cx);
                    let _ = view
                        .editor
                        .update(cx, |editor, cx| editor.choose_files(window, cx));
                }));
            return empty_state(tr("No files yet", "Файлов пока нет"))
                .child(add_files)
                .into_any_element();
        }

        uniform_list(
            "sources",
            count.div_ceil(TILES_PER_ROW),
            cx.processor(|view, range: Range<usize>, _, cx| {
                let session = view.session.read(cx);
                let media = &session.project().media;
                range
                    .map(|row| {
                        let tiles = media
                            .iter()
                            .filter(|media| !media.is_sticker_canvas())
                            .skip(row * TILES_PER_ROW)
                            .take(TILES_PER_ROW)
                            .map(|media| source_tile(media, session));
                        let row = column_row(TILE_ROW_HEIGHT).items_start().gap(px(8.0));
                        centered(row.children(tiles))
                    })
                    .collect()
            }),
        )
        .size_full()
        .into_any_element()
    }

    fn finished(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(renders) = &self.renders else {
            return empty_state(tr("Loading…", "Загрузка…")).into_any_element();
        };
        if renders.is_empty() {
            return empty_state(tr(
                "No finished videos yet. Export one and it shows up here",
                "Готовых видео пока нет. Сделайте экспорт, и он появится здесь",
            ))
            .into_any_element();
        }

        uniform_list(
            "renders",
            renders.len(),
            cx.processor(|view, range: Range<usize>, _, cx| {
                let renders = view.renders.as_deref().unwrap_or_default();
                range
                    .map(|index| {
                        let is_last = index + 1 == renders.len();
                        let render = &renders[index];
                        let mut row = render_row(index, render, is_last);
                        if render.has_edit {
                            let path = render.path.clone();
                            row = row.child(
                                raised_button(
                                    ("open-version", index),
                                    tr("Open this version", "Открыть эту версию"),
                                )
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.open_version(path.clone(), window, cx);
                                    },
                                )),
                            );
                        }
                        centered(row)
                    })
                    .collect()
            }),
        )
        .size_full()
        .into_any_element()
    }
}

impl Render for ProjectFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.tab {
            Tab::Sources => div().size_full().pt(px(28.0)).child(self.sources(cx)),
            Tab::Finished => div().size_full().pt(px(12.0)).child(self.finished(cx)),
        };

        div()
            .id("project-files")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|view, _: &CloseTop, window, cx| view.close(window, cx)))
            .child(self.title_bar(cx))
            .when(self.edit_unavailable, |view| {
                view.child(centered(
                    div().child(tr("This edit is unavailable", "Этот монтаж недоступен")),
                ))
            })
            .child(div().flex_1().min_h_0().child(content))
    }
}

fn empty_state(text: &'static str) -> gpui::Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(16.0))
        .text_size(px(15.0))
        .text_color(theme::muted())
        .child(text)
}

fn column_row(height: f32) -> gpui::Div {
    div().w(px(COLUMN_WIDTH)).h(px(height)).flex()
}

fn centered(row: gpui::Div) -> gpui::Div {
    div().w_full().flex().justify_center().child(row)
}

fn source_tile(media: &Media, session: &Session) -> impl IntoElement {
    let picture = session
        .filmstrip(media.media_id)
        .and_then(|strip| strip.at(0))
        .cloned();

    div()
        .w(px(TILE_WIDTH))
        .flex_none()
        .child(
            div()
                .relative()
                .w_full()
                .h(px(TILE_HEIGHT))
                .rounded(px(8.0))
                .overflow_hidden()
                .bg(theme::raised())
                .children(media_tile_content(media, picture)),
        )
        .when(media.kind != MediaKind::Audio, |tile| {
            tile.child(
                div()
                    .mt(px(4.0))
                    .truncate()
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(theme::muted())
                    .child(media.name.clone()),
            )
        })
}

fn render_row(index: usize, render: &RenderedFile, is_last: bool) -> gpui::Div {
    let path = render.path.clone();
    let details = format!(
        "{}, {} {}",
        length_text(render.seconds),
        render.bytes.div_ceil(BYTES_PER_MEGABYTE),
        tr("MB", "МБ"),
    );

    column_row(RENDER_ROW_HEIGHT)
        .items_center()
        .gap(px(16.0))
        .when(!is_last, |row| row.border_b_1().border_color(theme::line()))
        .child(
            div()
                .w(px(COVER_WIDTH))
                .h(px(COVER_HEIGHT))
                .flex_none()
                .rounded(px(8.0))
                .overflow_hidden()
                .bg(theme::raised())
                .children(render.cover.clone().map(|cover| {
                    img(cover)
                        .size_full()
                        .rounded(px(8.0))
                        .object_fit(ObjectFit::Cover)
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(render.name.clone()),
                )
                .child(
                    div()
                        .mt(px(4.0))
                        .text_color(theme::muted())
                        .child(day_text(render.changed_at))
                        .child(details),
                ),
        )
        .child(
            quiet_button(
                ("show-in-folder", index),
                tr("Show in folder", "Показать в папке"),
            )
            .mx_0()
            .px(px(8.0))
            .on_click(move |_, _, cx| cx.reveal_path(&path)),
        )
}

fn length_text(seconds: i64) -> String {
    let count = seconds.unsigned_abs();
    match Language::current() {
        Language::English if count == 1 => "1 second".into(),
        Language::English => format!("{count} seconds"),
        Language::Russian => format!(
            "{count} {}",
            plural(count, ["секунда", "секунды", "секунд"])
        ),
    }
}
