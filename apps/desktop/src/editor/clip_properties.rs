use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use editor_agent::shake_times;
use editor_core::{
    Border, Camera, CameraKind, Clip, ClipBackground, ClipId, Crop, FrameRate, Framing,
    GreenScreen, Item, Keyframe, Media, MediaKind, MusicClip, MusicId, Operation, Overlay,
    Placement, Property, Rgb, SoundItem, Target, VideoId, framed, value_at,
};
use editor_engine::{clip_covers, overlay_ticks};
use gpui::{
    AnyElement, App, AppContext, Context, Div, ElementId, Entity, FontWeight, IntoElement,
    ParentElement, Point, Render, ScrollHandle, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, Window, div, img, prelude::*, px, rgb,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

use super::color_panel::{BASIC, signed};
use super::look_edits::{BLACK, to_rgb};
use super::property_parts::{History, color_circle, picker_chip, row, switch_row};
use crate::cut;
use crate::language::{Label, decimal, tr};
use crate::parts::{
    Rows, Segmented, SlidePhase, Slider, clock_text, icon, icon_button, is_news, plain_button,
    raised_button, revealed, rows,
};
use crate::session::Session;
use crate::theme;

mod sticker;

const LABEL_WIDTH: f32 = 112.0;
const SAMPLE_SCREEN_HEIGHT: u32 = 720;
const BACKGROUND_MENU_HEIGHT: f32 = 320.0;
const VALUE_WIDTH: f32 = 46.0;
const MAX_VOLUME: f32 = 200.0;
const MAX_FADE_SECONDS: i64 = 5;
const POINT_STEP_MICROS: i64 = 100_000;
pub(super) const MAX_MUSIC_VOLUME: f32 = 100.0;
const MIN_SPEED: f32 = 10.0;
const MAX_SPEED: f32 = 1000.0;
const SPEED_STEP: f32 = 5.0;
const NORMAL_SPEED_POSITION: f32 = 0.5;
/// Less than one arrow key press, or the keyboard could not leave the normal speed.
const NORMAL_SPEED_PULL: f32 = 0.015;
const MIN_SCALE: f32 = 10.0;
const MAX_SCALE: f32 = 400.0;
const MAX_TURN: f32 = 180.0;
const MAX_COLOR_CHANGE: f32 = 100.0;
const MAX_CAMERA_STRENGTH: f32 = 100.0;
const DEFAULT_CAMERA_STRENGTH: u32 = 40;
const CAMERA_PICTURE_WIDTH: f32 = 76.0;
const CAMERA_PICTURE_HEIGHT: f32 = 38.0;
const FRAME_CENTER: i32 = 500;
const THOUSANDTHS_PER_PERCENT: f64 = 10.0;
const FULL_SCALE: u32 = 100;
const MAX_BORDER_WIDTH: f32 = 100.0;
const USUAL_BORDER_WIDTH: u32 = 8;
/// Thousandths of the picture: what opposite sides can take off together.
const MAX_CROPPED: u32 = 900;
const USUAL_STRENGTH: u32 = 50;
const USUAL_SOFTNESS: u32 = 45;
const USUAL_SPILL: u32 = 100;
const WHITE: Rgb = 0xFF_FFFF;
const USUAL_SCREEN: Rgb = 0x00_B140;

/// Stays as the person left it until the app quits.
static IS_MORE_OPEN: AtomicBool = AtomicBool::new(false);

type CropSide = fn(&mut Crop) -> (&mut u32, u32);

/// Each side with what the opposite one already takes off.
const CROP_SIDES: [(&str, Label, CropSide); 4] = [
    ("crop-left", Label("Left", "Слева"), |crop| {
        (&mut crop.left, crop.right)
    }),
    ("crop-top", Label("Top", "Сверху"), |crop| {
        (&mut crop.top, crop.bottom)
    }),
    ("crop-right", Label("Right", "Справа"), |crop| {
        (&mut crop.right, crop.left)
    }),
    ("crop-bottom", Label("Bottom", "Снизу"), |crop| {
        (&mut crop.bottom, crop.top)
    }),
];

/// The colors that have a picker, in the order of `ClipProperties::colors`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Paint {
    Border,
    Background,
    Screen,
}

const PAINTS: [Paint; 3] = [Paint::Border, Paint::Background, Paint::Screen];

#[derive(Clone, PartialEq)]
enum Subject {
    Clip(Clip),
    Overlay(Overlay),
    Music(MusicClip),
}

impl Subject {
    fn item(&self) -> Item {
        match self {
            Self::Clip(clip) => Item::Clip(clip.clip_id),
            Self::Overlay(overlay) => Item::Overlay(overlay.overlay_id),
            Self::Music(music) => Item::Music(music.music_id),
        }
    }

    /// What a frame and a green screen belong to; music has neither.
    fn target(&self) -> Option<Target> {
        match self {
            Self::Clip(clip) => Some(Target::ClipId(clip.clip_id)),
            Self::Overlay(overlay) => Some(Target::OverlayId(overlay.overlay_id)),
            Self::Music(_) => None,
        }
    }

    fn placement(&self) -> Placement {
        let placement = match self {
            Self::Clip(clip) => clip.placement,
            Self::Overlay(overlay) => overlay.placement,
            Self::Music(_) => None,
        };
        placement.unwrap_or_default()
    }

    fn green_screen(&self) -> Option<GreenScreen> {
        match self {
            Self::Clip(clip) => clip.green_screen,
            Self::Overlay(overlay) => overlay.green_screen,
            Self::Music(_) => None,
        }
    }

    /// Where the frame stands without keyframes: across, down, size, turn, transparency.
    fn motion(&self) -> [(Property, i32); 5] {
        let placement = self.placement();
        let (x, y, scale) = match self {
            Self::Overlay(overlay) => (overlay.center_x, overlay.center_y, overlay.scale_percent),
            _ => (
                placement.center_x.unwrap_or(FRAME_CENTER),
                placement.center_y.unwrap_or(FRAME_CENTER),
                placement.scale_percent.unwrap_or(FULL_SCALE),
            ),
        };

        [
            (Property::CenterX, x),
            (Property::CenterY, y),
            (Property::ScalePercent, scale as i32),
            (Property::RotationDegrees, placement.rotation_degrees),
            (Property::OpacityPercent, placement.opacity_percent as i32),
        ]
    }

    fn set_motion_value(
        &self,
        video_id: VideoId,
        target: Target,
        property: Property,
        value: i32,
    ) -> Option<Operation> {
        let mut placement = self.placement();
        match property {
            Property::CenterX => placement.center_x = Some(value),
            Property::CenterY => placement.center_y = Some(value),
            Property::ScalePercent => placement.scale_percent = Some(value as u32),
            Property::RotationDegrees => placement.rotation_degrees = value,
            Property::OpacityPercent => placement.opacity_percent = value as u32,
            Property::VolumePercent => {
                return match self {
                    Self::Clip(clip) => Some(Operation::SetClipVolume {
                        video_id,
                        clip_id: clip.clip_id,
                        volume_percent: value as u32,
                    }),
                    Self::Overlay(overlay) => Some(Operation::UpdateOverlay {
                        video_id,
                        overlay: Overlay {
                            volume_percent: value as u32,
                            ..overlay.clone()
                        },
                    }),
                    Self::Music(_) => None,
                };
            }
            color_property => {
                let Self::Clip(clip) = self else {
                    return None;
                };
                let mut color = clip.color;
                match color_property {
                    Property::Brightness => color.brightness = value,
                    Property::Contrast => color.contrast = value,
                    Property::Saturation => color.saturation = value,
                    Property::Temperature => color.temperature = value,
                    _ => return None,
                }
                return Some(Operation::SetClipColor {
                    video_id,
                    clip_id: clip.clip_id,
                    color,
                });
            }
        }
        Some(Operation::SetPlacement {
            video_id,
            target,
            placement,
        })
    }
}

/// The properties of a clip, of an overlay or of music.
pub struct ClipProperties {
    session: Entity<Session>,
    scroll: ScrollHandle,
    shows_motion: bool,
    colors: [Entity<ColorPickerState>; PAINTS.len()],
    history: History<usize>,
    _changed: Vec<Subscription>,
}

impl ClipProperties {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let colors = PAINTS.map(|_| cx.new(|cx| ColorPickerState::new(window, cx)));
        let mut shown = None;
        let mut opened = None;
        let mut changed = vec![cx.observe_in(&session, window, move |view, _, window, cx| {
            let subject = view.subject(cx);
            // Another item is shown from its first row.
            if is_news(&mut opened, subject.as_ref().map(Subject::item)) {
                view.scroll.set_offset(Point::default());
            }
            let session = view.session.read(cx);
            let video = session.video();
            let media = subject.as_ref().and_then(|subject| {
                let media_id = match subject {
                    Subject::Clip(clip) => clip.media_id,
                    Subject::Overlay(overlay) => overlay.media_id,
                    Subject::Music(music) => music.media_id,
                };
                session.project().media(media_id).cloned()
            });
            let frame = (video.frame_rate, video.width, video.height);
            if is_news(&mut shown, (subject, media, frame)) {
                view.show_colors(window, cx);
                cx.notify();
            }
        })];
        changed.push(
            cx.observe(&session.read(cx).playback.clone(), |view, _, cx| {
                if view.shows_motion {
                    cx.notify();
                }
            }),
        );
        for (index, state) in colors.iter().enumerate() {
            changed.push(
                cx.subscribe_in(state, window, move |view, _, event, window, cx| {
                    let ColorPickerEvent::Change(Some(color)) = event else {
                        return;
                    };
                    view.pick(PAINTS[index], to_rgb(*color), window, cx);
                }),
            );
        }

        let mut view = Self {
            scroll: ScrollHandle::new(),
            session,
            colors,
            history: History::default(),
            shows_motion: false,
            _changed: changed,
        };
        view.show_colors(window, cx);
        view
    }

    fn subject(&self, cx: &App) -> Option<Subject> {
        let session = self.session.read(cx);
        session
            .selected_clip()
            .map(|placed| Subject::Clip(placed.clip.clone()))
            .or_else(|| session.selected_overlay().cloned().map(Subject::Overlay))
            .or_else(|| session.selected_music().cloned().map(Subject::Music))
    }

    fn show_colors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(subject) = self.subject(cx) else {
            return;
        };

        for (paint, state) in PAINTS.into_iter().zip(&self.colors) {
            let color = self.color_of(&subject, paint);
            if state.read(cx).value().map(to_rgb) != Some(color) {
                state.update(cx, |state, cx| {
                    state.set_value(gpui::Hsla::from(rgb(color)), window, cx)
                });
            }
        }
    }

    fn color_of(&self, subject: &Subject, paint: Paint) -> Rgb {
        match paint {
            Paint::Border => subject
                .placement()
                .border
                .map_or(WHITE, |border| border.color),
            Paint::Background => match subject {
                Subject::Clip(Clip {
                    background: Some(ClipBackground::Color { color }),
                    ..
                }) => *color,
                _ => BLACK,
            },
            Paint::Screen => subject
                .green_screen()
                .and_then(|screen| screen.color)
                .unwrap_or(USUAL_SCREEN),
        }
    }

    /// A color dragged in the picker is one step of the history.
    fn pick(&mut self, paint: Paint, color: Rgb, window: &mut Window, cx: &mut Context<Self>) {
        let Some(subject) = self.subject(cx) else {
            return;
        };
        if self.color_of(&subject, paint) == color {
            return;
        }

        let video_id = self.session.read(cx).video_id();
        let operation = match (paint, subject.target()) {
            (Paint::Border, Some(target)) => {
                let mut placement = subject.placement();
                placement.border = placement.border.map(|border| Border { color, ..border });
                Operation::SetPlacement {
                    video_id,
                    target,
                    placement,
                }
            }
            (Paint::Background, Some(Target::ClipId(clip_id))) => Operation::SetClipBackground {
                video_id,
                clip_id,
                background: Some(ClipBackground::Color { color }),
            },
            (Paint::Screen, Some(target)) => Operation::SetGreenScreen {
                video_id,
                target,
                green_screen: subject.green_screen().map(|screen| GreenScreen {
                    color: Some(color),
                    ..screen
                }),
            },
            _ => return,
        };
        self.history
            .apply(&self.session, Some(paint as usize), operation, window, cx);
    }

    fn apply(&mut self, operation: Operation, window: &mut Window, cx: &mut Context<Self>) {
        self.history
            .apply(&self.session, None, operation, window, cx);
    }

    /// A row with a slider from 0 to 1: `change` makes the operation for a position.
    fn slider(
        &self,
        id: impl Into<ElementId>,
        name: &'static str,
        value: String,
        position: f32,
        is_centered: bool,
        change: impl Fn(f32, &Session) -> Operation + 'static,
    ) -> Div {
        let session = self.session.clone();
        let slider = Slider::new(id, name, position, move |position, phase, window, cx| {
            session.update(cx, |session, cx| {
                let operation = change(position, session);
                match phase {
                    SlidePhase::Start => {
                        if matches!(operation, Operation::SetKeyframes { .. })
                            && session.playback.read(cx).is_playing()
                        {
                            session
                                .playback
                                .update(cx, |playback, cx| playback.toggle(window, cx));
                        }
                        session.apply(operation, window, cx);
                    }
                    SlidePhase::Move => session.apply_drag(operation, window, cx),
                }
            });
        });
        let slider = if is_centered {
            slider.centered()
        } else {
            slider
        };

        div()
            .h(px(32.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(div().w(px(LABEL_WIDTH)).flex_none().child(name))
            .child(
                div()
                    .w(px(VALUE_WIDTH))
                    .flex_none()
                    .text_right()
                    .text_color(theme::muted())
                    .child(value),
            )
            .child(div().flex_1().min_w_0().ml(px(8.0)).child(slider))
    }

    /// A slider that changes one value of the frame.
    fn placed(
        &self,
        (target, placement): (Target, Placement),
        (id, name): (&'static str, &'static str),
        value: String,
        position: f32,
        is_centered: bool,
        change: impl Fn(&mut Placement, f32) + 'static,
    ) -> Div {
        self.slider(
            id,
            name,
            value,
            position,
            is_centered,
            move |position, session| {
                let mut placement = placement;
                change(&mut placement, position);
                Operation::SetPlacement {
                    video_id: session.video_id(),
                    target,
                    placement,
                }
            },
        )
    }

    fn switch(
        &self,
        id: &'static str,
        name: &'static str,
        is_on: bool,
        controls: Option<Div>,
        operation: Operation,
        cx: &mut Context<Self>,
    ) -> Div {
        let on_switch = cx.listener(move |view, _, window, cx| {
            view.apply(operation.clone(), window, cx);
        });
        switch_row(id, name, is_on, controls, on_switch)
    }

    fn camera(&self, clip: &Clip, cx: &mut Context<Self>) -> Rows {
        let choices = [
            (None, tr("None", "Нет"), "∕"),
            (Some(CameraKind::ZoomIn), tr("Zoom in", "Наезд"), "↘"),
            (Some(CameraKind::ZoomOut), tr("Zoom out", "Отъезд"), "↖"),
            (Some(CameraKind::Pan), tr("Pan", "Панорама"), "→"),
            (Some(CameraKind::Shake), tr("Shake", "Встряска"), "↔"),
        ];
        let clip_id = clip.clip_id;
        let video_id = self.session.read(cx).video_id();
        let strength_percent = clip
            .camera
            .as_ref()
            .map_or(DEFAULT_CAMERA_STRENGTH, |camera| camera.strength_percent);
        let selected = clip.camera.as_ref().map(|camera| camera.kind);
        let thumbnail = self
            .session
            .read(cx)
            .filmstrip(clip.media_id)
            .and_then(|strip| strip.at(clip.source_start))
            .cloned();
        let mut controls = div().flex().flex_wrap().gap(px(4.0));
        for (index, (kind, label, symbol)) in choices.into_iter().enumerate() {
            let picture = div()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .w_full()
                .h(px(CAMERA_PICTURE_HEIGHT))
                .overflow_hidden()
                .bg(theme::surface())
                .children(thumbnail.clone().filter(|_| kind.is_some()).map(|image| {
                    img(image)
                        .absolute()
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                }))
                .child(
                    div()
                        .relative()
                        .px(px(4.0))
                        .bg(theme::surface())
                        .child(symbol),
                );
            controls = controls.child(
                plain_button(("camera", index), label)
                    .w(px(CAMERA_PICTURE_WIDTH))
                    .flex_col()
                    .aria_selected(kind == selected)
                    .border_1()
                    .border_color(if kind == selected {
                        theme::text()
                    } else {
                        theme::background().opacity(0.0)
                    })
                    .child(picture)
                    .child(label)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.apply(
                            Operation::SetClipCamera {
                                video_id,
                                clip_id,
                                camera: kind.map(|kind| Camera::new(kind, strength_percent)),
                            },
                            window,
                            cx,
                        );
                    })),
            );
        }

        section(tr("Camera", "Камера"), &self.scroll)
            .child(controls)
            .children(clip.camera.clone().map(|camera| {
                self.slider(
                    "camera-strength",
                    tr("Strength", "Сила"),
                    format!("{strength_percent}%"),
                    strength_percent as f32 / MAX_CAMERA_STRENGTH,
                    false,
                    move |position, session| Operation::SetClipCamera {
                        video_id: session.video_id(),
                        clip_id,
                        camera: Some(Camera {
                            strength_percent: (position * MAX_CAMERA_STRENGTH).round() as u32,
                            ..camera.clone()
                        }),
                    },
                )
            }))
            .children(self.shake_on_beat(clip, cx))
    }

    /// Puts the jolts of a shake on the beats of the music under the clip.
    fn shake_on_beat(&self, clip: &Clip, cx: &mut Context<Self>) -> Option<Div> {
        let camera = clip.camera.clone()?;
        if camera.kind != CameraKind::Shake {
            return None;
        }
        let video = self.session.read(cx).video();
        let placed = video.placed_clip(clip.clip_id)?;
        let span = placed.start..placed.start + clip.duration;
        let music = video.music.iter().find(|music| {
            !music.is_voice && music.start < span.end && span.start < music.start + music.duration
        });
        let note = |text| div().text_color(theme::muted()).child(text);
        let Some(music) = music else {
            let text = tr(
                "Add music under the clip to shake on its beat",
                "Добавьте музыку под клип, чтобы трясти по долям",
            );
            return Some(div().child(note(text)));
        };

        let is_on = !camera.shakes.is_empty();
        let (clip_id, music_id) = (clip.clip_id, music.music_id);
        let on_switch = cx.listener(move |view, _, window, cx| {
            let camera = Camera {
                shakes: Vec::new(),
                ..camera.clone()
            };
            if is_on {
                let video_id = view.session.read(cx).video_id();
                let camera = Some(camera);
                let operation = Operation::SetClipCamera {
                    video_id,
                    clip_id,
                    camera,
                };
                view.apply(operation, window, cx);
            } else {
                view.shake_to(clip_id, music_id, camera, window, cx);
            }
        });
        let row = switch_row(
            "camera-on-beat",
            tr("On the beat", "По долям музыки"),
            is_on,
            None::<Div>,
            on_switch,
        );
        let follows = tr(
            "Moving the music does not move the jolts: switch off and on again",
            "Перенос музыки не двигает толчки: выключите и включите снова",
        );

        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(row)
                .children(is_on.then(|| note(follows))),
        )
    }

    /// Finds the beats off the main thread and gives the shake their times.
    fn shake_to(
        &self,
        clip_id: ClipId,
        music_id: MusicId,
        camera: Camera,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx);
        let folder = session.folder().to_owned();
        let project = session.project().clone();
        let video_id = session.video_id();

        cx.spawn_in(window, async move |view, cx| {
            let looked = project.clone();
            let beats = cx
                .background_spawn(async move { cut::beats(&folder, &looked, video_id, music_id) })
                .await;
            view.update_in(cx, |view, window, cx| {
                let video = view.session.read(cx).video();
                let music = video.music.iter().find(|music| music.music_id == music_id);
                let shakes = music
                    .zip(music.and_then(|music| project.media(music.media_id)))
                    .zip(beats.ok())
                    .map(|((music, media), beats)| {
                        shake_times(video, clip_id, music, media.time_base, &beats)
                    })
                    .unwrap_or_default();
                if shakes.is_empty() {
                    let text = tr(
                        "No clear beat under this clip. Choose other music",
                        "Под этим клипом нет ясных долей. Выберите другую музыку",
                    );
                    view.session.update(cx, |session, cx| {
                        session.message = Some(text.to_owned());
                        cx.notify();
                    });
                    return;
                }
                let camera = Some(Camera { shakes, ..camera });
                let operation = Operation::SetClipCamera {
                    video_id,
                    clip_id,
                    camera,
                };
                view.apply(operation, window, cx);
            })
        })
        .detach();
    }

    fn keyframe_rows(&self, subject: &Subject, target: Target, cx: &mut Context<Self>) -> Rows {
        let panel = section(tr("Keyframes", "Ключевые кадры"), &self.scroll);
        let session = self.session.read(cx);
        let Some((start, duration, keyframes)) = session.keyframes(target) else {
            return panel;
        };
        let at = session.playback.read(cx).frame() - start;
        if !(0..duration).contains(&at) {
            return panel.child(tr(
                "Move the playhead onto the clip",
                "Поставьте бегунок на клип",
            ));
        }
        let volume = match subject {
            Subject::Clip(clip) => clip.volume_percent,
            Subject::Overlay(overlay) => overlay.volume_percent,
            Subject::Music(_) => return panel,
        };
        let [(_, x), (_, y), (_, scale), (_, rotation), (_, opacity)] = subject.motion();
        let mut properties = vec![
            (
                Property::CenterX,
                "keyframe-x",
                tr("Position X", "Положение X"),
                x,
            ),
            (
                Property::CenterY,
                "keyframe-y",
                tr("Position Y", "Положение Y"),
                y,
            ),
            (
                Property::ScalePercent,
                "keyframe-scale",
                tr("Scale", "Масштаб"),
                scale,
            ),
            (
                Property::RotationDegrees,
                "keyframe-rotation",
                tr("Rotation", "Поворот"),
                rotation,
            ),
            (
                Property::OpacityPercent,
                "keyframe-opacity",
                tr("Transparency", "Прозрачность"),
                opacity,
            ),
            (
                Property::VolumePercent,
                "keyframe-volume",
                tr("Volume", "Громкость"),
                volume as i32,
            ),
        ];
        if let Subject::Clip(clip) = subject {
            let mut color = clip.color;
            let channels = [
                (Property::Brightness, "keyframe-brightness"),
                (Property::Contrast, "keyframe-contrast"),
                (Property::Temperature, "keyframe-temperature"),
                (Property::Saturation, "keyframe-saturation"),
            ];
            properties.extend(channels.into_iter().zip(BASIC).map(
                |((property, id), (_, label, field))| {
                    (property, id, label.text(), *field(&mut color))
                },
            ));
        }

        let subject = Rc::new(subject.clone());
        panel.children(properties.into_iter().map(|(property, id, label, still)| {
            let range = property.range_for(target);
            let (min, max) = (*range.start(), *range.end());
            let value = value_at(keyframes, property, at, still as f32).round() as i32;
            let display = match property {
                Property::CenterX | Property::CenterY => {
                    let number = format!("{:.1}", f64::from(value) / THOUSANDTHS_PER_PERCENT);
                    format!("{} %", decimal(number))
                }
                Property::OpacityPercent => format!("{} %", max - value),
                Property::ScalePercent | Property::VolumePercent => {
                    format!("{value} %")
                }
                Property::RotationDegrees => format!("{value}°"),
                _ => signed(value),
            };
            if !range.contains(&value) {
                return row(label).gap_2().child(display).child(
                    div()
                        .text_color(theme::muted())
                        .child(tr("◇ Outside keyframe range", "◇ Вне диапазона")),
                );
            }
            let slider_value = move |value| {
                if property == Property::OpacityPercent {
                    max - value
                } else {
                    value
                }
            };
            let has_keyframe = keyframes
                .iter()
                .any(|key| key.at == at && key.property == property);
            let is_animated = keyframes.iter().any(|key| key.property == property);
            let subject = subject.clone();
            let change = move |value, session: &Session| {
                let mut keyframes = session
                    .keyframes(target)
                    .map_or_else(Vec::new, |(_, _, keys)| keys.to_vec());
                keyframes.retain(|key| key.at != at || key.property != property);
                if let Some(value) = value {
                    keyframes.push(Keyframe {
                        at,
                        property,
                        value,
                    });
                }
                Operation::SetKeyframes {
                    video_id: session.video_id(),
                    target,
                    keyframes,
                }
            };
            let slider = self.slider(
                id,
                label,
                display,
                (slider_value(value) - min) as f32 / (max - min) as f32,
                min < 0,
                move |position, session| {
                    let value = slider_value(min + ((max - min) as f32 * position).round() as i32);
                    if !is_animated
                        && let Some(operation) =
                            subject.set_motion_value(session.video_id(), target, property, value)
                    {
                        return operation;
                    }
                    change(Some(value), session)
                },
            );
            let action = if has_keyframe {
                tr("Remove keyframe", "Удалить ключевой кадр")
            } else {
                tr("Add keyframe", "Добавить ключевой кадр")
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(slider.flex_1().min_w_0())
                .child(
                    plain_button(
                        ("keyframe-toggle", property as usize),
                        format!("{action} · {label}"),
                    )
                    .aria_selected(has_keyframe)
                    .child(if has_keyframe { "◆" } else { "◇" })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        let operation =
                            change((!has_keyframe).then_some(value), view.session.read(cx));
                        view.apply(operation, window, cx);
                    })),
                )
        }))
    }

    fn frame(
        &self,
        subject: &Subject,
        target: Target,
        media: &Media,
        cx: &mut Context<Self>,
    ) -> Rows {
        let placement = subject.placement();
        let scale = match subject {
            Subject::Overlay(overlay) => overlay.scale_percent,
            _ => placement.scale_percent.unwrap_or(100),
        };
        let size = self.placed(
            (target, placement),
            ("frame-scale", tr("Scale", "Масштаб")),
            format!("{scale} %"),
            (scale as f32 - MIN_SCALE) / (MAX_SCALE - MIN_SCALE),
            false,
            |placement, position| {
                let scale = MIN_SCALE + position * (MAX_SCALE - MIN_SCALE);
                placement.scale_percent = Some(scale.round() as u32);
            },
        );
        let turn = self.placed(
            (target, placement),
            ("frame-turn", tr("Rotation", "Поворот")),
            format!("{}°", placement.rotation_degrees),
            (placement.rotation_degrees as f32 + MAX_TURN) / (2.0 * MAX_TURN),
            true,
            |placement, position| {
                placement.rotation_degrees = (position * 2.0 * MAX_TURN - MAX_TURN).round() as i32;
            },
        );
        let transparency = 100_u32.saturating_sub(placement.opacity_percent);
        let see_through = self.placed(
            (target, placement),
            ("frame-transparency", tr("Transparency", "Прозрачность")),
            format!("{transparency} %"),
            transparency as f32 / 100.0,
            false,
            |placement, position| {
                placement.opacity_percent = 100 - (position * 100.0).round() as u32;
            },
        );

        let framing = match subject {
            Subject::Clip(clip) => {
                let video = self.session.read(cx).video();
                let video_id = video.video_id;
                let frame = (video.width, video.height);
                let source = (media.width, media.height);
                let clip_id = clip.clip_id;
                let background = clip.background;
                let blurred = Some(ClipBackground::Blur);
                let choices = if offers_blur(clip) { 3 } else { 2 };
                let selected = match (placement.is_fitted, background == blurred) {
                    (true, true) => 2,
                    (true, false) => 1,
                    (false, _) => 0,
                };
                let view = cx.weak_entity();
                let choose =
                    move |index, window: &mut Window, cx: &mut App| {
                        let framing = if index == 0 {
                            Framing::Fill
                        } else {
                            Framing::Fit
                        };
                        let Some(placement) = framed(framing, placement, source, frame) else {
                            let _ =
                                view.update(cx, |view, cx| {
                                    view.session.update(cx, |session, cx| {
                                        session.message = Some(tr(
                                    "This crop exceeds the limits for filling the frame.",
                                    "Эта обрезка превышает пределы заполнения кадра.",
                                ).into());
                                        cx.notify();
                                    });
                                });
                            return;
                        };
                        let mut operations = vec![Operation::SetPlacement {
                            video_id,
                            target,
                            placement,
                        }];
                        let new_background = if index == 2 {
                            blurred
                        } else {
                            background.filter(|value| Some(*value) != blurred)
                        };
                        if new_background != background {
                            operations.push(Operation::SetClipBackground {
                                video_id,
                                clip_id,
                                background: new_background,
                            });
                        }
                        let _ = view.update(cx, |view, cx| {
                            view.apply(Operation::Batch { operations }, window, cx);
                        });
                    };
                Some(Segmented::new(
                    "clip-framing",
                    [
                        tr("Fill", "Заполнить"),
                        tr("Fit", "Вписать"),
                        tr("Blur", "Размыть фон"),
                    ]
                    .into_iter()
                    .take(choices),
                    selected,
                    choose,
                ))
            }
            _ => None,
        };
        section(tr("Frame", "Кадр"), &self.scroll)
            .children(framing)
            .child(size)
            .child(turn)
            .child(see_through)
    }

    /// What is used less often, closed until the person asks for it.
    fn more(
        &self,
        subject: &Subject,
        target: Target,
        media: &Media,
        has_gaps: bool,
        cx: &mut Context<Self>,
    ) -> Rows {
        let is_open = IS_MORE_OPEN.load(Ordering::Relaxed);
        let name = tr("More", "Ещё");
        let chevron = if is_open {
            "chevron-down"
        } else {
            "chevron-right"
        };
        let header = plain_button("more", name)
            .aria_expanded(is_open)
            .justify_between()
            .h(px(32.0))
            .on_click(cx.listener(move |_, _, _, cx| {
                IS_MORE_OPEN.store(!is_open, Ordering::Relaxed);
                cx.notify();
            }))
            .child(heading(name))
            .child(icon(chevron, px(14.0), theme::muted()));
        let more = rows("more", &self.scroll)
            .flex()
            .flex_col()
            .py(px(8.0))
            .child(header);
        if !is_open {
            return more;
        }

        let video_id = self.session.read(cx).video_id();
        let placement = subject.placement();
        let changed = |placement: Placement| Operation::SetPlacement {
            video_id,
            target,
            placement,
        };
        let mirror = self.switch(
            "frame-mirror",
            tr("Mirror", "Отразить"),
            placement.is_mirrored,
            None,
            changed(Placement {
                is_mirrored: !placement.is_mirrored,
                ..placement
            }),
            cx,
        );
        let corners = self.placed(
            (target, placement),
            ("frame-corners", tr("Corners", "Углы")),
            format!("{} %", placement.corner_percent),
            placement.corner_percent as f32 / 100.0,
            false,
            |placement, position| {
                placement.corner_percent = (position * 100.0).round() as u32;
            },
        );
        let border_chip = placement.border.map(|border| {
            let name = tr("Border color", "Цвет рамки");
            let face = color_circle(rgb(border.color));
            picker_chip(&self.colors[Paint::Border as usize], name, face)
        });
        let border = self.switch(
            "frame-border",
            tr("Border", "Рамка"),
            placement.border.is_some(),
            border_chip,
            changed(Placement {
                border: placement.border.is_none().then_some(Border {
                    width: USUAL_BORDER_WIDTH,
                    color: WHITE,
                }),
                ..placement
            }),
            cx,
        );
        let border_width = placement.border.map(|border| {
            self.placed(
                (target, placement),
                ("frame-border-width", tr("Width", "Ширина")),
                border.width.to_string(),
                border.width as f32 / MAX_BORDER_WIDTH,
                false,
                |placement, position| {
                    let width = (position * MAX_BORDER_WIDTH).round() as u32;
                    placement.border = placement.border.map(|border| Border { width, ..border });
                },
            )
        });
        // A shadow of a picture with holes is not drawn right yet.
        let has_holes = subject.green_screen().is_some()
            || media.file.extension().is_some_and(|extension| {
                ["png", "gif", "webp"]
                    .iter()
                    .any(|with_alpha| extension.eq_ignore_ascii_case(with_alpha))
            });
        let shadow = (!has_holes).then(|| {
            self.switch(
                "frame-shadow",
                tr("Shadow", "Тень"),
                placement.has_shadow,
                None,
                changed(Placement {
                    has_shadow: !placement.has_shadow,
                    ..placement
                }),
                cx,
            )
        });
        let crop = placement.crop.unwrap_or_default();
        let crops = CROP_SIDES.map(|(id, name, side)| {
            let mut shown = crop;
            let (value, _) = side(&mut shown);
            let value = *value;
            self.placed(
                (target, placement),
                (id, name.text()),
                format!("{} %", value / 10),
                value as f32 / MAX_CROPPED as f32,
                false,
                move |placement, position| {
                    let mut crop = placement.crop.unwrap_or_default();
                    let (value, opposite) = side(&mut crop);
                    let wanted = (position * MAX_CROPPED as f32).round() as u32;
                    *value = wanted.min(MAX_CROPPED.saturating_sub(opposite));
                    placement.crop = (crop != Crop::default()).then_some(crop);
                },
            )
        });

        let background = match subject {
            Subject::Clip(clip) if has_gaps || clip.green_screen.is_some() => {
                Some(self.background(clip, cx))
            }
            _ => None,
        };

        more.child(mirror)
            .child(corners)
            .child(border)
            .children(border_width)
            .children(shadow)
            .child(subheading(tr("Crop", "Обрезка")))
            .children(crops)
            .children(background)
    }

    fn background(&self, clip: &Clip, cx: &mut Context<Self>) -> Div {
        let session = self.session.read(cx);
        let video_id = session.video_id();
        let clip_id = clip.clip_id;
        let offers_blur = offers_blur(clip);
        let mut options = vec![
            tr("Black", "Чёрный"),
            tr("Blur", "Размытие"),
            tr("Color", "Цвет"),
        ];
        if !offers_blur {
            options.remove(1);
        }
        let selected = match clip.background {
            None => 0,
            Some(ClipBackground::Blur) if offers_blur => 1,
            Some(ClipBackground::Color { .. }) => options.len() - 1,
            Some(ClipBackground::Blur | ClipBackground::Image { .. }) => usize::MAX,
        };
        let view = cx.weak_entity();
        let choose = move |index: usize, window: &mut Window, cx: &mut App| {
            let background = match index {
                0 => None,
                1 if offers_blur => Some(ClipBackground::Blur),
                _ => Some(ClipBackground::Color { color: BLACK }),
            };
            let operation = Operation::SetClipBackground {
                video_id,
                clip_id,
                background,
            };
            let _ = view.update(cx, |view, cx| view.apply(operation, window, cx));
        };
        let chip = match clip.background {
            Some(ClipBackground::Color { color }) => {
                let name = tr("Background color", "Цвет фона");
                let face = color_circle(rgb(color));
                Some(picker_chip(
                    &self.colors[Paint::Background as usize],
                    name,
                    face,
                ))
            }
            _ => None,
        };

        let project = session.project().clone();
        let chosen = clip.background.and_then(|background| match background {
            ClipBackground::Image { media_id } => Some(media_id),
            _ => None,
        });
        let label = chosen.and_then(|id| project.media(id)).map_or_else(
            || tr("Choose a picture", "Выбрать картинку").to_owned(),
            |media| media.name.clone(),
        );
        let view = cx.weak_entity();
        let picture = Button::new("background-image")
            .ghost()
            .label(label)
            .dropdown_menu(move |menu, _, _| {
                let mut pictures = project
                    .media
                    .iter()
                    .filter(|media| media.kind == MediaKind::Image)
                    .peekable();
                if pictures.peek().is_none() {
                    return menu.item(
                        PopupMenuItem::new(tr(
                            "No pictures in this project",
                            "В проекте нет картинок",
                        ))
                        .disabled(true),
                    );
                }
                pictures.fold(
                    menu.scrollable(true).max_h(px(BACKGROUND_MENU_HEIGHT)),
                    |menu, media| {
                        let media_id = media.media_id;
                        let view = view.clone();
                        menu.item(
                            PopupMenuItem::new(media.name.clone())
                                .checked(chosen == Some(media_id))
                                .on_click(move |_, window, cx| {
                                    let operation = Operation::SetClipBackground {
                                        video_id,
                                        clip_id,
                                        background: Some(ClipBackground::Image { media_id }),
                                    };
                                    let _ = view
                                        .update(cx, |view, cx| view.apply(operation, window, cx));
                                }),
                        )
                    },
                )
            });
        div()
            .flex()
            .flex_col()
            .child(subheading(tr("Behind the clip", "Позади клипа")))
            .child(Segmented::new("clip-background", options, selected, choose))
            .children(chip.map(|chip| row(tr("Color", "Цвет")).child(chip)))
            .child(row(tr("Picture", "Картинка")).child(picture))
    }

    fn sound(&self, subject: &Subject, cx: &mut Context<Self>) -> Rows {
        let video_id = self.session.read(cx).video_id();
        let (percent, max) = match subject {
            Subject::Clip(clip) => (clip.volume_percent, MAX_VOLUME),
            Subject::Overlay(overlay) => (overlay.volume_percent, MAX_VOLUME),
            Subject::Music(music) => (music.volume_percent, MAX_MUSIC_VOLUME),
        };
        let changed = subject.clone();
        let volume = self.slider(
            "sound-volume",
            tr("Volume", "Громкость"),
            format!("{percent} %"),
            percent as f32 / max,
            false,
            move |position, session| {
                let volume_percent = (position * max).round() as u32;
                let video_id = session.video_id();
                match &changed {
                    Subject::Clip(clip) => Operation::SetClipVolume {
                        video_id,
                        clip_id: clip.clip_id,
                        volume_percent,
                    },
                    Subject::Overlay(overlay) => Operation::UpdateOverlay {
                        video_id,
                        overlay: Overlay {
                            volume_percent,
                            ..overlay.clone()
                        },
                    },
                    Subject::Music(music) => Operation::SetMusicVolume {
                        video_id,
                        music_id: music.music_id,
                        volume_percent,
                    },
                }
            },
        );
        let switches = match subject {
            Subject::Clip(clip) => vec![self.switch(
                "sound-mute",
                tr("No sound", "Без звука"),
                clip.is_muted,
                None,
                Operation::SetClipMuted {
                    video_id,
                    clip_id: clip.clip_id,
                    is_muted: !clip.is_muted,
                },
                cx,
            )],
            Subject::Overlay(_) => Vec::new(),
            Subject::Music(music) => {
                let is_voice = self.switch(
                    "sound-voice",
                    tr("This is a voice", "Это голос"),
                    music.is_voice,
                    None,
                    Operation::UpdateMusic {
                        video_id,
                        music: MusicClip {
                            is_voice: !music.is_voice,
                            ..music.clone()
                        },
                    },
                    cx,
                );
                let is_ducked = (!music.is_voice).then(|| {
                    self.switch(
                        "sound-ducked",
                        tr("Quieter under a voice", "Тише под голосом"),
                        music.is_ducked,
                        None,
                        Operation::UpdateMusic {
                            video_id,
                            music: MusicClip {
                                is_ducked: !music.is_ducked,
                                ..music.clone()
                            },
                        },
                        cx,
                    )
                });
                let video = self.session.read(cx).video();
                // Turned on, it travels with the clip under its start.
                let under = video.clip_at(music.start).map(|placed| placed.clip.clip_id);
                let is_anchored = music.anchor_clip_id.is_some();
                let anchored = self.switch(
                    "sound-anchor",
                    tr("Moves with the clip", "Ездит с клипом"),
                    is_anchored,
                    None,
                    Operation::UpdateMusic {
                        video_id,
                        music: MusicClip {
                            anchor_clip_id: under.filter(|_| !is_anchored),
                            ..music.clone()
                        },
                    },
                    cx,
                );
                is_ducked.into_iter().chain([is_voice, anchored]).collect()
            }
        };
        let (item, is_denoised) = match subject {
            Subject::Clip(clip) => (SoundItem::ClipId(clip.clip_id), clip.is_denoised),
            Subject::Overlay(overlay) => (
                SoundItem::OverlayId(overlay.overlay_id),
                overlay.is_denoised,
            ),
            Subject::Music(music) => (SoundItem::MusicId(music.music_id), music.is_denoised),
        };
        let denoise = self.switch(
            "sound-denoise",
            tr("Remove noise", "Убрать шум"),
            is_denoised,
            None,
            Operation::SetDenoised {
                video_id,
                item,
                is_denoised: !is_denoised,
            },
            cx,
        );

        // Points take the place of the one volume.
        let volume = match subject {
            Subject::Music(music) if !music.keyframes.is_empty() => div()
                .text_color(theme::muted())
                .child(tr("The points set the volume", "Громкость задают точки")),
            _ => volume,
        };
        let points = match subject {
            Subject::Music(music) => self.points(music, cx),
            _ => Vec::new(),
        };

        let detach = match subject {
            Subject::Clip(clip) if !clip.is_muted => Some(self.detach(clip, cx)),
            _ => None,
        };

        section(tr("Sound", "Звук"), &self.scroll)
            .child(volume)
            .children(switches)
            .child(denoise)
            .children(points)
            .children(detach)
    }

    fn detach(&self, clip: &Clip, cx: &mut Context<Self>) -> Div {
        let video_id = self.session.read(cx).video_id();
        // A sound of its own has no speed, so it could not sound the same.
        let can_detach = clip.speed_percent == 100;
        let clip_id = clip.clip_id;
        let button = raised_button("sound-detach", tr("Detach sound", "Отделить звук"))
            .when(!can_detach, |button| button.opacity(0.4))
            .on_click(cx.listener(move |view, _, window, cx| {
                if can_detach {
                    view.apply(
                        Operation::DetachSound {
                            video_id,
                            clip_id,
                            music_id: MusicId::new(),
                        },
                        window,
                        cx,
                    );
                }
            }));
        let hint =
            (!can_detach).then_some(tr("Set the pace to 1× first", "Сначала поставьте темп 1×"));

        div()
            .flex()
            .flex_col()
            .child(div().flex().child(button))
            .children(hint.map(|hint| div().text_color(theme::muted()).child(hint)))
    }

    /// The volume points of music, for a person at the keyboard.
    fn points(&self, music: &MusicClip, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let session = self.session.read(cx);
        let video = session.video();
        let (video_id, rate) = (video.video_id, video.frame_rate);
        let playhead = session.playback.read(cx).frame() - music.start;
        let step = rate.micros_to_frames(POINT_STEP_MICROS).max(1);
        let changed = |keyframes: Vec<Keyframe>| Operation::UpdateMusic {
            video_id,
            music: MusicClip {
                keyframes,
                ..music.clone()
            },
        };

        let point_rows = music.keyframes.iter().enumerate().map(|(index, point)| {
            let micros = rate.frames_to_micros(music.start + point.at);
            let tenth = micros / 100_000 % 10;
            let time = format!("{}{}{tenth}", clock_text(micros / 1_000_000), tr(".", ","));
            let first = index
                .checked_sub(1)
                .map_or(0, |before| music.keyframes[before].at + 1);
            let last = music
                .keyframes
                .get(index + 1)
                .map_or(music.duration, |next| next.at - 1);
            let moves =
                [
                    ("point-earlier", "back", tr("Earlier", "Раньше"), -step),
                    ("point-later", "chevron-right", tr("Later", "Позже"), step),
                ]
                .map(|(id, name, label, by)| {
                    let mut points = music.keyframes.clone();
                    points[index].at = (point.at + by).clamp(first, last.max(first));
                    let operation = changed(points);
                    icon_button((id, index), name, label, theme::text()).on_click(cx.listener(
                        move |view, _, window, cx| view.apply(operation.clone(), window, cx),
                    ))
                });
            let mut rest = music.keyframes.clone();
            rest.remove(index);
            let operation = changed(rest);
            let delete = icon_button(
                ("point-delete", index),
                "trash",
                tr("Remove the point", "Убрать точку"),
                theme::text(),
            )
            .on_click(
                cx.listener(move |view, _, window, cx| view.apply(operation.clone(), window, cx)),
            );
            let music = music.clone();
            let level = self.slider(
                ("point-level", index),
                tr("Level", "Уровень"),
                format!("{} %", point.value),
                point.value as f32 / MAX_MUSIC_VOLUME,
                false,
                move |position, session| {
                    let mut keyframes = music.keyframes.clone();
                    keyframes[index].value = (position * MAX_MUSIC_VOLUME).round() as i32;
                    Operation::UpdateMusic {
                        video_id: session.video_id(),
                        music: MusicClip {
                            keyframes,
                            ..music.clone()
                        },
                    }
                },
            );
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(div().flex_1().child(time))
                        .children(moves)
                        .child(delete),
                )
                .child(level)
        });

        let with_new = with_point(music, playhead);
        let can_add = with_new.is_some();
        let operation = with_new.map(changed);
        let add = raised_button(
            "point-add",
            tr("Add a point at the playhead", "Поставить точку на бегунке"),
        )
        .when(!can_add, |button| button.opacity(0.4))
        .on_click(cx.listener(move |view, _, window, cx| {
            if let Some(operation) = &operation {
                view.apply(operation.clone(), window, cx);
            }
        }));

        let without = changed(Vec::new());
        let remove = (!music.keyframes.is_empty()).then(|| {
            let button = raised_button("points-clear", tr("Remove all points", "Убрать все точки"))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.apply(without.clone(), window, cx);
                }));
            div().flex().child(button)
        });

        let title = subheading(tr("Volume points", "Точки громкости")).into_any_element();
        let add = div().flex().child(add).into_any_element();

        std::iter::once(title)
            .chain(point_rows.map(IntoElement::into_any_element))
            .chain([add])
            .chain(remove.map(IntoElement::into_any_element))
            .collect()
    }

    fn fades(&self, subject: &Subject, frame_rate: FrameRate) -> Rows {
        let (item, fade_in, fade_out, duration) = match subject {
            Subject::Clip(clip) => (
                SoundItem::ClipId(clip.clip_id),
                clip.fade_in,
                clip.fade_out,
                clip.duration,
            ),
            Subject::Overlay(overlay) => (
                SoundItem::OverlayId(overlay.overlay_id),
                overlay.fade_in,
                overlay.fade_out,
                overlay.duration,
            ),
            Subject::Music(music) => (
                SoundItem::MusicId(music.music_id),
                music.fade_in,
                music.fade_out,
                music.duration,
            ),
        };
        let longest = frame_rate
            .micros_to_frames(MAX_FADE_SECONDS * 1_000_000)
            .min(duration)
            .max(1);
        let slider = |id, name, is_start: bool| {
            let frames = if is_start { fade_in } else { fade_out };
            let micros = frame_rate.frames_to_micros(frames);
            let number = decimal(format!("{:.1}", micros as f64 / 1_000_000.0));
            self.slider(
                id,
                name,
                format!("{number} {}", tr("s", "с")),
                frames as f32 / longest as f32,
                false,
                move |position, session| {
                    let frames = (position * longest as f32).round() as i64;
                    let (fade_in, fade_out) = if is_start {
                        (frames, fade_out)
                    } else {
                        (fade_in, frames)
                    };
                    Operation::SetFade {
                        video_id: session.video_id(),
                        item,
                        fade_in,
                        fade_out,
                    }
                },
            )
        };

        section(tr("Start and end", "Начало и конец"), &self.scroll)
            .child(slider("fade-in", tr("Fade in", "Нарастание"), true))
            .child(slider("fade-out", tr("Fade out", "Затухание"), false))
    }

    fn speed(&self, clip: &Clip) -> Rows {
        let clip_id = clip.clip_id;
        // The middle of the slider is the normal speed.
        let position = (clip.speed_percent as f32 / MIN_SPEED).ln() / (MAX_SPEED / MIN_SPEED).ln();
        let speed = self.slider(
            "clip-speed",
            tr("Pace", "Темп"),
            format!("{}×", decimal(f64::from(clip.speed_percent) / 100.0)),
            position,
            false,
            move |position, session| {
                let is_near_normal = (position - NORMAL_SPEED_POSITION).abs() < NORMAL_SPEED_PULL;
                let position = if is_near_normal {
                    NORMAL_SPEED_POSITION
                } else {
                    position
                };
                let speed = MIN_SPEED * (MAX_SPEED / MIN_SPEED).powf(position);
                Operation::SetClipSpeed {
                    video_id: session.video_id(),
                    clip_id,
                    speed_percent: ((speed / SPEED_STEP).round() * SPEED_STEP) as u32,
                }
            },
        );

        section(tr("Speed", "Скорость"), &self.scroll).child(speed)
    }

    fn color(&self, clip: &Clip) -> Rows {
        let clip_id = clip.clip_id;
        let color = clip.color;
        let sliders = BASIC.map(|(id, name, value_of)| {
            let mut shown = color;
            let value = *value_of(&mut shown);
            let text = signed(value);
            let position = (value as f32 + MAX_COLOR_CHANGE) / (2.0 * MAX_COLOR_CHANGE);
            self.slider(
                id,
                name.text(),
                text,
                position,
                true,
                move |position, session| {
                    let mut color = color;
                    *value_of(&mut color) =
                        (position * 2.0 * MAX_COLOR_CHANGE - MAX_COLOR_CHANGE).round() as i32;
                    Operation::SetClipColor {
                        video_id: session.video_id(),
                        clip_id,
                        color,
                    }
                },
            )
        });

        section(tr("Color", "Цвет"), &self.scroll).children(sliders)
    }

    fn green_screen(&self, subject: &Subject, target: Target, cx: &mut Context<Self>) -> Rows {
        let video_id = self.session.read(cx).video_id();
        let screen = subject.green_screen();
        let changed = |green_screen: Option<GreenScreen>| Operation::SetGreenScreen {
            video_id,
            target,
            green_screen,
        };
        let mut toggled = changed(screen.is_none().then_some(GreenScreen::new(USUAL_STRENGTH)));
        // A blurred copy of the clip behind it would bring the screen back.
        if let Subject::Clip(clip) = subject
            && screen.is_none()
            && !clip.is_cut_out
            && clip.background == Some(ClipBackground::Blur)
        {
            let black = Operation::SetClipBackground {
                video_id,
                clip_id: clip.clip_id,
                background: None,
            };
            toggled = Operation::Batch {
                operations: vec![toggled, black],
            };
        }
        let remove = self.switch(
            "screen",
            tr("Remove the background", "Убрать фон"),
            screen.is_some(),
            None,
            toggled,
            cx,
        );
        let section = section(tr("Green screen", "Зелёный фон"), &self.scroll).child(remove);
        let Some(screen) = screen else {
            return section;
        };

        type Set = fn(&mut GreenScreen, u32);
        let amounts: [(&str, &str, u32, Set); 4] = [
            (
                "screen-strength",
                tr("Strength", "Сила"),
                screen.strength,
                |screen, value| screen.strength = value,
            ),
            (
                "screen-softness",
                tr("Softness", "Мягкость"),
                screen.softness.unwrap_or(USUAL_SOFTNESS),
                |screen, value| screen.softness = Some(value),
            ),
            (
                "screen-spill",
                tr("Green cast", "Отсвет"),
                screen.spill.unwrap_or(USUAL_SPILL),
                |screen, value| screen.spill = Some(value),
            ),
            (
                "screen-shrink",
                tr("Edge shrink", "Сжать край"),
                screen.shrink.unwrap_or(0),
                |screen, value| screen.shrink = Some(value),
            ),
        ];
        let sliders = amounts.map(|(id, name, value, set)| {
            self.slider(
                id,
                name,
                value.to_string(),
                value as f32 / 100.0,
                false,
                move |position, session| {
                    let mut screen = screen;
                    set(&mut screen, (position * 100.0).round() as u32);
                    Operation::SetGreenScreen {
                        video_id: session.video_id(),
                        target,
                        green_screen: Some(screen),
                    }
                },
            )
        });

        let is_automatic = screen.color.is_none();
        let automatic_name = tr("Automatic", "Авто");
        let found = changed(Some(GreenScreen {
            color: None,
            ..screen
        }));
        let automatic = plain_button("screen-automatic", automatic_name)
            .aria_selected(is_automatic)
            .h(px(24.0))
            .px(px(8.0))
            .when(is_automatic, |button| button.bg(theme::track()))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.apply(found.clone(), window, cx);
            }))
            .child(automatic_name);
        let face = color_circle(rgb(screen.color.unwrap_or(USUAL_SCREEN)));
        let name = tr("Screen color", "Цвет экрана");
        let own = picker_chip(&self.colors[Paint::Screen as usize], name, face);

        let label = tr("Pick color on video", "Взять цвет с видео");
        let pick = raised_button("pick-screen-color", label).on_click(cx.listener(
            move |view, _, _, cx| {
                view.session.update(cx, |session, cx| {
                    let video = session.video();
                    let frame = session.playback.read(cx).frame();
                    let (media_id, ticks) = match target {
                        Target::ClipId(clip_id) => {
                            let Some(placed) = video.placed_clip(clip_id) else {
                                return;
                            };
                            let clip = placed.clip;
                            let Some(media) = session.project().media(clip.media_id) else {
                                return;
                            };
                            let local = (frame - placed.start).clamp(0, clip.duration - 1);
                            let ticks =
                                clip.source_ticks_at(local, video.frame_rate, media.time_base);
                            (clip.media_id, ticks)
                        }
                        Target::OverlayId(overlay_id) => {
                            let Some(overlay) = video
                                .overlays
                                .iter()
                                .find(|overlay| overlay.overlay_id == overlay_id)
                            else {
                                return;
                            };
                            let Some(media) = session.project().media(overlay.media_id) else {
                                return;
                            };
                            let local = (frame - overlay.start).clamp(0, overlay.duration - 1);
                            let ticks = overlay_ticks(video, media, overlay, local);
                            (overlay.media_id, ticks)
                        }
                    };
                    session.preview_source(media_id, ticks, SAMPLE_SCREEN_HEIGHT, cx);
                    session.screen_pick = Some(target);
                    cx.notify();
                });
            },
        ));
        let label = if self.session.read(cx).compare.is_some() {
            tr("Hide before and after", "Скрыть «до и после»")
        } else {
            tr("Before and after", "До и после")
        };
        let compare = raised_button("compare-background", label).on_click(cx.listener(
            move |view, _, window, cx| {
                if let Target::ClipId(clip_id) = target {
                    super::created::show_clip(&view.session, clip_id, window, cx);
                }
                view.session.update(cx, |session, cx| {
                    if session.compare.take().is_none() {
                        let mut before = session.project().as_ref().clone();
                        let video_id = session.video_id();
                        if let Some(video) = before
                            .videos
                            .iter_mut()
                            .find(|video| video.video_id == video_id)
                        {
                            match target {
                                Target::ClipId(clip_id) => {
                                    if let Some(clip) =
                                        video.clips.iter_mut().find(|clip| clip.clip_id == clip_id)
                                    {
                                        clip.green_screen = None;
                                        clip.background = None;
                                    }
                                }
                                Target::OverlayId(overlay_id) => {
                                    if let Some(overlay) = video
                                        .overlays
                                        .iter_mut()
                                        .find(|overlay| overlay.overlay_id == overlay_id)
                                    {
                                        overlay.green_screen = None;
                                    }
                                }
                            }
                            session.compare = Some(before.into());
                        }
                    }
                    cx.notify();
                });
            },
        ));

        section
            .children(sliders)
            .child(row(tr("Color", "Цвет")).child(automatic).child(own))
            .child(div().flex().flex_col().gap_2().child(pick).child(compare))
    }
}

impl Render for ClipProperties {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scrolled = |content| super::panel::scrolled("clip-properties", &self.scroll, content);
        let content = div()
            .px(px(24.0))
            .pt(px(4.0))
            .pb(px(24.0))
            .text_size(px(13.0));
        let Some(subject) = self.subject(cx) else {
            return scrolled(content);
        };

        let session = self.session.read(cx);
        let video = session.video();
        let media_id = match &subject {
            Subject::Clip(clip) => clip.media_id,
            Subject::Overlay(overlay) => overlay.media_id,
            Subject::Music(music) => music.media_id,
        };
        let Some(media) = session.project().media(media_id).cloned() else {
            return scrolled(content);
        };
        let frame_rate = video.frame_rate;
        let has_gaps = match &subject {
            Subject::Clip(clip) => {
                let source = (media.width, media.height);
                !clip_covers(clip, video.frame_rate, source, video.width, video.height)
            }
            _ => false,
        };

        let target = subject.target();
        let content = content.when(target.is_some(), |content| {
            let view = cx.weak_entity();
            let tabs = Segmented::new(
                "clip-property-tabs",
                [tr("Frame", "Кадр"), tr("Motion", "Движение")],
                usize::from(self.shows_motion),
                move |index, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        view.shows_motion = index == 1;
                        cx.notify();
                    });
                },
            );
            content.child(revealed("clip-tabs", &self.scroll, tabs))
        });
        if self.shows_motion
            && let Some(target) = target
        {
            let camera = match &subject {
                Subject::Clip(clip) => Some(self.camera(clip, cx)),
                _ => None,
            };
            return scrolled(
                content
                    .children(camera)
                    .child(self.keyframe_rows(&subject, target, cx)),
            );
        }

        let content =
            if matches!(subject, Subject::Clip(_)) && !session.settings_targets().is_empty() {
                let label = tr(
                    "Copy settings to selected clips",
                    "Копировать на выбранные клипы",
                );
                let copy = raised_button("copy-clip-settings", label)
                    .self_start()
                    .mt(px(12.0))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.session
                            .update(cx, |session, cx| session.copy_settings(window, cx));
                    }));
                content.child(revealed("clip-copy", &self.scroll, copy))
            } else {
                content
            };
        if let Subject::Overlay(overlay) = &subject
            && let Some(sticker) = overlay.sticker
            && let Some(target) = target
        {
            let sections = self.sticker(overlay, sticker, target, &media, cx);
            return scrolled(content.children(ruled(sections)));
        }

        let mut sections = Vec::new();
        if let Some(target) = target {
            sections.push(self.frame(&subject, target, &media, cx));
        }
        if media.has_audio {
            sections.push(self.sound(&subject, cx));
            sections.push(self.fades(&subject, frame_rate));
        }
        if let Subject::Clip(clip) = &subject {
            sections.push(self.speed(clip));
            sections.push(self.color(clip));
        }
        if let Some(target) = target {
            sections.push(self.more(&subject, target, &media, has_gaps, cx));
            sections.push(self.green_screen(&subject, target, cx));
        }
        scrolled(content.children(ruled(sections)))
    }
}

/// A blurred copy of a clip with a green screen shows the green again; a cut-out has no screen.
fn offers_blur(clip: &Clip) -> bool {
    clip.green_screen.is_none() || clip.is_cut_out
}

/// The sections with a line between each two.
fn ruled(sections: Vec<Rows>) -> impl Iterator<Item = Rows> {
    let last = sections.len().saturating_sub(1);
    sections
        .into_iter()
        .enumerate()
        .map(move |(index, section)| {
            section.when(index < last, |section| {
                section.border_b_1().border_color(theme::line())
            })
        })
}

/// The points with one more at `at`, as loud as the sound is there.
fn with_point(music: &MusicClip, at: i64) -> Option<Vec<Keyframe>> {
    let is_taken = music.keyframes.iter().any(|point| point.at == at);
    if !(0..=music.duration).contains(&at) || is_taken {
        return None;
    }
    let value = value_at(
        &music.keyframes,
        Property::VolumePercent,
        at,
        music.volume_percent as f32,
    );
    let mut points = music.keyframes.clone();
    let index = points.partition_point(|point| point.at < at);
    points.insert(
        index,
        Keyframe {
            at,
            property: Property::VolumePercent,
            value: value.round() as i32,
        },
    );

    Some(points)
}

/// A volume point of the selected sound under the playhead.
pub(super) fn point_at_playhead(session: &Session, cx: &App) -> Option<Operation> {
    let music = session.selected_music()?;
    let keyframes = with_point(music, session.playback.read(cx).frame() - music.start)?;

    Some(Operation::UpdateMusic {
        video_id: session.video_id(),
        music: MusicClip {
            keyframes,
            ..music.clone()
        },
    })
}

/// Keyframes that hold the selected picture as it is under the playhead.
pub(super) fn keyframe_at_playhead(session: &Session, cx: &App) -> Option<Operation> {
    let subject = session
        .selected_clip()
        .map(|placed| Subject::Clip(placed.clip.clone()))
        .or_else(|| session.selected_overlay().cloned().map(Subject::Overlay))?;
    let target = subject.target()?;
    let (start, duration, keyframes) = session.keyframes(target)?;
    let at = session.playback.read(cx).frame() - start;
    if !(0..duration).contains(&at) {
        return None;
    }

    let mut after = keyframes.to_vec();
    for (property, still) in subject.motion() {
        let value = value_at(keyframes, property, at, still as f32).round() as i32;
        let is_keyed = keyframes
            .iter()
            .any(|key| key.at == at && key.property == property);
        if !is_keyed && property.range_for(target).contains(&value) {
            after.push(Keyframe {
                at,
                property,
                value,
            });
        }
    }

    (after.len() > keyframes.len()).then(|| Operation::SetKeyframes {
        video_id: session.video_id(),
        target,
        keyframes: after,
    })
}

fn heading(name: &'static str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(name)
}

fn subheading(name: &'static str) -> Div {
    heading(name).mt(px(12.0)).mb(px(8.0))
}

fn section(name: &'static str, scroll: &ScrollHandle) -> Rows {
    rows(name, scroll)
        .flex()
        .flex_col()
        .py(px(12.0))
        .child(heading(name).mb(px(8.0)))
}
