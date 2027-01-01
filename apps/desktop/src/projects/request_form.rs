use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use editor_agent::read_key;
use editor_core::{MediaKind, PORTRAIT_FRAME, Platform, SQUARE_FRAME, TALL_FRAME, WIDE_FRAME};
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ObjectFit, ParentElement, Render, RenderImage, ScrollEvent,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task,
    WeakEntity, Window, div, img, point, prelude::FluentBuilder, px, size,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable, Size, VirtualListScrollHandle, h_virtual_list};

use super::plural;
use crate::account::KEY_CHANGES;
use crate::app::Workspace;
use crate::editor::chat::{chat_model_menu, chosen_agent, mode_menu};
use crate::files;
use crate::language::{Label, Language, tr};
use crate::model_menu::{ModelMenu, OpenProviders};
use crate::parts::{
    field_ring, icon, length_badge, plain_button, primary_button, quiet_button, window_room,
};
use crate::session::StartingRequest;
use crate::settings::{AgentKind, Page, Settings};
use crate::theme;

const INPUT_WIDTH: f32 = 720.0;
const INPUT_LINES: usize = 6;
const TILE_WIDTH: f32 = 54.0;
const TILE_HEIGHT: f32 = 72.0;
const TILE_GAP: f32 = 8.0;
// Twice the tile, so it stays sharp on a dense screen.
const PICTURE_HEIGHT: u32 = 144;
const SHAPE_SIZE: f32 = 13.0;
// What the window keeps under the form for the projects; the form is centered in the rest.
const PROJECTS_ROOM: f32 = 388.0;
const DESTINATIONS: [Destination; 4] = [
    Destination {
        frame: TALL_FRAME,
        platform: Some(Platform::Reels),
        label: Label("Reels 9:16", "Reels 9:16"),
    },
    Destination {
        frame: PORTRAIT_FRAME,
        platform: None,
        label: Label("Post 4:5", "Пост 4:5"),
    },
    Destination {
        frame: SQUARE_FRAME,
        platform: None,
        label: Label("Square 1:1", "Квадрат 1:1"),
    },
    Destination {
        frame: WIDE_FRAME,
        platform: None,
        label: Label("YouTube 16:9", "YouTube 16:9"),
    },
];

struct Destination {
    frame: (u32, u32),
    platform: Option<Platform>,
    label: Label,
}

impl Destination {
    fn format(&self) -> ((u32, u32), Option<Platform>) {
        (self.frame, self.platform)
    }
}

fn destination_of((width, height): (u32, u32)) -> Option<usize> {
    DESTINATIONS
        .iter()
        .position(|Destination { frame, .. }| frame.0 * height == frame.1 * width)
}

/// What the first readable video among these files suggests. Not for the UI thread.
/// `None` leaves the frame to the first video that is placed.
pub fn suggested_format(
    paths: &[PathBuf],
    is_for_agent: bool,
) -> Option<((u32, u32), Option<Platform>)> {
    let index = match paths.iter().find_map(|path| read_file(path).frame) {
        Some(frame) => destination_of(frame),
        // The menu shows the first destination then, and the agent has to know of it.
        None => is_for_agent.then_some(0),
    };
    index.map(|index| DESTINATIONS[index].format())
}

/// The request of the first screen: the files, the text and the destination.
pub struct RequestForm {
    workspace: WeakEntity<Workspace>,
    text: Entity<TextareaState>,
    /// The destination somebody pressed; until then the first video suggests one.
    chosen: Option<usize>,
    files: Vec<PickedFile>,
    scroll: VirtualListScrollHandle,
    reading: Task<()>,
    refreshing: Task<()>,
    /// `None` until the keychain answered, and when it cannot say.
    has_key: Option<bool>,
    key_changes: u64,
    model_menu: Entity<ModelMenu>,
    _subscriptions: [Subscription; 3],
}

struct PickedFile {
    path: PathBuf,
    picture: Picture,
    /// Of a video only: a photo or music says nothing about the format.
    frame: Option<(u32, u32)>,
    length_micros: Option<i64>,
    focus: FocusHandle,
}

enum Picture {
    Reading,
    Ready(Arc<RenderImage>),
    Sound,
    Unreadable,
}

struct FileRead {
    picture: Picture,
    frame: Option<(u32, u32)>,
    length_micros: Option<i64>,
}

fn read_file(path: &Path) -> FileRead {
    let unreadable = FileRead {
        picture: Picture::Unreadable,
        frame: None,
        length_micros: None,
    };
    // What the import refuses, the tile refuses too.
    let Ok(media) = files::probe_media(path) else {
        return unreadable;
    };
    let length_micros =
        (media.kind != MediaKind::Image).then(|| media.time_base.ticks_to_micros(media.duration));
    if media.kind == MediaKind::Audio {
        return FileRead {
            picture: Picture::Sound,
            frame: None,
            length_micros,
        };
    }

    let Some(picture) = files::picture(path, 0, PICTURE_HEIGHT) else {
        return unreadable;
    };

    FileRead {
        picture: Picture::Ready(picture),
        frame: (media.kind == MediaKind::Video).then_some((media.width, media.height)),
        length_micros,
    }
}

fn placeholder() -> &'static str {
    tr(
        "Drop videos, photos and music here and say what to do",
        "Бросьте сюда видео, фото и музыку и напишите, что сделать",
    )
}

fn drop_picture(file: PickedFile, window: &mut Window, cx: &mut App) {
    if let Picture::Ready(picture) = file.picture {
        cx.drop_image(picture, Some(window));
    }
}

fn outline((width, height): (u32, u32)) -> Div {
    let scale = SHAPE_SIZE / width.max(height).max(1) as f32;

    div()
        .w(px(width as f32 * scale))
        .h(px(height as f32 * scale))
        .flex_none()
        .rounded(px(2.0))
        .border_1()
        .border_color(theme::muted())
}

fn file_tile(
    index: usize,
    file: &PickedFile,
    window: &Window,
    cx: &mut Context<RequestForm>,
) -> AnyElement {
    let name = file.path.file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    let (mark, state) = match &file.picture {
        Picture::Reading => (None, Some(tr("Reading the file", "Читаем файл"))),
        Picture::Ready(_) => (None, None),
        Picture::Sound => (Some("sound"), None),
        Picture::Unreadable => (
            Some("warning"),
            Some(tr("Cannot read this file", "Файл не читается")),
        ),
    };
    let label: SharedString = state
        .map_or_else(|| name.to_string(), |state| format!("{name}: {state}"))
        .into();
    let picture = match &file.picture {
        Picture::Ready(picture) => Some(picture.clone()),
        _ => None,
    };
    let remove_label = tr("Remove", "Убрать");
    let has_keyboard = file.focus.contains_focused(window, cx);
    let remove = plain_button(("remove-file", index), format!("{remove_label}: {name}"))
        .absolute()
        .top(px(2.0))
        .right(px(2.0))
        .size(px(20.0))
        .justify_center()
        .rounded(px(6.0))
        .bg(theme::shade())
        .hover(|style| style.bg(theme::black()))
        .when(!has_keyboard, |remove| {
            remove
                .opacity(0.0)
                .group_hover("request-file", |style| style.opacity(1.0))
        })
        .tooltip(move |window, cx| Tooltip::new(remove_label).build(window, cx))
        .on_click(cx.listener(move |form, _, window, cx| {
            cx.stop_propagation();
            form.remove(index, window, cx);
        }))
        .child(icon("close", px(12.0), theme::white()));

    div()
        .id(("request-file", index))
        .group("request-file")
        .track_focus(&file.focus)
        .aria_label(label.clone())
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .focus_visible(|style| style.border_1().border_color(theme::accent()))
        .on_key_down(cx.listener(move |form, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "delete" | "backspace") {
                form.remove(index, window, cx);
                cx.stop_propagation();
            }
        }))
        .relative()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded(px(8.0))
        .bg(theme::track())
        .when_some(mark, |tile, mark| {
            tile.child(icon(mark, px(20.0), theme::muted()))
        })
        .when(matches!(file.picture, Picture::Reading), |tile| {
            tile.child(div().text_color(theme::muted()).child("…"))
        })
        .when_some(picture, |tile, picture| {
            tile.child(
                img(picture)
                    .size_full()
                    .rounded(px(8.0))
                    .object_fit(ObjectFit::Cover),
            )
        })
        .children(file.length_micros.map(length_badge))
        .child(remove)
        .into_any_element()
}

fn add_tile(cx: &mut Context<RequestForm>) -> Stateful<Div> {
    plain_button("request-more-files", tr("Add files", "Добавить файлы"))
        .size_full()
        .justify_center()
        .bg(theme::track())
        .child(icon("plus", px(20.0), theme::muted()))
        .on_click(cx.listener(|form, _, window, cx| form.pick_files(false, window, cx)))
}

fn under_button(id: &'static str, picture: &'static str, label: &'static str) -> Stateful<Div> {
    plain_button(id, label)
        .h(px(28.0))
        .px(px(12.0))
        .gap(px(8.0))
        .bg(theme::raised())
        .hover(|style| style.bg(theme::track()))
        .font_weight(FontWeight::SEMIBOLD)
        .child(icon(picture, px(16.0), theme::text()))
        .child(label)
}

fn warning_line(text: String) -> Div {
    div()
        .w(px(INPUT_WIDTH))
        .mt(px(8.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .text_color(theme::muted())
        .child(icon("warning", px(16.0), theme::muted()))
        .child(div().flex_1().min_w_0().child(text))
}

impl RequestForm {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, INPUT_LINES)
                .submit_on_enter(true)
                .placeholder(placeholder())
        });
        let typed = cx.subscribe_in(&text, window, |form, _, event, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => form.start(true, window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        let settings = cx.observe_global_in::<Settings>(window, |form, window, cx| {
            form.text.update(cx, |text, cx| {
                text.set_placeholder(placeholder(), window, cx);
            });
            if form.key_changes != KEY_CHANGES.load(Ordering::Relaxed) {
                form.refresh(cx);
            }
            cx.notify();
        });

        let model_menu = chat_model_menu(window, cx);
        let asked = cx.subscribe_in(
            &model_menu,
            window,
            |form, _, _: &OpenProviders, window, cx| {
                let _ = form.workspace.update(cx, |workspace, cx| {
                    workspace.show_settings_page(Page::Agent, window, cx);
                });
            },
        );

        Self {
            workspace,
            text,
            chosen: None,
            files: Vec::new(),
            scroll: VirtualListScrollHandle::new(),
            reading: Task::ready(()),
            refreshing: Task::ready(()),
            has_key: None,
            key_changes: 0,
            model_menu,
            _subscriptions: [typed, settings, asked],
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.text.update(cx, |text, cx| text.focus(window, cx));
    }

    /// Reads whether there is a key, and the model list, off the UI thread.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.key_changes = KEY_CHANGES.load(Ordering::Relaxed);
        self.has_key = None;
        self.model_menu.update(cx, |menu, cx| menu.read_sources(cx));
        self.refreshing = cx.spawn(async move |form, cx| {
            let read = cx.background_spawn(async { read_key().ok().map(|key| key.is_some()) });
            let has_key = read.await;
            let _ = form.update(cx, |form, cx| {
                form.has_key = has_key;
                cx.notify();
            });
        });
    }

    pub fn add_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            if !self.files.iter().any(|file| file.path == path) {
                self.files.push(PickedFile {
                    path,
                    picture: Picture::Reading,
                    frame: None,
                    length_micros: None,
                    focus: cx.focus_handle().tab_stop(true),
                });
            }
        }
        self.read_picked(cx);
        cx.notify();
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for file in std::mem::take(&mut self.files) {
            drop_picture(file, window, cx);
        }
        self.chosen = None;
        self.reading = Task::ready(());
        self.set_text(String::new(), window, cx);
    }

    pub fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.text
            .update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    fn remove(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.files.len() {
            let file = self.files.remove(index);
            drop_picture(file, window, cx);
            self.focus(window, cx);
            cx.notify();
        }
    }

    fn pick_files(
        &mut self,
        replaces_unreadable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |form, cx| {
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
            let paths: Vec<PathBuf> = picked.iter().map(|file| file.path().to_owned()).collect();
            // Some file windows answer Cancel with an empty choice.
            if paths.is_empty() {
                return;
            }
            let _ = form.update_in(cx, |form, window, cx| {
                if replaces_unreadable {
                    form.files
                        .retain(|file| !matches!(file.picture, Picture::Unreadable));
                }
                form.add_files(paths, cx);
                form.focus(window, cx);
            });
        })
        .detach();
    }

    // One file at a time: a folder of videos must not open hundreds of decoders.
    fn read_picked(&mut self, cx: &mut Context<Self>) {
        self.reading = cx.spawn(async move |form, cx| {
            loop {
                let next = form.read_with(cx, |form, _| {
                    let file = form
                        .files
                        .iter()
                        .find(|file| matches!(file.picture, Picture::Reading))?;
                    Some(file.path.clone())
                });
                let Ok(Some(path)) = next else {
                    return;
                };
                let read_path = path.clone();
                let read = cx
                    .background_spawn(async move { read_file(&read_path) })
                    .await;
                let _ = form.update(cx, |form, cx| {
                    if let Some(file) = form.files.iter_mut().find(|file| file.path == path) {
                        file.picture = read.picture;
                        file.frame = read.frame;
                        file.length_micros = read.length_micros;
                        cx.notify();
                    }
                });
            }
        });
    }

    fn video_frame(&self) -> Option<(u32, u32)> {
        self.files.iter().find_map(|file| file.frame)
    }

    fn destination(&self) -> Option<usize> {
        self.chosen
            .or_else(|| self.video_frame().and_then(destination_of))
    }

    fn is_agent_missing(&self, cx: &App) -> bool {
        cx.global::<Settings>().agent.kind() == AgentKind::BuiltIn && self.has_key == Some(false)
    }

    fn can_send(&self, cx: &App) -> bool {
        let has_only_unreadable = !self.files.is_empty()
            && self
                .files
                .iter()
                .all(|file| matches!(file.picture, Picture::Unreadable));

        !self.text.read(cx).value().trim().is_empty()
            && !has_only_unreadable
            && !self.is_agent_missing(cx)
    }

    fn start(&mut self, to_agent: bool, window: &mut Window, cx: &mut Context<Self>) {
        if to_agent && !self.can_send(cx) {
            return;
        }

        let text = self.text.read(cx).value().trim().to_owned();
        let agent = to_agent.then(|| chosen_agent(cx));
        // Without the agent the import itself names what it refuses.
        let paths: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|file| !to_agent || !matches!(file.picture, Picture::Unreadable))
            .map(|file| file.path.clone())
            .collect();
        let has_answer = self.chosen.is_some() || self.video_frame().is_some();
        let unread = (!has_answer).then(|| {
            self.files
                .iter()
                .filter(|file| matches!(file.picture, Picture::Reading))
                .map(|file| file.path.clone())
                .collect()
        });
        let format = self.destination().map(|index| DESTINATIONS[index].format());
        let request = StartingRequest { text, agent };

        // The workspace is drawn around this form, so it changes after the event.
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.create_video(paths, format, unread, Some(request), window, cx);
            });
        });
    }

    fn open_agent_settings(&self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.show_settings_page(Page::Agent, window, cx);
            });
        });
    }

    fn tiles(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.files.is_empty() {
            return None;
        }

        // The last column is the button that adds more.
        let columns = self.files.len() + 1;
        let column = size(px(TILE_WIDTH + TILE_GAP), px(TILE_HEIGHT));
        let scroll = self.scroll.clone();
        let list = h_virtual_list(
            cx.entity(),
            "request-files",
            Rc::new(vec![column; columns]),
            |form, range, window, cx| {
                range
                    .map(|index| {
                        let tile = match form.files.get(index) {
                            Some(file) => file_tile(index, file, window, cx),
                            None => add_tile(cx).into_any_element(),
                        };
                        div().w(px(TILE_WIDTH)).h(px(TILE_HEIGHT)).child(tile)
                    })
                    .collect()
            },
        )
        .track_scroll(&self.scroll);

        // The list alone ignores the wheel of a mouse, which only turns up and down.
        Some(
            div()
                .h(px(TILE_HEIGHT))
                .px(px(8.0))
                .on_scroll(cx.listener(move |_, event: &ScrollEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    if delta.x == px(0.0) {
                        let offset = scroll.offset();
                        scroll.set_offset(point(offset.x + delta.y, offset.y));
                        cx.notify();
                    }
                }))
                .child(list),
        )
    }

    fn destination_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let video_frame = self.video_frame();
        // Without a video the first one stands for the default frame.
        let marked = self
            .destination()
            .or_else(|| video_frame.is_none().then_some(0));
        let (frame, name) = match marked {
            Some(index) => (DESTINATIONS[index].frame, DESTINATIONS[index].label.text()),
            None => (
                video_frame.unwrap_or(TALL_FRAME),
                tr("As in the video", "Как в видео"),
            ),
        };
        let form = cx.weak_entity();

        Button::new("destination")
            .ghost()
            .with_size(Size::Small)
            .accessibility_label(format!(
                "{}: {name}",
                tr("Where the video goes", "Куда пойдёт видео")
            ))
            .child(outline(frame).mr(px(6.0)))
            .child(name)
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                DESTINATIONS
                    .iter()
                    .enumerate()
                    .fold(menu, |menu, (index, destination)| {
                        let form = form.clone();
                        let item = PopupMenuItem::new(destination.label.text())
                            .checked(marked == Some(index));

                        menu.item(item.on_click(move |_, _, cx| {
                            let _ = form.update(cx, |form, cx| {
                                form.chosen = Some(index);
                                cx.notify();
                            });
                        }))
                    })
            })
    }

    fn input(&self, cx: &mut Context<Self>) -> Div {
        let can_send = self.can_send(cx);
        let files = plain_button("request-add-files", tr("Files", "Файлы"))
            .h(px(28.0))
            .px(px(8.0))
            .gap(px(8.0))
            .hover(|style| style.bg(theme::track()))
            .child(icon("plus", px(16.0), theme::text()))
            .child(tr("Files", "Файлы"))
            .on_click(cx.listener(|form, _, window, cx| form.pick_files(false, window, cx)));
        let (ground, mark) = if can_send {
            (theme::white(), theme::black())
        } else {
            (theme::track(), theme::muted())
        };
        let send = plain_button("request-send", tr("Send", "Отправить"))
            .size(px(28.0))
            .justify_center()
            .rounded(px(14.0))
            .bg(ground)
            .on_click(cx.listener(|form, _, window, cx| form.start(true, window, cx)))
            .child(icon("send", px(16.0), mark));
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(files)
            .child(self.destination_menu(cx))
            .child(div().flex_none().child(mode_menu(cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .child(self.model_menu.clone()),
            )
            .child(send);

        div()
            .w(px(INPUT_WIDTH))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(8.0))
            .rounded(px(16.0))
            .bg(theme::raised())
            .child(
                div().min_w_0().px(px(4.0)).child(
                    Textarea::new(&self.text)
                        .appearance(false)
                        .text_size(px(14.0))
                        .line_height(px(20.0))
                        .aria_label(tr("What to make", "Что сделать")),
                ),
            )
            .children(self.tiles(cx))
            .child(toolbar)
            .relative()
            .child(field_ring(&self.text, 16.0))
    }

    fn unreadable_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let unreadable: Vec<_> = self
            .files
            .iter()
            .filter(|file| matches!(file.picture, Picture::Unreadable))
            .collect();
        let count = unreadable.len();
        let mut text = match unreadable.as_slice() {
            [] => return None,
            [file] => {
                let name = file.path.file_name().unwrap_or_default();
                format!(
                    "{} {}",
                    tr("Cannot read", "Не читается"),
                    name.to_string_lossy()
                )
            }
            _ => {
                let files = plural(count as u64, ["файл", "файла", "файлов"]);
                match Language::current() {
                    Language::Russian => format!("Не читаются {count} {files}"),
                    Language::English => format!("Cannot read {count} files"),
                }
            }
        };
        let is_read = |file: &PickedFile| !matches!(file.picture, Picture::Reading);
        if count < self.files.len() && self.files.iter().all(is_read) {
            text.push_str(tr(". The rest is fine", ". Остальное в порядке"));
        }

        let replace = quiet_button("replace-unreadable", tr("Replace", "Заменить"))
            .text_color(theme::text())
            .on_click(cx.listener(|form, _, window, cx| form.pick_files(true, window, cx)));

        Some(warning_line(text).child(replace))
    }

    fn buttons(&self, cx: &mut Context<Self>) -> Div {
        let row = div().mt(px(16.0)).flex().gap(px(8.0));
        if self.is_agent_missing(cx) {
            let connect =
                primary_button("connect-agent", tr("Connect an agent", "Подключить агента"))
                    .on_click(
                        cx.listener(|form, _, window, cx| form.open_agent_settings(window, cx)),
                    );
            let open = under_button(
                "open-without-agent",
                "film",
                tr("Open in the editor", "Открыть в редакторе"),
            )
            .on_click(cx.listener(|form, _, window, cx| form.start(false, window, cx)));

            return row.child(connect).child(open);
        }

        let label = if self.files.is_empty() {
            tr("Build it myself", "Собрать самому")
        } else {
            tr(
                "Open in the editor without the agent",
                "Открыть в редакторе без агента",
            )
        };
        row.child(
            under_button("open-without-agent", "film", label)
                .on_click(cx.listener(|form, _, window, cx| form.start(false, window, cx))),
        )
    }
}

impl Render for RequestForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let room = f32::from(window_room(window).height) - PROJECTS_ROOM;
        let missing = self.is_agent_missing(cx).then(|| {
            warning_line(
                tr(
                    "An OpenRouter key or an agent of your own is needed, for example Claude Code",
                    "Нужен ключ OpenRouter или свой агент, например Claude Code",
                )
                .to_owned(),
            )
        });

        div()
            .w_full()
            .min_h(px(room.max(0.0)))
            .py(px(16.0))
            .flex()
            .flex_none()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .mb(px(20.0))
                    .text_size(px(24.0))
                    .line_height(px(32.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("What shall we make?", "Что сделать?")),
            )
            .child(self.input(cx))
            .children(self.unreadable_line(cx))
            .children(missing)
            .child(self.buttons(cx))
    }
}
