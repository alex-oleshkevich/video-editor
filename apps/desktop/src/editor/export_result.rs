use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use editor_core::{
    MAX_HASHTAGS, MAX_POST_CHARS, MediaId, Operation, Platform, Project, Video, VideoId, check_post,
};
use editor_engine::{cover_picture, video_pictures};
use gpui::{
    App, AppContext, ClickEvent, ClipboardItem, Context, Div, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, Render, RenderImage,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, WeakEntity, Window, div, img,
    prelude::FluentBuilder as _, px,
};
use gpui_component::input::{
    IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
};

use super::export_dialog::{export_details_button, path_label, short_path};
use super::{
    DIALOG_KEY_CONTEXT, EditorView, NextControl, PreviousControl, export_choice, move_dialog_focus,
};
use crate::files::render_image;
use crate::language::{Language, tr};
use crate::media_library::size_text;
use crate::parts::{
    clock_text, icon, icon_button, plain_button, primary_button, quiet_button, raised_button,
};
use crate::session::{ExportState, Session};
use crate::settings::Settings;
use crate::theme;

const COVER_COUNT: i64 = 8;
const COVER_SHORT_SIDE: u32 = 200;
const MICROS_PER_MILLI: i64 = 1000;
const MILLIS_PER_SECOND: i64 = 1000;
const DIALOG_WIDTH: f32 = 560.0;
const COVER_WIDTH: f32 = 216.0;
const COVER_HEIGHT: f32 = 332.0;
const SHOWN_TAG_CHARS: usize = 16;
const FILE_ROW_HEIGHT: f32 = 28.0;
const MAX_FILES_VISIBLE: f32 = 10.75;

pub struct ExportResult {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    video_id: VideoId,
    edit: Arc<Project>,
    focus: FocusHandle,
    text: Entity<TextareaState>,
    tags: Entity<InputState>,
    covers: Option<Vec<(i64, Arc<RenderImage>)>>,
    image_cover: Option<(MediaId, Arc<RenderImage>)>,
    last_cover_ms: i64,
    files: Vec<PathBuf>,
    sizes: Vec<Option<u64>>,
    copied: bool,
    refusal: Option<String>,
    show_details: bool,
    _changed: [Subscription; 2],
}

impl ExportResult {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        video_id: VideoId,
        project: Arc<Project>,
        edit: Arc<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let current = session.read(cx).project().video(video_id);
        let video = project.video(video_id).filter(|video| video.duration() > 0);
        let last = video
            .zip(current)
            .filter(|(_, current)| current.duration() > 0)
            .map(|(video, current)| {
                let end = current.frame_rate.frames_to_micros(current.duration());
                video
                    .frame_rate
                    .micros_to_frames(end - 1)
                    .min(video.duration() - 1)
            });
        let last_cover_ms = video.zip(last).map_or(0, |(video, last)| {
            video.frame_rate.frames_to_micros(last) / MICROS_PER_MILLI
        });
        let is_empty = last.is_none();
        let at_ms = cover_ms(current, last_cover_ms);
        let text = current
            .and_then(|video| video.post_text.clone())
            .unwrap_or_default();
        let tags = current
            .and_then(|video| video.post_hashtags.as_ref())
            .map(|tags| tags.join(" "))
            .unwrap_or_default();
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(text)
                .placeholder(tr("Write a post", "Напишите текст поста"))
        });
        let tags = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(tags)
                .placeholder(tr("Hashtags", "Хештеги"))
        });
        let changed = [
            cx.subscribe(&text, Self::changed),
            cx.subscribe(&tags, Self::changed),
        ];

        if let Some((video, last)) = video.zip(last) {
            let media_id = video.cover_media_id;
            let rate = video.frame_rate;
            let saved = rate.nearest_frame(at_ms * MICROS_PER_MILLI);
            let mut frames: Vec<_> = (0..COVER_COUNT)
                .map(|i| last * i / (COVER_COUNT - 1))
                .collect();
            frames.push(saved);
            frames.sort_unstable();
            frames.dedup();
            let (width, height) = export_choice::size(video, COVER_SHORT_SIDE);
            let folder = session.read(cx).folder().to_owned();
            cx.spawn(async move |dialog, cx| {
                let (covers, image_cover) = cx
                    .background_spawn(async move {
                        let image_cover = media_id.and_then(|media_id| {
                            let picture = cover_picture(
                                folder.clone(),
                                project.clone(),
                                media_id,
                                width,
                                height,
                            )
                            .ok()?;
                            Some((
                                media_id,
                                render_image(picture.width, picture.height, picture.bgra)?,
                            ))
                        });
                        let covers =
                            video_pictures(folder, project, video_id, &frames, width, height)
                                .unwrap_or_default()
                                .into_iter()
                                .filter_map(|frame| {
                                    let at = rate.frames_to_micros(frame.frame) / MICROS_PER_MILLI;
                                    Some((at, render_image(frame.width, frame.height, frame.bgra)?))
                                })
                                .collect();
                        (covers, image_cover)
                    })
                    .await;
                let _ = dialog.update(cx, |dialog, cx| {
                    dialog.covers = Some(covers);
                    dialog.image_cover = image_cover;
                    cx.notify();
                });
            })
            .detach();
        }

        let files: Vec<_> = session
            .read(cx)
            .exports
            .iter()
            .filter_map(|export| match &export.state {
                ExportState::Done(path) if export.video_id == video_id => Some(path.clone()),
                _ => None,
            })
            .collect();
        let paths = files.clone();
        cx.spawn(async move |dialog, cx| {
            let sizes = cx
                .background_spawn(async move {
                    paths
                        .iter()
                        .map(|path| path.metadata().ok().map(|file| file.len()))
                        .collect()
                })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.sizes = sizes;
                cx.notify();
            });
        })
        .detach();

        Self {
            session,
            editor,
            video_id,
            edit,
            focus,
            text,
            tags,
            covers: is_empty.then(Vec::new),
            image_cover: None,
            last_cover_ms,
            files,
            sizes: Vec::new(),
            copied: false,
            refusal: None,
            show_details: cx.global::<Settings>().show_export_details,
            _changed: changed,
        }
    }

    fn changed<T>(&mut self, _: Entity<T>, event: &InputEvent, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Change) {
            self.copied = false;
            self.refusal = None;
            cx.notify();
        }
    }

    pub(super) fn save(&mut self, copy: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // A pasted tab or carriage return is not something the person can see and remove.
        let text = self
            .text
            .read(cx)
            .value()
            .replace(|c: char| c.is_control() && c != '\n', " ");
        let text = text.trim().to_owned();
        let tags = hashtags(&self.tags.read(cx).value());
        if check_post(&text, &tags).is_err() {
            self.refusal = Some(passed_limit(&text, &tags));
            self.show_details = true;
            cx.notify();
            return false;
        }
        let video_id = self.video_id;
        let video = self.session.read(cx).project().video(video_id);
        if video.is_some_and(|video| {
            video.post_text.as_deref().unwrap_or_default() != text
                || video.post_hashtags.as_deref().unwrap_or_default() != tags
        }) {
            let edit = Operation::WritePost {
                video_id,
                text: text.clone(),
                hashtags: tags.clone(),
            };
            self.session
                .update(cx, |session, cx| session.apply(edit, window, cx));
        }
        if copy {
            let tags = tags.join(" ");
            let combined = [text, tags]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            if !combined.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(combined));
                self.copied = true;
                cx.notify();
            }
        }
        true
    }
}

/// A tag is a run of letters, digits and `_`; everything else separates tags.
fn hashtags(typed: &str) -> Vec<String> {
    typed
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|tag| !tag.is_empty())
        .map(|tag| format!("#{tag}"))
        .collect()
}

/// Which limit of `check_post` a refused post is over.
fn passed_limit(text: &str, tags: &[String]) -> String {
    if text.chars().count() > MAX_POST_CHARS {
        return tr(
            "The text is over 2200 characters. Make it shorter",
            "Текст длиннее 2200 знаков. Сократите его",
        )
        .into();
    }
    if tags.len() > MAX_HASHTAGS {
        return tr(
            "There are more than 30 hashtags. Remove some",
            "Хештегов больше 30. Уберите лишние",
        )
        .into();
    }

    let longest = tags.iter().max_by_key(|tag| tag.chars().count());
    let start: String = longest
        .into_iter()
        .flat_map(|tag| tag.chars())
        .take(SHOWN_TAG_CHARS)
        .collect();
    match Language::current() {
        Language::English => format!("{start}… is over 64 characters. Make it shorter"),
        Language::Russian => format!("{start}… длиннее 64 знаков. Сократите его"),
    }
}

fn cover_ms(video: Option<&Video>, last: i64) -> i64 {
    video
        .and_then(|video| video.cover_ms)
        .unwrap_or_default()
        .clamp(0, last)
}

impl ExportResult {
    fn details(&self, cx: &mut Context<Self>) -> Div {
        let session = self.session.read(cx);
        let video_id = self.video_id;
        let at_ms = cover_ms(session.project().video(video_id), self.last_cover_ms);
        let covers = self.covers.as_deref().unwrap_or_default();
        let selected = covers.iter().min_by_key(|(at, _)| at.abs_diff(at_ms));
        let cover_media_id = session
            .project()
            .video(video_id)
            .and_then(|video| video.cover_media_id);
        let selected_image = self
            .image_cover
            .as_ref()
            .filter(|(media_id, _)| Some(*media_id) == cover_media_id)
            .map(|(_, picture)| picture);
        let chosen_picture = if cover_media_id.is_some() {
            selected_image
        } else {
            selected.map(|(_, picture)| picture)
        };
        let grid = cx
            .global::<Settings>()
            .platforms
            .rules(Platform::Reels)
            .profile_grid;
        let cover = div()
            .w(px(COVER_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .relative()
                    .h(px(COVER_HEIGHT))
                    .rounded(px(8.0))
                    .bg(theme::raised())
                    .overflow_hidden()
                    .child(if let Some(picture) = chosen_picture {
                        let size = picture.size(0);
                        let aspect = i32::from(size.width) as f32 / i32::from(size.height) as f32;
                        let image_width = COVER_WIDTH.min(COVER_HEIGHT * aspect);
                        let image_height = COVER_HEIGHT.min(COVER_WIDTH / aspect);
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(picture.clone())
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            )
                            .children(grid.map(|(width, height)| {
                                let ratio = width as f32 / height as f32;
                                let width = image_width.min(image_height * ratio);
                                let height = image_height.min(image_width / ratio);
                                div()
                                    .absolute()
                                    .left(px((COVER_WIDTH - width) / 2.0))
                                    .top(px((COVER_HEIGHT - height) / 2.0))
                                    .w(px(width))
                                    .h(px(height))
                                    .border_1()
                                    .border_color(theme::white())
                                    .child(
                                        div()
                                            .absolute()
                                            .bottom_0()
                                            .left_0()
                                            .px(px(4.0))
                                            .text_xs()
                                            .text_color(theme::white())
                                            .bg(theme::black())
                                            .child(tr("Profile grid", "Сетка профиля")),
                                    )
                            }))
                            .into_any_element()
                    } else {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme::muted())
                            .child(if self.covers.is_none() {
                                tr("Loading cover", "Загружается обложка")
                            } else {
                                tr("Cover unavailable", "Обложка недоступна")
                            })
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap(px(2.0))
                    .children(covers.iter().enumerate().map(|(index, (at, picture))| {
                        let at = *at;
                        let label = format!(
                            "{} · {}",
                            tr("Cover", "Обложка"),
                            clock_text(at / MILLIS_PER_SECOND)
                        );
                        plain_button(("cover", index), label)
                            .w(px(22.0))
                            .h(px(42.0))
                            .border_1()
                            .border_color(
                                if cover_media_id.is_none()
                                    && selected.is_some_and(|(selected, _)| *selected == at)
                                {
                                    theme::text()
                                } else {
                                    theme::raised()
                                },
                            )
                            .overflow_hidden()
                            .child(
                                img(picture.clone())
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            )
                            .on_click(cx.listener(move |dialog, _, window, cx| {
                                dialog.session.update(cx, |session, cx| {
                                    session.apply(
                                        Operation::SetCover {
                                            video_id,
                                            at_ms: at,
                                        },
                                        window,
                                        cx,
                                    );
                                });
                                cx.notify();
                            }))
                    })),
            )
            .child(div().text_color(theme::muted()).child(
                if let Some(media) =
                    cover_media_id.and_then(|media_id| session.project().media(media_id))
                {
                    media.name.clone()
                } else {
                    format!(
                        "{} · {}",
                        tr("Cover", "Обложка"),
                        clock_text(selected.map_or(at_ms, |(at, _)| *at) / MILLIS_PER_SECOND)
                    )
                },
            ));

        let can_copy = !self.text.read(cx).value().trim().is_empty()
            || !self.tags.read(cx).value().trim().is_empty();
        let post = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(tr("Post text and hashtags", "Текст поста и хештеги"))
            .child(
                Textarea::new(&self.text)
                    .h(px(132.0))
                    .aria_label(tr("Post text", "Текст поста")),
            )
            .child(Input::new(&self.tags).aria_label(tr("Hashtags", "Хештеги")))
            .child(
                raised_button(
                    "copy-post",
                    if self.copied {
                        tr("Copied", "Скопировано")
                    } else {
                        tr("Copy", "Скопировать")
                    },
                )
                .self_start()
                .flex_row_reverse()
                .gap(px(6.0))
                .child(icon(
                    if self.copied { "check" } else { "copy" },
                    px(14.0),
                    theme::text(),
                ))
                .when(can_copy, |copy| {
                    copy.on_click(cx.listener(|result, _, window, cx| {
                        result.save(true, window, cx);
                    }))
                })
                .when(!can_copy, |copy| {
                    copy.tab_stop(false).cursor_default().opacity(0.5)
                }),
            )
            .child(
                raised_button(
                    "open-version",
                    tr("Open this version", "Открыть эту версию"),
                )
                .self_start()
                .on_click(cx.listener(|result, _, window, cx| {
                    if !result.save(false, window, cx) {
                        return;
                    }
                    if result.session.update(cx, |session, cx| {
                        session.open_render_edit(&result.edit, window, cx)
                    }) {
                        let editor = result.editor.clone();
                        window.defer(cx, move |window, cx| {
                            let _ =
                                editor.update(cx, |editor, cx| editor.dismiss_overlay(window, cx));
                        });
                    }
                })),
            );

        div()
            .flex()
            .flex_none()
            .gap(px(24.0))
            .border_t_1()
            .border_color(theme::line())
            .pt(px(16.0))
            .child(post)
            .child(cover)
    }

    fn files(&self) -> Div {
        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .id("result-files")
                    // The part of a row below the last whole one shows that the list goes on.
                    .max_h(px(FILE_ROW_HEIGHT * MAX_FILES_VISIBLE))
                    .overflow_y_scroll()
                    .children(self.files.iter().cloned().enumerate().map(|(index, path)| {
                        let name = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        div()
                            .flex()
                            .flex_none()
                            .h(px(FILE_ROW_HEIGHT))
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                quiet_button(("result-file", index), name)
                                    .min_w_0()
                                    .overflow_hidden()
                                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
                            )
                            .children(self.sizes.get(index).copied().flatten().map(|size| {
                                div()
                                    .flex_none()
                                    .text_color(theme::muted())
                                    .child(size_text(size))
                            }))
                    })),
            )
            .children(
                self.files
                    .iter()
                    .filter_map(|path| path.parent())
                    .collect::<BTreeSet<&Path>>()
                    .into_iter()
                    .enumerate()
                    .map(|(index, folder)| {
                        path_label(("result-destination", index), short_path(folder), folder)
                    }),
            )
    }
}

impl Render for ExportResult {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.editor.clone();
        let close = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = editor.update(cx, |editor, cx| editor.close_overlay(window, cx));
        };
        // Done stays open on a refused post; X and Escape close whatever was typed.
        let done = cx.listener(|result, _: &ClickEvent, window, cx| {
            if !result.save(false, window, cx) {
                return;
            }
            let editor = result.editor.clone();
            window.defer(cx, move |window, cx| {
                let _ = editor.update(cx, |editor, cx| editor.close_overlay(window, cx));
            });
        });
        let has_generated = self
            .edit
            .video(self.video_id)
            .is_some_and(|video| crate::review::first_generated(&self.edit, video).is_some());

        div()
            .id("export-result")
            .track_focus(&self.focus)
            .key_context(DIALOG_KEY_CONTEXT)
            .capture_action(cx.listener(|dialog, _: &IndentInline, window, cx| {
                move_dialog_focus(&dialog.focus, Window::focus_next, window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|dialog, _: &OutdentInline, window, cx| {
                move_dialog_focus(&dialog.focus, Window::focus_prev, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|dialog, _: &NextControl, window, cx| {
                move_dialog_focus(&dialog.focus, Window::focus_next, window, cx);
            }))
            .on_action(cx.listener(|dialog, _: &PreviousControl, window, cx| {
                move_dialog_focus(&dialog.focus, Window::focus_prev, window, cx);
            }))
            .w(px(DIALOG_WIDTH).min(window.viewport_size().width - px(32.0)))
            .max_h(window.viewport_size().height - px(80.0))
            .overflow_y_scroll()
            .rounded(px(16.0))
            .bg(theme::surface())
            .p(px(24.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("Video ready", "Видео готово")),
                    )
                    .child(
                        icon_button(
                            "close-result",
                            "close",
                            tr("Close", "Закрыть"),
                            theme::muted(),
                        )
                        .on_click(close),
                    ),
            )
            .child(self.files())
            .when(has_generated, |dialog| {
                dialog.child(div().flex_none().child(tr(
                    "Turn on the platform's AI label when publishing",
                    "Включите отметку об ИИ при публикации на площадке",
                )))
            })
            .children(
                self.refusal
                    .clone()
                    .map(|reason| div().flex_none().child(reason)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                raised_button("done-result", tr("Done", "Готово")).on_click(done),
                            )
                            .children(self.files.last().cloned().map(|path| {
                                primary_button(
                                    "show-folder",
                                    tr("Show in folder", "Показать в папке"),
                                )
                                .flex_row_reverse()
                                .gap(px(6.0))
                                .child(icon("folder", px(14.0), theme::black()))
                                .on_click(move |_, _, cx| cx.reveal_path(&path))
                            })),
                    )
                    .child(
                        export_details_button(self.show_details)
                            .self_start()
                            .on_click(cx.listener(|result, event: &ClickEvent, window, cx| {
                                // A click may remove the field that has the keys.
                                if !event.is_keyboard() {
                                    window.focus(&result.focus, cx);
                                }
                                result.show_details = !result.show_details;
                                Settings::change(
                                    |settings| settings.show_export_details = result.show_details,
                                    cx,
                                );
                                cx.notify();
                            })),
                    ),
            )
            .when(self.show_details, |dialog| dialog.child(self.details(cx)))
    }
}

#[cfg(test)]
mod tests {
    use editor_core::check_post;

    use super::hashtags;

    // Hashtags are taken however they are typed.
    // GIVEN the typed line "кофе, #утро реклама! new_day"
    // WHEN it is split into tags
    // THEN the tags are #кофе, #утро, #реклама and #new_day
    // AND the post passes the project's check
    #[test]
    fn punctuation_separates_hashtags() {
        let tags = hashtags("кофе, #утро реклама! new_day");

        assert_eq!(tags, ["#кофе", "#утро", "#реклама", "#new_day"]);
        assert!(check_post("", &tags).is_ok());
    }
}
