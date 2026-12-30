use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use editor_core::{MediaKind, PORTRAIT_FRAME, Platform, SQUARE_FRAME, TALL_FRAME, WIDE_FRAME};
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ObjectFit, ParentElement, RenderImage, ScrollEvent, SharedString,
    Stateful, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, Window, div,
    img, point, prelude::FluentBuilder, px, size,
};
use gpui_component::FocusTrapElement;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{VirtualListScrollHandle, h_virtual_list};

use super::ProjectsView;
use crate::files;
use crate::language::{Label, tr};
use crate::parts::{
    dialog_shade, field_ring, icon, icon_button, plain_button, popover_surface, primary_button,
    quiet_button,
};
use crate::theme;

const DIALOG_WIDTH: f32 = 560.0;
const MAX_IDEA_CHARS: usize = 2_000;
const DESTINATION_HEIGHT: f32 = 120.0;
const FIRST_DESTINATION_WIDTH: f32 = 152.0;
const SHAPE_ROW_HEIGHT: f32 = 64.0;
const IDEA_HEIGHT: f32 = 48.0;
const TILE_WIDTH: f32 = 54.0;
const TILE_HEIGHT: f32 = 96.0;
const TILE_GAP: f32 = 8.0;
// Twice the tile, so it stays sharp on a dense screen.
const PICTURE_HEIGHT: u32 = 192;
const DESTINATIONS: [Destination; 4] = [
    Destination {
        frame: TALL_FRAME,
        platform: Some(Platform::Reels),
        shape: (36.0, 64.0),
        label: Label("Reels, TikTok, Shorts", "Reels, TikTok, Shorts"),
    },
    Destination {
        frame: PORTRAIT_FRAME,
        platform: None,
        shape: (48.0, 60.0),
        label: Label("Post", "Пост"),
    },
    Destination {
        frame: SQUARE_FRAME,
        platform: None,
        shape: (52.0, 52.0),
        label: Label("Square", "Квадрат"),
    },
    Destination {
        frame: WIDE_FRAME,
        platform: None,
        shape: (64.0, 36.0),
        label: Label("YouTube", "YouTube"),
    },
];

struct Destination {
    frame: (u32, u32),
    platform: Option<Platform>,
    shape: (f32, f32),
    label: Label,
}

pub(super) struct NewProject {
    /// The destination somebody pressed; until then the first video suggests one.
    chosen: Option<usize>,
    files: Vec<PickedFile>,
    idea: Entity<InputState>,
    _idea_entered: Subscription,
    focus: FocusHandle,
    scroll: VirtualListScrollHandle,
    reading: Task<()>,
}

struct PickedFile {
    path: PathBuf,
    picture: Picture,
    /// Of a video only: a photo or music says nothing about the format.
    frame: Option<(u32, u32)>,
}

enum Picture {
    Reading,
    Ready(Arc<RenderImage>),
    Sound,
    Unreadable,
}

fn read_picture(path: &Path) -> (Picture, Option<(u32, u32)>) {
    let Ok(media) = editor_media::probe(path) else {
        return (Picture::Unreadable, None);
    };
    if media.kind == MediaKind::Audio {
        return (Picture::Sound, None);
    }

    let frame = (media.kind == MediaKind::Video).then_some((media.width, media.height));
    let picture = files::picture(path, 0, PICTURE_HEIGHT);

    (picture.map_or(Picture::Unreadable, Picture::Ready), frame)
}

impl NewProject {
    fn video_frame(&self) -> Option<(u32, u32)> {
        self.files.iter().find_map(|file| file.frame)
    }

    /// The destination the project is made for, if anything says one.
    fn destination(&self) -> Option<usize> {
        self.chosen.or_else(|| {
            let (width, height) = self.video_frame()?;
            DESTINATIONS
                .iter()
                .position(|Destination { frame, .. }| frame.0 * height == frame.1 * width)
        })
    }

    /// What the dialog marks. A video of another shape keeps it, so nothing is marked then.
    fn marked(&self) -> Option<usize> {
        self.destination()
            .or_else(|| self.video_frame().is_none().then_some(0))
    }
}

fn drop_pictures(files: Vec<PickedFile>, cx: &mut Context<ProjectsView>) {
    for file in files {
        if let Picture::Ready(picture) = file.picture {
            cx.drop_image(picture, None);
        }
    }
}

fn file_tile(index: usize, file: &PickedFile) -> AnyElement {
    let name = file.path.file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    let (mark, state) = match &file.picture {
        Picture::Reading => (None, Some(tr("Reading the file", "Читаем файл"))),
        Picture::Ready(_) => (None, None),
        Picture::Sound => (Some("sound"), None),
        Picture::Unreadable => (
            Some("warning"),
            Some(tr(
                "Cannot read this file. Add another copy of it",
                "Файл не читается. Добавьте другую его копию",
            )),
        ),
    };
    let label: SharedString = state
        .map_or_else(|| name.to_string(), |state| format!("{name}: {state}"))
        .into();

    div()
        .id(("new-project-file", index))
        .aria_label(label.clone())
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded(px(8.0))
        .bg(theme::raised())
        .when_some(mark, |tile, mark| {
            tile.child(icon(mark, px(20.0), theme::muted()))
        })
        .when(matches!(file.picture, Picture::Reading), |tile| {
            tile.child(div().text_color(theme::muted()).child("…"))
        })
        .when_some(
            match &file.picture {
                Picture::Ready(picture) => Some(picture.clone()),
                _ => None,
            },
            |tile, picture| {
                tile.child(
                    img(picture)
                        .size_full()
                        .rounded(px(8.0))
                        .object_fit(ObjectFit::Cover),
                )
            },
        )
        .into_any_element()
}

fn add_tile(cx: &mut Context<ProjectsView>) -> Stateful<Div> {
    plain_button("new-project-files", tr("Add files", "Добавить файлы"))
        .size_full()
        .justify_center()
        .bg(theme::raised())
        .child(icon("plus", px(20.0), theme::muted()))
        .on_click(cx.listener(|view, _, window, cx| view.pick_files(window, cx)))
}

impl ProjectsView {
    pub(super) fn new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let idea = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("Describe your idea", "Опишите идею"))
        });
        let idea_entered = cx.subscribe_in(&idea, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.create_new_project(window, cx);
            }
        });
        let focus = cx.focus_handle().tab_stop(true);
        window.focus(&focus, cx);
        self.new_project = Some(NewProject {
            chosen: None,
            files: Vec::new(),
            idea,
            _idea_entered: idea_entered,
            focus,
            scroll: VirtualListScrollHandle::new(),
            reading: Task::ready(()),
        });
        cx.notify();
    }

    fn close_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(new_project) = self.new_project.take() {
            drop_pictures(new_project.files, cx);
        }
        self.focus_home(window, cx);
        cx.notify();
    }

    fn create_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new_project) = self.new_project.take() else {
            return;
        };
        let format = new_project.destination().map(|index| {
            let Destination {
                frame, platform, ..
            } = DESTINATIONS[index];
            (frame, platform)
        });
        let idea = new_project.idea.read(cx).value();
        let idea = idea.trim().chars().take(MAX_IDEA_CHARS).collect();
        let paths = new_project.files.iter().map(|file| file.path.clone());
        let paths = paths.collect();
        drop_pictures(new_project.files, cx);
        self.in_workspace(window, cx, move |workspace, window, cx| {
            workspace.create_video(paths, format, idea, window, cx);
        });
    }

    fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |view, cx| {
            let Some(picked) = rfd::AsyncFileDialog::new()
                .set_title(tr(
                    "Choose videos, photos or music",
                    "Выберите видео, фото или музыку",
                ))
                .pick_files()
                .await
            else {
                return;
            };
            let _ = view.update_in(cx, |view, window, cx| {
                let Some(new_project) = &mut view.new_project else {
                    return;
                };
                // The button that was pressed is gone, and focus must not leave the dialog.
                window.focus(&new_project.focus, cx);
                for file in picked {
                    let path = file.path().to_owned();
                    if !new_project.files.iter().any(|file| file.path == path) {
                        new_project.files.push(PickedFile {
                            path,
                            picture: Picture::Reading,
                            frame: None,
                        });
                    }
                }
                view.read_picked(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // One file at a time: a folder of videos must not open hundreds of decoders.
    fn read_picked(&mut self, cx: &mut Context<Self>) {
        let reading = cx.spawn(async move |view, cx| {
            loop {
                let next = view.read_with(cx, |view, _| {
                    let files = &view.new_project.as_ref()?.files;
                    let file = files
                        .iter()
                        .find(|file| matches!(file.picture, Picture::Reading))?;
                    Some(file.path.clone())
                });
                let Ok(Some(path)) = next else {
                    return;
                };
                let read = path.clone();
                let (picture, frame) = cx
                    .background_spawn(async move { read_picture(&read) })
                    .await;
                let _ = view.update(cx, |view, cx| {
                    if let Some(new_project) = &mut view.new_project
                        && let Some(file) =
                            new_project.files.iter_mut().find(|file| file.path == path)
                    {
                        file.picture = picture;
                        file.frame = frame;
                        cx.notify();
                    }
                });
            }
        });
        if let Some(new_project) = &mut self.new_project {
            new_project.reading = reading;
        }
    }

    fn picked_row(&self, new_project: &NewProject, cx: &mut Context<Self>) -> AnyElement {
        if new_project.files.is_empty() {
            let hint = tr(
                "Videos, photos, music, or an empty draft",
                "Видео, фото, музыка или пустой черновик",
            );
            return div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(TILE_WIDTH))
                        .h(px(TILE_HEIGHT))
                        .child(add_tile(cx)),
                )
                .child(div().text_color(theme::muted()).child(hint))
                .into_any_element();
        }

        // The last column is the button that adds more.
        let columns = new_project.files.len() + 1;
        let column = size(px(TILE_WIDTH + TILE_GAP), px(TILE_HEIGHT));
        let scroll = new_project.scroll.clone();
        let list = h_virtual_list(
            cx.entity(),
            "new-project-picked",
            Rc::new(vec![column; columns]),
            |view, range, _, cx| {
                let Some(new_project) = &view.new_project else {
                    return Vec::new();
                };
                range
                    .map(|index| {
                        let tile = match new_project.files.get(index) {
                            Some(file) => file_tile(index, file),
                            None => add_tile(cx).into_any_element(),
                        };
                        div().w(px(TILE_WIDTH)).h(px(TILE_HEIGHT)).child(tile)
                    })
                    .collect()
            },
        )
        .track_scroll(&new_project.scroll);

        // The list alone ignores the wheel of a mouse, which only turns up and down.
        div()
            .h(px(TILE_HEIGHT))
            .on_scroll(cx.listener(move |_, event: &ScrollEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                if delta.x == px(0.0) {
                    let offset = scroll.offset();
                    scroll.set_offset(point(offset.x + delta.y, offset.y));
                    cx.notify();
                }
            }))
            .child(list)
            .into_any_element()
    }

    pub(super) fn new_project_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let new_project = self.new_project.as_ref()?;
        let heading = |text| {
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        let marked = new_project.marked();
        let destinations = DESTINATIONS
            .into_iter()
            .enumerate()
            .map(|(index, Destination { shape, label, .. })| {
                let (wide, high) = shape;
                let chosen = marked == Some(index);
                let color = if chosen {
                    theme::text()
                } else {
                    theme::muted()
                };
                plain_button(("new-format", index), label.text())
                    .aria_selected(chosen)
                    .map(|button| {
                        if index == 0 {
                            button.w(px(FIRST_DESTINATION_WIDTH))
                        } else {
                            button.flex_1()
                        }
                    })
                    .h(px(DESTINATION_HEIGHT))
                    .flex_col()
                    .justify_center()
                    .gap_3()
                    .border_1()
                    .border_color(if chosen {
                        theme::text()
                    } else {
                        theme::surface()
                    })
                    .when(chosen, |button| button.bg(theme::raised()))
                    .text_color(color)
                    .child(
                        div().h(px(SHAPE_ROW_HEIGHT)).flex().items_center().child(
                            div()
                                .w(px(wide))
                                .h(px(high))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(color),
                        ),
                    )
                    .child(label.text())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(new_project) = &mut view.new_project {
                            new_project.chosen = Some(index);
                            cx.notify();
                        }
                    }))
            })
            .collect::<Vec<_>>();
        let close = icon_button(
            "new-project-close",
            "close",
            tr("Close", "Закрыть"),
            theme::muted(),
        )
        .absolute()
        .top(px(18.0))
        .right(px(12.0))
        .on_click(cx.listener(|view, _, window, cx| view.close_new_project(window, cx)));
        let empty = (!new_project.files.is_empty()).then(|| {
            quiet_button("new-project-empty", tr("Empty draft", "Пустой черновик"))
                .text_color(theme::muted())
                .on_click(cx.listener(|view, _, window, cx| {
                    if let Some(new_project) = &mut view.new_project {
                        window.focus(&new_project.focus, cx);
                        drop_pictures(std::mem::take(&mut new_project.files), cx);
                        cx.notify();
                    }
                }))
        });
        let create = primary_button("new-project-create", tr("Create", "Создать"))
            .ml_auto()
            .on_click(cx.listener(|view, _, window, cx| view.create_new_project(window, cx)));
        let dialog = popover_surface()
            .id("new-project-dialog")
            .relative()
            .w(px(DIALOG_WIDTH))
            .p_6()
            .flex()
            .flex_col()
            .track_focus(&new_project.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.close_new_project(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(heading(tr(
                "Where will the video go?",
                "Куда пойдёт видео?",
            )))
            .child(div().mt_4().flex().gap_2().children(destinations))
            .child(heading(tr("What will you make?", "Что сделать?")).mt_8())
            .child(
                div()
                    .mt_4()
                    .h(px(IDEA_HEIGHT))
                    .px_1()
                    .flex()
                    .items_center()
                    .rounded(px(12.0))
                    .bg(theme::raised())
                    .child(
                        Input::new(&new_project.idea)
                            .appearance(false)
                            .text_size(px(12.0)),
                    )
                    .relative()
                    .child(field_ring(&new_project.idea, 12.0)),
            )
            .child(div().mt_3().child(self.picked_row(new_project, cx)))
            .child(
                div()
                    .mt_6()
                    .flex()
                    .items_center()
                    .children(empty)
                    .child(create),
            )
            // Last, so the keyboard reaches the choices first.
            .child(close)
            .focus_trap("new-project-focus", &new_project.focus);

        Some(
            dialog_shade(
                "new-project-in",
                cx.listener(|view, _, window, cx| view.close_new_project(window, cx)),
                dialog.into_any_element(),
            )
            .into_any_element(),
        )
    }
}
