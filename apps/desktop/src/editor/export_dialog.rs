use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use editor_core::{MediaKind, Platform};
use editor_engine::ExportStatus;
use editor_media::{AudioCodec, Content, ExportSettings, VideoCodec};
use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, FontWeight, Global,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, Render, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, WeakEntity, Window,
    accesskit::{Role, Toggled},
    div, img,
    prelude::*,
    px, relative,
};
use gpui_component::input::{Input, InputEvent, InputState};

use super::export_choice::{
    AUDIO_KILOBITS, ExportChoice, FRAME_RATES, SHORT_SIDES, VIDEO_MEGABITS, default_folder,
    name_problem, size,
};
use super::export_fields::{
    CONTROL_WIDTH, Choice, ChoiceField, ITEM_HEIGHT, LIST_WIDTH, OpenList, row,
};
use super::{CloseTop, DIALOG_KEY_CONTEXT, EditorView, NextControl, PreviousControl};
use crate::files;
use crate::language::{Label, Language, tr};
use crate::parts::{
    Segmented, Slider, icon, icon_button, plain_button, popover_surface, primary_button,
    quiet_button, switch,
};
use crate::projects::plural;
use crate::session::{ExportState, Session};
use crate::settings::Settings;
use crate::theme;

const DIALOG_WIDTH: f32 = 800.0;
const DIALOG_HEIGHT: f32 = 576.0;
// Positions are measured inside the one pixel border.
const EDGE: f32 = 23.0;
const CONTENT_WIDTH: f32 = 752.0;
const TABS_TOP: f32 = 76.0;
const COLUMNS_TOP: f32 = 126.0;
const COLUMN_WIDTH: f32 = 352.0;
const DIVIDER_TOP: f32 = 488.0;
const FOOTER_TOP: f32 = 508.0;
const BUTTON_HEIGHT: f32 = 40.0;
const FIELD_WIDTH: f32 = 232.0;
const COVER_WIDTH: f32 = 189.0;
const COVER_HEIGHT: f32 = 336.0;
const QUEUE_WIDTH: f32 = 316.0;
const BYTES_PER_MEGABYTE: u64 = 1_000_000;
const WRITE_PROBE: &str = ".video-editor-write-test";

const PLATFORMS: [&str; 4] = ["Reels", "TikTok", "Stories", "Shorts"];
const CUSTOM_TAB: usize = PLATFORMS.len();
const CONTENTS: [(Content, Label); 5] = [
    (
        Content::VideoWithSound,
        Label("Video and sound", "Видео со звуком"),
    ),
    (Content::VideoOnly, Label("Video only", "Видео без звука")),
    (Content::SoundOnly, Label("Sound only", "Только звук")),
    (Content::Png, Label("Frame, PNG", "Кадр, PNG")),
    (Content::Jpeg, Label("Frame, JPEG", "Кадр, JPEG")),
];
const CODECS: [(VideoCodec, &str); 4] = [
    (VideoCodec::H264, "H.264"),
    (VideoCodec::Hevc, "HEVC"),
    (VideoCodec::Av1, "AV1"),
    (VideoCodec::Vp9, "VP9"),
];
const AUDIO_CODECS: [(AudioCodec, &str); 2] =
    [(AudioCodec::Aac, "AAC"), (AudioCodec::Opus, "Opus")];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Content,
    Size,
    FrameRate,
    Codec,
    BitRate,
    AudioCodec,
    AudioBitRate,
}

const FIELD_COUNT: usize = 7;

/// A codec, a size and HDR: what an encoder is tried with.
type Trial = (VideoCodec, u32, u32, bool);

/// Decoding the cover costs far more than the dialog, so the last one is kept.
struct LastCover {
    source: (PathBuf, i64),
    picture: Arc<RenderImage>,
}

impl Global for LastCover {}

pub struct ExportDialog {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    focus: FocusHandle,
    tab: usize,
    is_chosen: [bool; PLATFORMS.len()],
    choice: ExportChoice,
    name: Entity<InputState>,
    fields: [FocusHandle; FIELD_COUNT],
    open: Option<(Field, OpenList)>,
    /// The other field the dialog changed to keep the pair possible.
    correction: Option<Label>,
    /// Why the last try to write into the folder failed.
    is_folder_refused: bool,
    cover: Option<Arc<RenderImage>>,
    /// The parts Stories takes a long video in; `None` while the pauses are read.
    stories: Option<Vec<Range<i64>>>,
    _name_changed: Subscription,
}

impl ExportDialog {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let source = session.read(cx).cover_source();
        let last = cx.try_global::<LastCover>();
        let cover = last
            .filter(|last| Some(&last.source) == source.as_ref())
            .map(|last| last.picture.clone());
        if let Some(source) = source.filter(|_| cover.is_none()) {
            Self::load_cover(source, cx);
        }

        let video_name = session.read(cx).video().name.clone();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(video_name));
        let _name_changed = cx.subscribe(&name, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });

        let mut dialog = Self {
            session,
            editor,
            focus,
            tab: 0,
            is_chosen: [true, true, false, true],
            choice: cx.global::<Settings>().export.clone(),
            name,
            fields: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            open: None,
            correction: None,
            is_folder_refused: false,
            cover,
            stories: None,
            _name_changed,
        };
        dialog.try_encoders(cx);
        dialog.check_folder(cx);
        dialog.find_stories_parts(cx);
        dialog
    }

    fn load_cover(source: (PathBuf, i64), cx: &mut Context<Self>) {
        cx.spawn(async move |dialog, cx| {
            let (path, ticks) = source.clone();
            let picture = cx
                .background_spawn(async move { files::cover(&path, ticks) })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                let Some(picture) = picture else { return };
                cx.set_global(LastCover {
                    source,
                    picture: picture.clone(),
                });
                dialog.cover = Some(picture);
                cx.notify();
            });
        })
        .detach();
    }

    fn find_stories_parts(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let video = session.video();
        let seconds = cx
            .global::<Settings>()
            .platforms
            .rules(Platform::Stories)
            .max_seconds;
        let longest = i64::from(seconds) * 1_000_000;
        if video.duration() <= video.frame_rate.micros_to_frames(longest) {
            self.stories = Some(Vec::new());
            return;
        }

        let folder = session.folder().to_owned();
        let (project, video_id) = (session.project().clone(), session.video_id());
        cx.spawn(async move |dialog, cx| {
            let parts = cx
                .background_spawn(async move {
                    editor_engine::video_parts(&folder, &project, video_id, seconds)
                })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.stories = Some(parts);
                cx.notify();
            });
        })
        .detach();
    }

    /// One file per chosen platform, and one per part where the platform takes parts.
    fn platform_files(&self) -> Vec<(SharedString, Option<Range<i64>>)> {
        let parts = self.stories.as_deref().unwrap_or_default();
        self.platform_names()
            .flat_map(|name| {
                if name != Platform::Stories.name() || parts.is_empty() {
                    return vec![(name.into(), None)];
                }
                parts
                    .iter()
                    .enumerate()
                    .map(|(index, frames)| {
                        let name = format!("{name} {}", index + 1);
                        (name.into(), Some(frames.clone()))
                    })
                    .collect()
            })
            .collect()
    }

    /// The choice the open tab exports.
    fn shown_choice(&self) -> ExportChoice {
        if self.tab == CUSTOM_TAB {
            self.choice.clone()
        } else {
            ExportChoice::for_platforms()
        }
    }

    fn settings(&self, cx: &App) -> ExportSettings {
        let session = self.session.read(cx);
        let playhead = session.playback.read(cx).frame();

        self.shown_choice()
            .settings(session.video(), self.has_hdr_source(cx), playhead)
    }

    fn has_hdr_source(&self, cx: &App) -> bool {
        let session = self.session.read(cx);
        let project = session.project();
        session
            .video()
            .clips
            .iter()
            .filter_map(|clip| project.media(clip.media_id))
            .any(|media| media.kind == MediaKind::Video && media.is_hdr)
    }

    fn trial(&self, codec: VideoCodec, short_side: u32, is_hdr: bool, cx: &App) -> Trial {
        let (width, height) = size(self.session.read(cx).video(), short_side);
        (codec, width, height, is_hdr)
    }

    /// `None` while it is being tried.
    fn can_encode(
        &self,
        codec: VideoCodec,
        short_side: u32,
        is_hdr: bool,
        cx: &App,
    ) -> Option<bool> {
        let (codec, width, height, is_hdr) = self.trial(codec, short_side, is_hdr, cx);
        editor_media::tried_video(codec, width, height, is_hdr)
    }

    /// Tries what the lists show and was not tried yet, away from the window.
    fn try_encoders(&mut self, cx: &mut Context<Self>) {
        let choice = self.shown_choice();
        let is_hdr = choice.is_hdr && self.has_hdr_source(cx);
        let codecs = CODECS.map(|(codec, _)| (codec, choice.short_side, is_hdr));
        let sizes = SHORT_SIDES.map(|short_side| (choice.video_codec, short_side, is_hdr));
        let hdr = [VideoCodec::Hevc, VideoCodec::Av1]
            .map(|codec| (codec, choice.short_side, true))
            .into_iter()
            .filter(|_| self.has_hdr_source(cx));
        let trials: Vec<Trial> = codecs
            .into_iter()
            .chain(sizes)
            .chain(hdr)
            .map(|(codec, short_side, is_hdr)| self.trial(codec, short_side, is_hdr, cx))
            .filter(|&(codec, width, height, is_hdr)| {
                editor_media::tried_video(codec, width, height, is_hdr).is_none()
            })
            .collect();

        cx.spawn(async move |dialog, cx| {
            for trial in trials {
                cx.background_spawn(async move {
                    let (codec, width, height, is_hdr) = trial;
                    editor_media::can_encode_video(codec, width, height, is_hdr)
                })
                .await;
                let is_open = dialog.update(cx, |_, cx| cx.notify());
                if is_open.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn check_folder(&mut self, cx: &mut Context<Self>) {
        let folder = self.choice.folder();
        cx.spawn(async move |dialog, cx| {
            let is_writable = cx
                .background_spawn(async move { is_writable(&folder) })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                if dialog.is_folder_refused == is_writable {
                    dialog.is_folder_refused = !is_writable;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn change(&mut self, change: impl FnOnce(&mut ExportChoice), cx: &mut Context<Self>) {
        change(&mut self.choice);
        let choice = self.choice.clone();
        Settings::change(|settings| settings.export = choice, cx);
        self.try_encoders(cx);
        cx.notify();
    }

    fn set_hdr(&mut self, is_hdr: bool, cx: &mut Context<Self>) {
        let short_side = self.choice.short_side;
        let has_hdr = |codec| matches!(codec, VideoCodec::Hevc | VideoCodec::Av1);
        let mut codec = self.choice.video_codec;
        self.correction = None;
        if is_hdr && !has_hdr(codec) {
            let is_hevc_refused =
                self.can_encode(VideoCodec::Hevc, short_side, true, cx) == Some(false);
            (codec, self.correction) = if is_hevc_refused {
                (
                    VideoCodec::Av1,
                    Some(Label(
                        "HDR needs HEVC or AV1: the codec is now AV1",
                        "Для HDR нужен HEVC или AV1: выбран AV1",
                    )),
                )
            } else {
                (
                    VideoCodec::Hevc,
                    Some(Label(
                        "HDR needs HEVC or AV1: the codec is now HEVC",
                        "Для HDR нужен HEVC или AV1: выбран HEVC",
                    )),
                )
            };
        }
        self.change(
            |choice| {
                choice.is_hdr = is_hdr;
                choice.video_codec = codec;
            },
            cx,
        );
    }

    fn choose(&mut self, field: Field, index: usize, cx: &mut Context<Self>) {
        self.correction = None;
        if field == Field::Codec
            && self.choice.is_hdr
            && self.has_hdr_source(cx)
            && !matches!(CODECS[index].0, VideoCodec::Hevc | VideoCodec::Av1)
        {
            self.correction = Some(Label(
                "This codec has no HDR: HDR is off",
                "В этом кодеке нет HDR: HDR выключен",
            ));
            self.choice.is_hdr = false;
        }
        self.change(
            |choice| match field {
                Field::Content => choice.content = CONTENTS[index].0,
                Field::Size => choice.short_side = SHORT_SIDES[index],
                Field::FrameRate => choice.frames_per_second = FRAME_RATES[index],
                Field::Codec => choice.video_codec = CODECS[index].0,
                Field::BitRate => choice.video_megabits = VIDEO_MEGABITS[index],
                Field::AudioCodec => choice.audio_codec = AUDIO_CODECS[index].0,
                Field::AudioBitRate => choice.audio_kilobits = AUDIO_KILOBITS[index],
            },
            cx,
        );
    }

    fn open_list(
        &mut self,
        field: Field,
        selected: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.open = Some((
            field,
            OpenList {
                highlighted: selected,
                focus,
            },
        ));
        cx.notify();
    }

    /// The list is gone, so its field takes the focus back.
    fn close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((field, _)) = self.open.take() {
            window.focus(&self.fields[field as usize], cx);
            cx.notify();
        }
    }

    /// Focus stays inside the dialog: the editor behind it is out of reach.
    fn move_focus(
        &mut self,
        step: fn(&mut Window, &mut App),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_list(window, cx);
        step(window, cx);
        while !self.focus.contains_focused(window, cx) {
            step(window, cx);
        }
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.choice.folder();
        cx.spawn_in(window, async move |dialog, cx| {
            let Some(chosen) = rfd::AsyncFileDialog::new()
                .set_title(tr("Folder for the export", "Папка для экспорта"))
                .set_directory(folder)
                .pick_folder()
                .await
            else {
                return;
            };
            let chosen = chosen.path().to_owned();
            let _ = dialog.update(cx, |dialog, cx| {
                dialog.change(|choice| choice.folder = Some(chosen), cx);
                dialog.check_folder(cx);
            });
        })
        .detach();
    }

    /// Why the export cannot start.
    fn blocker(&self, cx: &App) -> Option<SharedString> {
        let settings = self.settings(cx);
        let choice = self.shown_choice();
        if settings.content.has_video()
            && self.can_encode(settings.video_codec, choice.short_side, settings.is_hdr, cx)
                == Some(false)
        {
            return Some(cannot_write(&settings));
        }
        if settings.content.has_sound() && !editor_media::can_encode_audio(settings.audio_codec) {
            return Some(
                tr(
                    "This computer cannot write this sound codec",
                    "Этот компьютер не умеет записывать этот кодек звука",
                )
                .into(),
            );
        }

        None
    }

    fn can_start(&self, cx: &App) -> bool {
        let is_ready = if self.tab == CUSTOM_TAB {
            name_problem(&self.name.read(cx).value()).is_none() && !self.is_folder_refused
        } else {
            let waits_for_parts =
                self.stories.is_none() && self.platform_names().any(|name| name == "Stories");
            self.platform_names().next().is_some() && !waits_for_parts
        };

        is_ready && self.blocker(cx).is_none()
    }

    /// The platform of the open tab and the other chosen ones.
    fn platform_names(&self) -> impl Iterator<Item = &'static str> {
        PLATFORMS
            .into_iter()
            .enumerate()
            .filter(|&(index, _)| index == self.tab || self.is_chosen[index])
            .map(|(_, name)| name)
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_start(cx) {
            return;
        }

        let settings = self.settings(cx);
        if self.tab != CUSTOM_TAB {
            self.finish(&self.platform_files(), None, &settings, window, cx);
            return;
        }

        let name: SharedString = self.name.read(cx).value().trim().to_owned().into();
        let folder = self.choice.folder();
        cx.spawn_in(window, async move |dialog, cx| {
            let checked = folder.clone();
            let is_writable = cx
                .background_spawn(async move { is_writable(&checked) })
                .await;
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                dialog.is_folder_refused = !is_writable;
                if is_writable {
                    dialog.finish(&[(name, None)], Some(folder), &settings, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish(
        &mut self,
        names: &[(SharedString, Option<Range<i64>>)],
        folder: Option<PathBuf>,
        settings: &ExportSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |session, cx| {
            session.start_exports(names, folder, settings, cx)
        });

        let editor = self.editor.clone();
        window.defer(cx, move |window, cx| {
            let _ = editor.update(cx, |editor, cx| editor.close_overlay(window, cx));
        });
    }

    fn field(
        &self,
        field: Field,
        name: &'static str,
        value: SharedString,
        choices: Vec<Choice>,
        is_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = choices
            .iter()
            .position(|choice| choice.is_selected)
            .unwrap_or(0);
        let dialog = cx.weak_entity();
        let update = move |cx: &mut App, change: &mut dyn FnMut(&mut Self, &mut Context<Self>)| {
            let _ = dialog.update(cx, |dialog, cx| change(dialog, cx));
        };
        let (toggled, highlighted, chosen, closed) =
            (update.clone(), update.clone(), update.clone(), update);

        ChoiceField {
            width: CONTROL_WIDTH,
            list_width: LIST_WIDTH,
            item_height: ITEM_HEIGHT,
            id: ("export-field", field as usize).into(),
            name,
            value,
            choices,
            is_enabled,
            focus: self.fields[field as usize].clone(),
            open: self
                .open
                .as_ref()
                .filter(|(open, _)| *open == field)
                .map(|(_, list)| list.clone()),
        }
        .render(
            move |window, cx| {
                toggled(cx, &mut |dialog, cx| {
                    dialog.open_list(field, selected, window, cx);
                });
            },
            move |index, _, cx| {
                highlighted(cx, &mut |dialog, cx| {
                    if let Some((_, list)) = &mut dialog.open {
                        list.highlighted = index;
                        cx.notify();
                    }
                });
            },
            move |index, window, cx| {
                chosen(cx, &mut |dialog, cx| {
                    dialog.close_list(window, cx);
                    dialog.choose(field, index, cx);
                });
            },
            move |window, cx| {
                closed(cx, &mut |dialog, cx| dialog.close_list(window, cx));
            },
        )
    }

    fn video_column(&self, cx: &mut Context<Self>) -> Div {
        let choice = self.choice.clone();
        let settings = self.settings(cx);
        let content = choice.content;
        let video = self.session.read(cx).video();
        let project_rate = video.frame_rate.numerator / video.frame_rate.denominator.max(1);
        let sizes = SHORT_SIDES.map(|short_side| size(video, short_side));
        let has_video = content.has_video();
        let is_picture = content != Content::SoundOnly;

        let contents = CONTENTS
            .map(|(value, label)| plain(label.text(), value == content))
            .into();
        let content_name = CONTENTS
            .iter()
            .find(|(value, _)| *value == content)
            .map_or("", |(_, label)| label.text());
        let size_choices = SHORT_SIDES
            .into_iter()
            .zip(sizes)
            .map(|(short_side, (width, height))| Choice {
                label: format!("{width} × {height}").into(),
                is_selected: short_side == choice.short_side,
                unavailable: (has_video
                    && self.can_encode(choice.video_codec, short_side, settings.is_hdr, cx)
                        == Some(false))
                .then(|| tr("Not with this codec", "Не для этого кодека").into()),
                ..Default::default()
            })
            .collect();
        let rates = FRAME_RATES
            .into_iter()
            .map(|rate| {
                let label: SharedString = match rate {
                    Some(rate) => rate.to_string().into(),
                    None => format!(
                        "{} ({project_rate})",
                        tr("As in the project", "Как в проекте")
                    )
                    .into(),
                };
                plain(label, rate == choice.frames_per_second)
            })
            .collect();
        let codecs = CODECS
            .into_iter()
            .map(|(codec, name)| Choice {
                label: name.into(),
                is_selected: codec == choice.video_codec,
                unavailable: (self.can_encode(codec, choice.short_side, false, cx) == Some(false))
                    .then(|| {
                        tr(
                            "No encoder here for this size",
                            "Нет кодера для этого размера",
                        )
                        .into()
                    }),
                ..Default::default()
            })
            .collect();
        let codec_name = CODECS
            .iter()
            .find(|(codec, _)| *codec == choice.video_codec)
            .map_or("", |(_, name)| name);
        let automatic = ExportSettings {
            video_bit_rate: None,
            ..settings.clone()
        }
        .automatic_video_bit_rate();
        let automatic: SharedString = format!(
            "{}, {} {}",
            tr("Auto", "Авто"),
            (automatic as f64 / 1e6).round().max(1.0),
            tr("Mbit/s", "Мбит/с")
        )
        .into();
        let bit_rate_text = |megabits: Option<u32>| match megabits {
            Some(megabits) => format!("{megabits} {}", tr("Mbit/s", "Мбит/с")).into(),
            None => automatic.clone(),
        };
        let bit_rates = VIDEO_MEGABITS
            .map(|megabits| plain(bit_rate_text(megabits), megabits == choice.video_megabits))
            .into();

        let (width, height) = (settings.width, settings.height);
        let rate = choice.frames_per_second.unwrap_or(project_rate);

        let mut column = column(tr("Video", "Видео"))
            .child(row(
                tr("What to save", "Что сохранить"),
                true,
                self.field(
                    Field::Content,
                    tr("What to save", "Что сохранить"),
                    content_name.into(),
                    contents,
                    true,
                    cx,
                ),
            ))
            .child(row(
                tr("Resolution", "Разрешение"),
                is_picture,
                self.field(
                    Field::Size,
                    tr("Resolution", "Разрешение"),
                    format!("{width} × {height}").into(),
                    size_choices,
                    is_picture,
                    cx,
                ),
            ))
            .child(row(
                tr("Frames per second", "Кадров в секунду"),
                has_video,
                self.field(
                    Field::FrameRate,
                    tr("Frames per second", "Кадров в секунду"),
                    rate.to_string().into(),
                    rates,
                    has_video,
                    cx,
                ),
            ))
            .child(row(
                tr("Codec", "Кодек"),
                has_video,
                self.field(
                    Field::Codec,
                    tr("Codec", "Кодек"),
                    (*codec_name).into(),
                    codecs,
                    has_video,
                    cx,
                ),
            ))
            .child(row(
                tr("Quality", "Качество"),
                has_video,
                self.quality(has_video, cx),
            ))
            .child(row(
                tr("Bitrate", "Битрейт"),
                has_video,
                self.field(
                    Field::BitRate,
                    tr("Bitrate", "Битрейт"),
                    bit_rate_text(choice.video_megabits),
                    bit_rates,
                    has_video,
                    cx,
                ),
            ));

        let can_do_hdr = [VideoCodec::Hevc, VideoCodec::Av1]
            .into_iter()
            .any(|codec| self.can_encode(codec, choice.short_side, true, cx) != Some(false));
        if self.has_hdr_source(cx) && can_do_hdr {
            let toggle = switch("hdr", "HDR", settings.is_hdr);
            let toggle = if has_video {
                toggle.on_click(
                    cx.listener(|dialog, _, _, cx| dialog.set_hdr(!dialog.choice.is_hdr, cx)),
                )
            } else {
                toggle.tab_stop(false)
            };
            column = column.child(row("HDR", has_video, toggle));
        }

        column
    }

    /// The slider, or a note when a chosen bitrate has taken its place.
    fn quality(&self, is_enabled: bool, cx: &mut Context<Self>) -> Div {
        let note = |text: &'static str| div().text_color(theme::muted()).child(text);
        if self.choice.video_megabits.is_some() {
            return note(tr("Set by the bitrate", "Задаёт битрейт"));
        }

        let percent = self.choice.quality_percent;
        let quality_name = match percent {
            0..=33 => tr("Low", "Низкое"),
            34..=66 => tr("Medium", "Среднее"),
            _ => tr("High", "Высокое"),
        };
        let row = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(note(quality_name));
        if !is_enabled {
            return row;
        }

        let dialog = cx.weak_entity();
        let slider = Slider::new(
            "quality",
            tr("Quality", "Качество"),
            percent as f32 / 100.0,
            move |value, _, _, cx| {
                let percent = ((value * 100.0).round() as u32).max(1);
                let _ = dialog.update(cx, |dialog, cx| {
                    dialog.change(|choice| choice.quality_percent = percent, cx);
                });
            },
        );

        row.child(div().w(px(CONTROL_WIDTH)).child(slider))
    }

    fn sound_column(&self, cx: &mut Context<Self>) -> Div {
        let choice = self.choice.clone();
        let has_sound = choice.content.has_sound();
        let codecs = AUDIO_CODECS
            .map(|(codec, name)| Choice {
                label: name.into(),
                is_selected: codec == choice.audio_codec,
                unavailable: (!editor_media::can_encode_audio(codec))
                    .then(|| tr("No encoder here", "Нет кодера").into()),
                ..Default::default()
            })
            .into();
        let codec_name = AUDIO_CODECS
            .iter()
            .find(|(codec, _)| *codec == choice.audio_codec)
            .map_or("", |(_, name)| name);
        let kilobits_text = |kilobits: u32| format!("{kilobits} {}", tr("kbit/s", "кбит/с")).into();
        let bit_rates = AUDIO_KILOBITS
            .map(|kilobits| plain(kilobits_text(kilobits), kilobits == choice.audio_kilobits))
            .into();
        let even = switch(
            "even-loudness",
            tr("Even loudness", "Ровная громкость"),
            choice.is_loudness_even,
        );
        let even = if has_sound {
            even.on_click(cx.listener(|dialog, _, _, cx| {
                dialog.change(
                    |choice| choice.is_loudness_even = !choice.is_loudness_even,
                    cx,
                );
            }))
        } else {
            even.tab_stop(false)
        };

        column(tr("Sound", "Звук"))
            .child(row(
                tr("Codec", "Кодек"),
                has_sound,
                self.field(
                    Field::AudioCodec,
                    tr("Sound codec", "Кодек звука"),
                    (*codec_name).into(),
                    codecs,
                    has_sound,
                    cx,
                ),
            ))
            .child(row(
                tr("Quality", "Качество"),
                has_sound,
                self.field(
                    Field::AudioBitRate,
                    tr("Sound quality", "Качество звука"),
                    kilobits_text(choice.audio_kilobits),
                    bit_rates,
                    has_sound,
                    cx,
                ),
            ))
            .child(row(
                tr("Even loudness", "Ровная громкость"),
                has_sound,
                even,
            ))
    }

    fn file_rows(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let folder = self.choice.folder();
        let folder_name: SharedString = if folder == default_folder() {
            tr("Videos", "Видео").into()
        } else {
            folder
                .file_name()
                .unwrap_or(folder.as_os_str())
                .to_string_lossy()
                .into_owned()
                .into()
        };
        let box_of = || {
            div()
                .w(px(FIELD_WIDTH))
                .h(px(32.0))
                .rounded(px(8.0))
                .bg(theme::raised())
        };

        let is_typing = self.name.focus_handle(cx).is_focused(window);
        let ring = if is_typing {
            theme::accent()
        } else {
            theme::raised()
        };
        let name = box_of()
            .border_1()
            .border_color(ring)
            .flex()
            .items_center()
            .px(px(11.0))
            .child(
                Input::new(&self.name)
                    .appearance(false)
                    .px_0()
                    .text_size(px(13.0))
                    .aria_label(tr("File name", "Имя файла")),
            );
        let folder = plain_button(
            "export-folder",
            format!("{}: {folder_name}", tr("Folder", "Папка")),
        )
        .w(px(FIELD_WIDTH))
        .h(px(32.0))
        .px(px(12.0))
        .gap(px(8.0))
        .bg(theme::raised())
        .hover(|style| style.bg(theme::track()))
        .on_click(cx.listener(|dialog, _, window, cx| dialog.choose_folder(window, cx)))
        .child(icon("folder", px(14.0), theme::muted()))
        .child(div().min_w_0().truncate().child(folder_name));

        let error = |text: &'static str| {
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(6.0))
                .text_size(px(12.0))
                .child(icon("warning", px(14.0), theme::text()))
                .child(text)
                .into_any_element()
        };
        let problem = name_problem(&self.name.read(cx).value());

        let mut rows = vec![
            div()
                .h(px(44.0))
                .pt(px(16.0))
                .text_color(theme::muted())
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr("File", "Файл"))
                .into_any_element(),
            row(tr("Name", "Имя"), true, name).into_any_element(),
        ];
        rows.extend(problem.map(|(english, russian)| error(tr(english, russian))));
        rows.push(row(tr("Folder", "Папка"), true, folder).into_any_element());
        if self.is_folder_refused {
            rows.push(error(tr(
                "Cannot write into this folder",
                "В эту папку нельзя записать",
            )));
        }

        rows
    }

    fn custom_page(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let at = |left: f32| {
            div()
                .absolute()
                .top(px(COLUMNS_TOP))
                .left(px(left))
                .w(px(COLUMN_WIDTH))
        };

        div()
            .child(at(EDGE).child(self.video_column(cx)))
            .child(
                at(EDGE + CONTENT_WIDTH - COLUMN_WIDTH)
                    .child(self.sound_column(cx).children(self.file_rows(window, cx))),
            )
            .into_any_element()
    }

    fn platform_page(&self, cover: Option<Arc<RenderImage>>, cx: &mut Context<Self>) -> AnyElement {
        let others = PLATFORMS
            .into_iter()
            .zip(self.is_chosen)
            .enumerate()
            .filter(|&(index, _)| index != self.tab)
            .map(|(index, (name, is_chosen))| {
                div()
                    .id(("platform", index))
                    .role(Role::CheckBox)
                    .aria_label(name)
                    .aria_toggled(if is_chosen {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .tab_index(0)
                    .h(px(44.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .focus_visible(|style| style.border_1().border_color(theme::accent()))
                    .on_click(cx.listener(move |dialog, _, _, cx| {
                        dialog.is_chosen[index] = !dialog.is_chosen[index];
                        cx.notify();
                    }))
                    .child(check_box(is_chosen))
                    .child(name)
            });
        let settings = self.settings(cx);
        let video = self.session.read(cx).video();
        let rate = video.frame_rate.numerator / video.frame_rate.denominator.max(1);
        let detail = format!(
            "{} × {}, {rate} {}, H.264, AAC",
            settings.width,
            settings.height,
            tr("fps", "кадр/с")
        );
        let has_stories = self.platform_names().any(|name| name == "Stories");
        let count = self.stories.as_ref().map_or(0, Vec::len);
        let stories = (has_stories && count > 0).then(|| match Language::current() {
            Language::English => format!("Stories in {count} parts, cut at pauses"),
            Language::Russian => format!("Частей для Stories: {count}, разрезы по паузам"),
        });

        div()
            .child(
                div()
                    .absolute()
                    .left(px(EDGE))
                    .top(px(COLUMNS_TOP + 8.0))
                    .w(px(COVER_WIDTH))
                    .h(px(COVER_HEIGHT))
                    .rounded(px(10.0))
                    .overflow_hidden()
                    .bg(theme::raised())
                    .children(cover.map(|cover| {
                        img(cover)
                            .size_full()
                            .rounded(px(10.0))
                            .object_fit(ObjectFit::Cover)
                    })),
            )
            .child(
                div()
                    .absolute()
                    .left(px(EDGE + CONTENT_WIDTH - COLUMN_WIDTH))
                    .top(px(COLUMNS_TOP))
                    .w(px(COLUMN_WIDTH))
                    .child(column(tr("Also export for", "Ещё для площадок")))
                    .children(others)
                    .child(div().mt(px(16.0)).text_color(theme::muted()).child(detail))
                    .children(
                        stories.map(|stories| div().text_color(theme::muted()).child(stories)),
                    ),
            )
            .into_any_element()
    }

    /// Length, expected size and where the format fits.
    fn summary(&self, cx: &App) -> String {
        let video = self.session.read(cx).video();
        let settings = self.settings(cx);
        let micros = video.frame_rate.frames_to_micros(video.duration());
        let frames = settings.frame_rate.micros_to_frames(micros);
        let bytes = settings.estimated_bytes(frames);
        // SVT-AV1 can spend far less than it is given, so its size is a ceiling.
        let (megabytes, word) =
            if settings.content.has_video() && settings.video_codec == VideoCodec::Av1 {
                (bytes.div_ceil(BYTES_PER_MEGABYTE), tr("up to", "до"))
            } else {
                (bytes / BYTES_PER_MEGABYTE, tr("about", "около"))
            };
        let size = format!("{word} {}\u{a0}{}", megabytes.max(1), tr("MB", "МБ"));

        if settings.content.is_still() {
            return format!("{}, {size}", tr("One frame", "Один кадр"));
        }

        let seconds = (micros as u64 + 500_000) / 1_000_000;
        let length = match Language::current() {
            Language::English if seconds == 1 => "1 second".to_owned(),
            Language::English => format!("{seconds} seconds"),
            Language::Russian => format!(
                "{seconds} {}",
                plural(seconds, ["секунда", "секунды", "секунд"])
            ),
        };
        if settings.content == Content::SoundOnly {
            return format!("{length}, {size}");
        }

        let fits = match (
            settings.content.has_sound(),
            settings.audio_codec,
            settings.video_codec,
        ) {
            (true, AudioCodec::Opus, _) | (_, _, VideoCodec::Av1) => {
                tr("Good for YouTube", "Подходит для YouTube")
            }
            (_, _, VideoCodec::H264) => tr("Fits every platform", "Подходит для всех площадок"),
            (_, _, VideoCodec::Hevc) => tr(
                "Good for Reels, TikTok and YouTube",
                "Подходит для Reels, TikTok и YouTube",
            ),
            (_, _, VideoCodec::Vp9) => tr(
                "Good for TikTok and YouTube",
                "Подходит для TikTok и YouTube",
            ),
        };
        format!("{length}, {size}. {fits}")
    }

    fn footer(&self, cx: &mut Context<Self>) -> Div {
        let count = self.platform_files().len();
        let label: SharedString = match (self.tab == CUSTOM_TAB, count) {
            (false, 2..) => match Language::current() {
                Language::English => format!("Export {count} videos").into(),
                Language::Russian => format!("Экспортировать {count}\u{a0}видео").into(),
            },
            _ => tr("Export", "Экспортировать").into(),
        };
        let can_start = self.can_start(cx);
        let warning = self
            .blocker(cx)
            .or_else(|| self.correction.map(|text| text.text().into()));

        div()
            .absolute()
            .left(px(EDGE))
            .top(px(DIVIDER_TOP))
            .w(px(CONTENT_WIDTH))
            .h(px(1.0))
            .bg(theme::line())
            .child(
                div()
                    .absolute()
                    .top(px(FOOTER_TOP - DIVIDER_TOP))
                    .w_full()
                    .h(px(BUTTON_HEIGHT))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.0))
                    .child(
                        div()
                            .min_w_0()
                            .line_height(px(18.0))
                            .children(warning.map(|warning| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(icon("warning", px(14.0), theme::text()))
                                    .child(warning)
                            }))
                            .child(div().text_color(theme::muted()).child(self.summary(cx))),
                    )
                    .child(
                        primary_button("start-export", label)
                            .h(px(BUTTON_HEIGHT))
                            .px(px(36.0))
                            .when(!can_start, |button| button.opacity(0.4))
                            .on_click(
                                cx.listener(|dialog, _, window, cx| dialog.start(window, cx)),
                            ),
                    ),
            )
    }
}

fn column(title: &'static str) -> Div {
    div().flex().flex_col().child(
        div()
            .h(px(31.0))
            .flex_none()
            .pt(px(6.0))
            .text_color(theme::muted())
            .font_weight(FontWeight::SEMIBOLD)
            .child(title),
    )
}

fn plain(label: impl Into<SharedString>, is_selected: bool) -> Choice {
    Choice {
        label: label.into(),
        is_selected,
        unavailable: None,
        ..Default::default()
    }
}

fn cannot_write(settings: &ExportSettings) -> SharedString {
    let name = CODECS
        .iter()
        .find(|(codec, _)| *codec == settings.video_codec)
        .map_or("", |(_, name)| name);
    let range = if settings.is_hdr { " HDR" } else { "" };
    format!(
        "{} {name}{range} {} × {}",
        tr(
            "This computer cannot write",
            "Этот компьютер не умеет записывать"
        ),
        settings.width,
        settings.height
    )
    .into()
}

/// Whether a file can be made here. The folder is created when it is missing.
fn is_writable(folder: &std::path::Path) -> bool {
    if std::fs::create_dir_all(folder).is_err() {
        return false;
    }
    let probe = folder.join(format!("{WRITE_PROBE}-{}", std::process::id()));
    let is_made = std::fs::File::create_new(&probe).is_ok();
    if is_made {
        // Nothing to do when something else took it away.
        let _ = std::fs::remove_file(&probe);
    }
    is_made
}

fn check_box(is_checked: bool) -> Div {
    let square = div()
        .size(px(20.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center();

    if is_checked {
        square
            .bg(theme::white())
            .child(icon("check", px(16.0), theme::black()))
    } else {
        square.border_1().border_color(theme::muted())
    }
}

impl Render for ExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = if self.tab == CUSTOM_TAB {
            self.custom_page(window, cx)
        } else {
            let session = self.session.read(cx);
            let small_cover = session.video().clips.first().and_then(|clip| {
                let strip = session.filmstrip(clip.media_id)?;
                strip.at(clip.source_start).cloned()
            });
            self.platform_page(self.cover.clone().or(small_cover), cx)
        };
        let dialog = cx.weak_entity();
        let tabs = Segmented::new(
            "export-tabs",
            PLATFORMS
                .into_iter()
                .chain([tr("Custom", "Свои настройки")]),
            self.tab,
            move |tab, _, cx| {
                let _ = dialog.update(cx, |dialog, cx| {
                    dialog.tab = tab;
                    dialog.open = None;
                    dialog.correction = None;
                    dialog.try_encoders(cx);
                    cx.notify();
                });
            },
        );

        popover_surface()
            .track_focus(&self.focus)
            .key_context(DIALOG_KEY_CONTEXT)
            .on_action(cx.listener(|dialog, _: &NextControl, window, cx| {
                dialog.move_focus(Window::focus_next, window, cx);
            }))
            .on_action(cx.listener(|dialog, _: &PreviousControl, window, cx| {
                dialog.move_focus(Window::focus_prev, window, cx);
            }))
            .on_action(cx.listener(|dialog, _: &CloseTop, window, cx| {
                if dialog.open.is_some() {
                    dialog.close_list(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .relative()
            .w(px(DIALOG_WIDTH))
            .h(px(DIALOG_HEIGHT))
            .child(
                div()
                    .absolute()
                    .left(px(EDGE))
                    .top(px(24.0))
                    .text_size(px(24.0))
                    .line_height(px(32.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("Export", "Экспорт")),
            )
            .child(
                icon_button(
                    "close-export",
                    "close",
                    tr("Close", "Закрыть"),
                    theme::muted(),
                )
                .absolute()
                .right(px(19.0))
                .top(px(24.0))
                .on_click(cx.listener(|dialog, _, window, cx| {
                    let editor = dialog.editor.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = editor.update(cx, |editor, cx| editor.close_overlay(window, cx));
                    });
                })),
            )
            .child(
                div()
                    .absolute()
                    .left(px(EDGE))
                    .top(px(TABS_TOP))
                    .w(px(CONTENT_WIDTH))
                    .child(tabs),
            )
            .child(page)
            .child(self.footer(cx))
    }
}

/// The list under the percent in the title bar.
pub struct ExportQueue {
    session: Entity<Session>,
    _session_changed: Subscription,
}

impl ExportQueue {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        Self {
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
        }
    }

    fn cancel_button(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        icon_button(
            ("cancel-export", index),
            "close",
            tr("Cancel", "Отменить"),
            theme::text(),
        )
        .mr(px(-8.0))
        .on_click(cx.listener(move |queue, _, _, cx| {
            queue
                .session
                .update(cx, |session, cx| session.cancel_export(index, cx));
        }))
    }
}

enum QueueRow {
    Queued,
    Running(u32),
    Done(PathBuf),
    Failed(SharedString),
    CopyFailed(SharedString),
}

impl Render for ExportQueue {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<(SharedString, QueueRow)> = self
            .session
            .read(cx)
            .exports
            .iter()
            .map(|export| {
                let row = match &export.state {
                    ExportState::Queued => QueueRow::Queued,
                    ExportState::Running(job) => match job.status() {
                        ExportStatus::Running { percent } => QueueRow::Running(percent),
                        _ => QueueRow::Running(100),
                    },
                    ExportState::Copying { .. } => QueueRow::Running(100),
                    ExportState::CopyFailed { reason, .. } => {
                        QueueRow::CopyFailed(copy_failed_text(*reason))
                    }
                    ExportState::Done(path) => QueueRow::Done(path.clone()),
                    ExportState::Failed { missing_file } => {
                        QueueRow::Failed(failed_text(missing_file.as_deref()))
                    }
                };
                (export.name.clone(), row)
            })
            .collect();

        let rows: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(index, (name, row))| self.row(index, name, row, cx))
            .collect();

        popover_surface()
            .w(px(QUEUE_WIDTH))
            .px(px(24.0))
            .py(px(8.0))
            .when(rows.is_empty(), |queue| queue.invisible())
            .children(rows)
    }
}

impl ExportQueue {
    fn row(
        &self,
        index: usize,
        name: SharedString,
        state: QueueRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let line = div()
            .relative()
            .h(px(48.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().min_w_0().truncate().text_size(px(15.0)).child(name));
        let status = |text: SharedString| div().ml_auto().text_color(theme::muted()).child(text);

        match state {
            QueueRow::Queued => line
                .child(status(tr("Waiting", "В очереди").into()))
                .child(self.cancel_button(index, cx)),
            QueueRow::Running(percent) => line
                .child(div().ml_auto().child(format!("{percent}\u{a0}%")))
                .child(self.cancel_button(index, cx))
                .child(
                    div()
                        .absolute()
                        .bottom(px(2.0))
                        .left_0()
                        .w_full()
                        .h(px(2.0))
                        .rounded(px(1.0))
                        .bg(theme::track())
                        .child(
                            div()
                                .h_full()
                                .w(relative(percent as f32 / 100.0))
                                .rounded(px(1.0))
                                .bg(theme::accent()),
                        ),
                ),
            QueueRow::Done(path) => line.child(icon("check", px(16.0), theme::text())).child(
                quiet_button(
                    ("show-export", index),
                    tr("Show in folder", "Показать в папке"),
                )
                .ml_auto()
                .on_click(move |_, _, cx| cx.reveal_path(&path)),
            ),
            QueueRow::Failed(text) => line
                .child(icon("warning", px(16.0), theme::text()))
                .child(status(text).min_w_0().truncate()),
            QueueRow::CopyFailed(text) => {
                return div()
                    .pb(px(8.0))
                    .child(
                        line.child(icon("warning", px(16.0), theme::text()))
                            .child(div().ml_auto().child(self.cancel_button(index, cx))),
                    )
                    .child(div().text_color(theme::muted()).child(text))
                    .child(
                        div().flex().justify_end().child(
                            quiet_button(
                                ("retry-copy", index),
                                tr("Try copy again", "Скопировать ещё раз"),
                            )
                            .on_click(cx.listener(
                                move |queue, _, _, cx| {
                                    queue
                                        .session
                                        .update(cx, |session, cx| session.retry_copy(index, cx));
                                },
                            )),
                        ),
                    )
                    .into_any_element();
            }
        }
        .into_any_element()
    }
}

fn copy_failed_text(reason: Option<io::ErrorKind>) -> SharedString {
    let why = match reason {
        Some(io::ErrorKind::PermissionDenied) => tr("no permission", "нет прав на запись"),
        Some(io::ErrorKind::StorageFull) => tr("the disk is full", "диск заполнен"),
        Some(io::ErrorKind::NotFound) => tr("the folder is gone", "папки больше нет"),
        _ => tr("the copy failed", "не удалось скопировать"),
    };
    match Language::current() {
        Language::English => format!("Saved in the project, not in your folder: {why}").into(),
        Language::Russian => format!("Сохранено в проекте, но не в вашей папке: {why}").into(),
    }
}

fn failed_text(missing_file: Option<&str>) -> SharedString {
    match (missing_file, Language::current()) {
        (None, _) => tr("Failed", "Не получилось").into(),
        (Some(name), Language::English) => format!("“{name}” is missing").into(),
        (Some(name), Language::Russian) => format!("Нет файла «{name}»").into(),
    }
}
