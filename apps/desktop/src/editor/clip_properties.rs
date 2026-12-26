use std::sync::atomic::{AtomicBool, Ordering};

use editor_core::{
    Border, Clip, ClipBackground, Crop, GreenScreen, Media, MusicClip, Operation, Overlay,
    Placement, Rgb, Target,
};
use editor_engine::clip_covers;
use gpui::{
    App, AppContext, Context, Div, Entity, FontWeight, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*, px, rgb,
};
use gpui_component::color_picker::{ColorPickerEvent, ColorPickerState};

use super::color_panel::{BASIC, signed};
use super::look_edits::{BLACK, to_rgb};
use super::property_parts::{History, color_circle, picker_chip, row, switch_row};
use crate::language::{Label, tr};
use crate::parts::{Segmented, SlidePhase, Slider, icon, is_news, plain_button};
use crate::session::Session;
use crate::theme;

const LABEL_WIDTH: f32 = 104.0;
const VALUE_WIDTH: f32 = 46.0;
const MAX_VOLUME: f32 = 200.0;
const MAX_MUSIC_VOLUME: f32 = 100.0;
const MIN_SPEED: f32 = 25.0;
const MAX_SPEED: f32 = 400.0;
const SPEED_STEP: f32 = 5.0;
const MIN_SCALE: f32 = 10.0;
const MAX_SCALE: f32 = 400.0;
const MAX_TURN: f32 = 180.0;
const MAX_COLOR_CHANGE: f32 = 100.0;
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
}

/// The properties of a clip, of an overlay or of music.
pub struct ClipProperties {
    session: Entity<Session>,
    colors: [Entity<ColorPickerState>; PAINTS.len()],
    history: History<usize>,
    _changed: Vec<Subscription>,
}

impl ClipProperties {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let colors = PAINTS.map(|_| cx.new(|cx| ColorPickerState::new(window, cx)));
        let mut shown = None;
        let mut changed = vec![cx.observe_in(&session, window, move |view, _, window, cx| {
            let subject = view.subject(cx);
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
            session,
            colors,
            history: History::default(),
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
        id: &'static str,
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
                    SlidePhase::Start => session.apply(operation, window, cx),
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

    fn frame(&self, subject: &Subject, target: Target) -> Div {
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

        section(tr("Frame", "Кадр"))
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
    ) -> Div {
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
        let more = div().flex().flex_col().py(px(8.0)).child(header);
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
            Subject::Clip(clip) if has_gaps => Some(self.background(clip, cx)),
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
        let video_id = self.session.read(cx).video_id();
        let clip_id = clip.clip_id;
        let selected = match clip.background {
            None => 0,
            Some(ClipBackground::Blur) => 1,
            Some(ClipBackground::Color { .. }) => 2,
            Some(ClipBackground::Image { .. }) => usize::MAX,
        };
        let options = [
            tr("Black", "Чёрный"),
            tr("Blur", "Размытие"),
            tr("Color", "Цвет"),
        ];
        let view = cx.weak_entity();
        let choose = move |index: usize, window: &mut Window, cx: &mut App| {
            let background = match index {
                0 => None,
                1 => Some(ClipBackground::Blur),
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

        div()
            .flex()
            .flex_col()
            .child(subheading(tr("Behind the clip", "Позади клипа")))
            .child(Segmented::new("clip-background", options, selected, choose))
            .children(chip.map(|chip| row(tr("Color", "Цвет")).child(chip)))
    }

    fn sound(&self, subject: &Subject, cx: &mut Context<Self>) -> Div {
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
        let mute = match subject {
            Subject::Clip(clip) => Some(self.switch(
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
            )),
            _ => None,
        };

        section(tr("Sound", "Звук")).child(volume).children(mute)
    }

    fn speed(&self, clip: &Clip) -> Div {
        let clip_id = clip.clip_id;
        // The middle of the slider is the normal speed.
        let position = (clip.speed_percent as f32 / MIN_SPEED).ln() / (MAX_SPEED / MIN_SPEED).ln();
        let speed = self.slider(
            "clip-speed",
            tr("Pace", "Темп"),
            format!("{}×", f64::from(clip.speed_percent) / 100.0),
            position,
            false,
            move |position, session| {
                let speed = MIN_SPEED * (MAX_SPEED / MIN_SPEED).powf(position);
                Operation::SetClipSpeed {
                    video_id: session.video_id(),
                    clip_id,
                    speed_percent: ((speed / SPEED_STEP).round() * SPEED_STEP) as u32,
                }
            },
        );

        section(tr("Speed", "Скорость")).child(speed)
    }

    fn color(&self, clip: &Clip) -> Div {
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

        section(tr("Color", "Цвет")).children(sliders)
    }

    fn green_screen(&self, subject: &Subject, target: Target, cx: &mut Context<Self>) -> Div {
        let video_id = self.session.read(cx).video_id();
        let screen = subject.green_screen();
        let changed = |green_screen: Option<GreenScreen>| Operation::SetGreenScreen {
            video_id,
            target,
            green_screen,
        };
        let remove = self.switch(
            "screen",
            tr("Remove the background", "Убрать фон"),
            screen.is_some(),
            None,
            changed(screen.is_none().then_some(GreenScreen::new(USUAL_STRENGTH))),
            cx,
        );
        let section = section(tr("Green screen", "Зелёный фон")).child(remove);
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

        section
            .children(sliders)
            .child(row(tr("Color", "Цвет")).child(automatic).child(own))
    }
}

impl Render for ClipProperties {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = div()
            .id("clip-properties")
            .size_full()
            .overflow_y_scroll()
            .px(px(24.0))
            .pt(px(4.0))
            .pb(px(24.0))
            .text_size(px(13.0));
        let Some(subject) = self.subject(cx) else {
            return content;
        };

        let session = self.session.read(cx);
        let video = session.video();
        let media_id = match &subject {
            Subject::Clip(clip) => clip.media_id,
            Subject::Overlay(overlay) => overlay.media_id,
            Subject::Music(music) => music.media_id,
        };
        let Some(media) = session.project().media(media_id).cloned() else {
            return content;
        };
        let has_gaps = match &subject {
            Subject::Clip(clip) => {
                let source = (media.width, media.height);
                !clip_covers(clip, video.frame_rate, source, video.width, video.height)
            }
            _ => false,
        };

        let target = subject.target();
        let mut sections = Vec::new();
        if let Some(target) = target {
            sections.push(self.frame(&subject, target));
        }
        if media.has_audio {
            sections.push(self.sound(&subject, cx));
        }
        if let Subject::Clip(clip) = &subject {
            sections.push(self.speed(clip));
            sections.push(self.color(clip));
        }
        if let Some(target) = target {
            sections.push(self.more(&subject, target, &media, has_gaps, cx));
            sections.push(self.green_screen(&subject, target, cx));
        }
        let last = sections.len().saturating_sub(1);

        content.children(sections.into_iter().enumerate().map(|(index, section)| {
            section.when(index < last, |section| {
                section.border_b_1().border_color(theme::line())
            })
        }))
    }
}

fn heading(name: &'static str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(name)
}

fn subheading(name: &'static str) -> Div {
    heading(name).mt(px(12.0)).mb(px(8.0))
}

fn section(name: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .py(px(12.0))
        .child(heading(name).mb(px(8.0)))
}
