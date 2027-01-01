use editor_core::{Operation, Video, VideoId};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ObjectFit, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription, Window, actions,
    div, img, prelude::*, px,
};
use gpui_component::WindowExt;
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};

use super::{EditorView, Overlay, TITLE_HEIGHT};
use crate::language::{Language, tr};
use crate::parts::{button, clock_text, drop_in, icon, popover_surface};
use crate::theme;

const LIST_WIDTH: f32 = 320.0;
const MAX_VIDEOS_HEIGHT: f32 = 420.0;
const COVER_WIDTH: f32 = 28.0;
const COVER_HEIGHT: f32 = 50.0;
const MICROS_PER_SECOND: i64 = 1_000_000;
const MAX_VIDEO_NAME_CHARS: usize = 80;
const LIST_CONTEXT: &str = "VideoList";
/// The list, unless a name is being typed in it.
pub const KEYS: &str = "VideoList && !Input";

actions!(
    video_list,
    [
        RenameListed,
        DuplicateListed,
        DeleteListed,
        ListedNext,
        ListedPrevious
    ]
);

pub struct Renaming {
    video_id: VideoId,
    input: Entity<InputState>,
    _typed: Subscription,
}

impl EditorView {
    pub fn toggle_videos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Videos(_))) {
            self.close_overlay(window, cx);
            return;
        }

        self.remember_opener(window, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.overlay = Some(Overlay::Videos(focus));
        cx.notify();
    }

    fn open_video(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        self.session
            .update(cx, |session, cx| session.open_video(video_id, window, cx));
    }

    pub fn rename_open_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Some(Overlay::Videos(_))) {
            self.toggle_videos(window, cx);
        }
        self.go_to_row(self.open_row(cx), window, cx);
        self.rename_video(self.session.read(cx).video_id(), window, cx);
    }

    fn open_row(&self, cx: &App) -> usize {
        let session = self.session.read(cx);
        let mut videos = session.project().videos.iter();

        videos
            .position(|video| video.video_id == session.video_id())
            .unwrap_or(0)
    }

    fn rename_video(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        let video = self.session.read(cx).project().video(video_id);
        let Some(name) = video.map(|video| video.name.clone()) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let typed = cx.subscribe_in(&input, window, |editor, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                editor.end_video_rename(window, cx);
            }
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.row_focus(video_id, cx);
        self.renaming_video = Some(Renaming {
            video_id,
            input,
            _typed: typed,
        });
        cx.notify();
    }

    pub(super) fn end_video_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming_video.take() else {
            return;
        };
        cx.notify();
        // After a click elsewhere the keys stay where the person put them.
        if renaming.input.focus_handle(cx).is_focused(window)
            && let Some((_, row)) = &self.listed_row
        {
            window.focus(row, cx);
        }
        let written = renaming.input.read(cx).value();
        let name: String = written.trim().chars().take(MAX_VIDEO_NAME_CHARS).collect();
        let video_id = renaming.video_id;
        self.session.update(cx, |session, cx| {
            let video = session.project().video(video_id);
            if name.is_empty()
                || video.is_none_or(|video| video.name == name || video.name == *written)
            {
                return;
            }
            // Opened, so that Ctrl+Z right after takes this name back and nothing else.
            if session.video_id() != video_id {
                session.open_video(video_id, window, cx);
            }
            session.apply(Operation::RenameVideo { video_id, name }, window, cx);
        });
    }

    /// Gives the row of a video a focus of its own, so that the keys can come back to it.
    fn row_focus(&mut self, video_id: VideoId, cx: &mut Context<Self>) -> FocusHandle {
        let row = cx.focus_handle().tab_stop(true);
        self.listed_row = Some((video_id, row.clone()));
        cx.notify();
        row
    }

    /// Moves the keys to the row at `index`, if the list has one.
    fn go_to_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let video = self.session.read(cx).project().videos.get(index);
        let Some(video_id) = video.map(|video| video.video_id) else {
            return;
        };
        let row = self.row_focus(video_id, cx);
        window.focus(&row, cx);
        self.videos_scroll.scroll_to_item(index);
    }

    fn duplicate_listed(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.duplicate_video(video_id, window, cx);
        });
    }

    fn ask_to_delete_video(
        &mut self,
        video_id: VideoId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.session.read(cx).project();
        let video = project.video(video_id).filter(|_| project.videos.len() > 1);
        let Some(video) = video else {
            return;
        };
        let title: SharedString = match Language::current() {
            Language::English => format!("Delete the video “{}”?", video.name),
            Language::Russian => format!("Удалить видео «{}»?", video.name),
        }
        .into();
        let session = self.session.clone();
        let editor = cx.weak_entity();
        // The question gives the focus back here.
        let row = self.row_focus(video_id, cx);
        window.focus(&row, cx);

        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (session, editor) = (session.clone(), editor.clone());
            dialog
                .confirm()
                .centered()
                .title(title.clone())
                .description(tr(
                    "It cannot be brought back. Your files and finished videos stay.",
                    "Вернуть его будет нельзя. Ваши файлы и готовые видео останутся.",
                ))
                .ok_text(tr("Delete", "Удалить"))
                .cancel_text(tr("Cancel", "Отмена"))
                .on_ok(move |_, window, cx| {
                    session.update(cx, |session, cx| session.delete_video(video_id, window, cx));
                    // The row is gone: the focus goes to the row of the video now open.
                    let open = session.read(cx).video_id();
                    let _ = editor.update(cx, |editor, _| {
                        if let Some((listed, _)) = &mut editor.listed_row {
                            *listed = open;
                        }
                    });
                    true
                })
        });
    }

    pub(super) fn video_list(&self, focus: &FocusHandle, cx: &mut Context<Self>) -> AnyElement {
        let project = self.session.read(cx).project().clone();
        let videos: Vec<AnyElement> = project
            .videos
            .iter()
            .enumerate()
            .map(|(index, video)| self.video_row(index, video, cx))
            .collect();

        let new_video = action_row("new-video", "plus", tr("New video", "Новое видео")).on_click(
            cx.listener(|editor, _, window, cx| {
                editor.close_overlay(window, cx);
                editor
                    .session
                    .update(cx, |session, cx| session.add_video(window, cx));
            }),
        );
        let files = action_row(
            "project-files",
            "folder",
            tr("Project files", "Файлы проекта"),
        )
        .on_click(cx.listener(|editor, _, window, cx| editor.show_files(window, cx)));

        let open = self.open_row(cx);
        let popover = popover_surface()
            .track_focus(focus)
            .key_context(LIST_CONTEXT)
            // From outside the rows of the videos, the keys go to the open one first.
            .on_action(cx.listener(move |editor, _: &ListedNext, window, cx| {
                editor.go_to_row(open, window, cx);
            }))
            .on_action(cx.listener(move |editor, _: &ListedPrevious, window, cx| {
                editor.go_to_row(open, window, cx);
            }))
            .absolute()
            .left(px(8.0))
            .w(px(LIST_WIDTH))
            .px(px(8.0))
            .py(px(11.0))
            .child(
                div()
                    .id("videos")
                    .max_h(px(MAX_VIDEOS_HEIGHT))
                    .overflow_y_scroll()
                    .track_scroll(&self.videos_scroll)
                    .children(videos),
            )
            .child(div().m(px(8.0)).h(px(1.0)).bg(theme::line()))
            .child(new_video)
            .child(files);
        // Behind the list and not a "click outside" of it: the menu of a row reaches past its edge.
        let around = div()
            .absolute()
            .size_full()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, event: &MouseDownEvent, window, cx| {
                    // The first click of the two was on the name in the title bar.
                    if event.click_count == 2 {
                        editor.rename_open_video(window, cx);
                    } else {
                        editor.close_overlay(window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
            );

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(around)
            .child(drop_in("videos-in", TITLE_HEIGHT, popover))
            .into_any_element()
    }

    fn video_row(&self, index: usize, video: &Video, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let video_id = video.video_id;
        let is_open = video_id == session.video_id();
        let picture = video
            .clips
            .first()
            .and_then(|clip| session.filmstrip(clip.media_id)?.at(clip.source_start))
            .cloned();
        let seconds = video.frame_rate.frames_to_micros(video.duration()) / MICROS_PER_SECOND;
        let renaming = self
            .renaming_video
            .as_ref()
            .filter(|renaming| renaming.video_id == video_id);
        let name = match renaming {
            Some(renaming) => div()
                .on_action(cx.listener(|editor, _: &Escape, window, cx| {
                    editor.end_video_rename(window, cx);
                }))
                .child(Input::new(&renaming.input)),
            None => div()
                .truncate()
                .text_size(px(12.0))
                .child(video.name.clone()),
        };
        let is_only = session.project().videos.len() == 1;
        let editor = cx.weak_entity();

        let row = button(("video", index), video.name.clone())
            .aria_selected(is_open)
            .w_full()
            .h(px(58.0))
            .px(px(8.0))
            .gap(px(12.0))
            .when(is_open, |row| row.bg(theme::raised()))
            .when_some(
                self.listed_row
                    .as_ref()
                    .filter(|(listed, _)| *listed == video_id),
                |row, (_, focus)| row.track_focus(focus),
            )
            .when(renaming.is_none(), |row| {
                row.on_click(cx.listener(move |editor, _, window, cx| {
                    editor.open_video(video_id, window, cx);
                }))
            })
            .on_action(cx.listener(move |editor, _: &ListedNext, window, cx| {
                editor.go_to_row(index + 1, window, cx);
            }))
            .on_action(cx.listener(move |editor, _: &ListedPrevious, window, cx| {
                editor.go_to_row(index.saturating_sub(1), window, cx);
            }))
            .on_action(cx.listener(move |editor, _: &RenameListed, window, cx| {
                editor.rename_video(video_id, window, cx);
            }))
            .on_action(cx.listener(move |editor, _: &DuplicateListed, window, cx| {
                editor.duplicate_listed(video_id, window, cx);
            }))
            .on_action(cx.listener(move |editor, _: &DeleteListed, window, cx| {
                editor.ask_to_delete_video(video_id, window, cx);
            }))
            .child(
                div()
                    .w(px(COVER_WIDTH))
                    .h(px(COVER_HEIGHT))
                    .flex_none()
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .bg(theme::raised())
                    .children(picture.map(|picture| {
                        img(picture)
                            .size_full()
                            .rounded(px(4.0))
                            .object_fit(ObjectFit::Cover)
                    })),
            )
            .child(
                div().flex_1().min_w_0().child(name).child(
                    div()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(theme::muted())
                        .child(clock_text(seconds)),
                ),
            )
            .when(is_open, |row| {
                row.child(icon("check", px(16.0), theme::text()))
            });

        row.context_menu(move |menu, _, _| {
            let item =
                |name: &'static str,
                 act: fn(&mut Self, VideoId, &mut Window, &mut Context<Self>)| {
                    let editor = editor.clone();
                    PopupMenuItem::new(name).on_click(move |_, window, cx| {
                        let _ = editor.update(cx, |editor, cx| act(editor, video_id, window, cx));
                    })
                };
            let delete = if is_only {
                item(
                    tr(
                        "Add another video to delete this one",
                        "Добавьте другое видео, чтобы удалить это",
                    ),
                    Self::ask_to_delete_video,
                )
                .disabled(true)
            } else {
                item(tr("Delete", "Удалить"), Self::ask_to_delete_video)
            };

            menu.item(item(tr("Rename", "Переименовать"), Self::rename_video))
                .item(item(tr("Duplicate", "Дублировать"), Self::duplicate_listed))
                .item(delete)
        })
        .into_any_element()
    }
}

fn action_row(id: &'static str, icon_name: &str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    button(id, label)
        .w_full()
        .h(px(28.0))
        .px(px(8.0))
        .gap(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .child(div().w(px(COVER_WIDTH)).flex().justify_center().child(icon(
            icon_name,
            px(16.0),
            theme::text(),
        )))
        .child(label)
}
