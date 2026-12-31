use editor_core::{
    MAX_FRAME_SIDE, MIN_FRAME_SIDE, Operation, PORTRAIT_FRAME, Platform, PlatformRules,
    SQUARE_FRAME, TALL_FRAME, WIDE_FRAME,
};
use gpui::{
    App, AppContext, Bounds, Context, Div, Entity, FocusHandle, Focusable, Global,
    InteractiveElement, IntoElement, ParentElement, Pixels, Point, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, accesskit::Toggled, div, fill, point,
    px, size,
};
use gpui_component::input::{Input, InputEvent, InputState};

use super::export_fields::{CONTROL_WIDTH, Choice, ChoiceField, OpenList};
use crate::language::{Language, tr};
use crate::parts::{button, icon};
use crate::session::Session;
use crate::settings::Settings;
use crate::theme;

const PRESETS: [(u32, u32); 3] = [TALL_FRAME, PORTRAIT_FRAME, SQUARE_FRAME];
const AS_VIDEO_ROW: usize = 0;
const MAX_RATIO_TERM: u32 = 32;
const FRAME_WIDTH: f32 = 188.0;
const LIST_WIDTH: f32 = 300.0;
const ITEM_HEIGHT: f32 = 40.0;
const CIRCLES: u16 = 4;

/// Whether the preview draws the platform's interface over the picture.
#[derive(Default)]
struct ShowsInterface(bool);

impl Global for ShowsInterface {}

/// What the preview draws over the picture, when the person asked for it or holds something for the
/// frame over it.
pub fn shown_rules(platform: Option<Platform>, is_held: bool, cx: &App) -> Option<PlatformRules> {
    let is_shown = is_held
        || cx
            .try_global::<ShowsInterface>()
            .is_some_and(|shows| shows.0);
    let platform = platform.filter(|_| is_shown)?;
    Some(cx.global::<Settings>().platforms.rules(platform))
}

/// Where on the picture the viewer's poll or link goes.
pub fn sticker_place(place: Bounds<Pixels>, rules: PlatformRules) -> Option<Bounds<Pixels>> {
    let (from, to) = rules.sticker_place?;
    let share = |length: Pixels, percent: u32| length * (percent as f32 / 100.0);
    let left = share(place.size.width, rules.left_percent);

    Some(Bounds::new(
        place.origin + point(left, share(place.size.height, from)),
        size(
            place.size.width - left - share(place.size.width, rules.right_percent),
            share(place.size.height, to - from),
        ),
    ))
}

/// The place with its name, over the preview. `origin` is where the preview lays its children.
pub fn sticker_box(bounds: Bounds<Pixels>, origin: Point<Pixels>) -> Div {
    let name = div()
        .rounded(px(4.0))
        .px_1()
        .text_size(px(11.0))
        .text_color(theme::white())
        .bg(theme::background().opacity(0.8))
        .child(tr("Poll or link", "Опрос или ссылка"));

    div()
        .absolute()
        .left(bounds.left() - origin.x)
        .top(bounds.top() - origin.y)
        .w(bounds.size.width)
        .h(bounds.size.height)
        .flex()
        .items_start()
        .p(px(2.0))
        .border_1()
        .border_dashed()
        .border_color(theme::white().opacity(0.6))
        .rounded(px(6.0))
        .child(name)
}

/// Buttons and lines where the platform puts its own. Painted by the preview only.
pub fn paint_interface(place: Bounds<Pixels>, rules: PlatformRules, window: &mut Window) {
    let (width, height) = (place.size.width, place.size.height);
    let share = |length: Pixels, percent: u32| length * (percent as f32 / 100.0);
    let color = theme::white().opacity(0.4);
    let mut bar = |x: Pixels, y: Pixels, long: Pixels, thick: Pixels| {
        let bounds = Bounds::new(place.origin + point(x, y), size(long, thick));
        window.paint_quad(fill(bounds, color).corner_radii(thick / 2.0));
    };
    let thick = height * 0.012;
    let left = share(width, rules.left_percent);

    bar(
        left,
        share(height, rules.top_percent) * 0.5,
        width - left * 2.0,
        thick / 2.0,
    );
    let bottom = share(height, rules.bottom_percent);
    for (line, long) in [0.3, 0.67, 0.52].into_iter().enumerate() {
        let y = height - bottom * (0.75 - 0.25 * line as f32);
        bar(left, y, width * long, thick);
    }

    let column = share(width, rules.right_percent);
    let diameter = (column * 0.85).min(height * 0.07);
    // A narrow margin means the platform has no column of buttons.
    if rules.right_percent < 8 {
        return;
    }
    for circle in 0..CIRCLES {
        let y = height - bottom - height * 0.105 * f32::from(CIRCLES - circle - 1) - diameter;
        let x = width - column + (column - diameter) / 2.0;
        bar(x, y, diameter, diameter);
        bar(
            x + diameter * 0.2,
            y + diameter + thick / 2.0,
            diameter * 0.6,
            thick / 2.0,
        );
    }
}

pub struct FormatBar {
    session: Entity<Session>,
    focus: FocusHandle,
    open: Option<OpenList>,
    is_own_size: bool,
    sides: [Entity<InputState>; 2],
    _subscriptions: [Subscription; 3],
}

impl FormatBar {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sides = [0, 1].map(|_| cx.new(|cx| InputState::new(window, cx)));
        let on_enter = |bar: &mut Self,
                        _: &Entity<InputState>,
                        event: &InputEvent,
                        window: &mut Window,
                        cx: &mut Context<Self>| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                bar.apply_own_size(window, cx);
            }
        };
        let _subscriptions = [
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.subscribe_in(&sides[0], window, on_enter),
            cx.subscribe_in(&sides[1], window, on_enter),
        ];

        Self {
            session,
            focus: cx.focus_handle().tab_stop(true),
            open: None,
            is_own_size: false,
            sides,
            _subscriptions,
        }
    }

    fn source_frame(&self, cx: &App) -> Option<(u32, u32)> {
        let session = self.session.read(cx);
        session.project().source_frame(session.video())
    }

    /// The frames besides the video's own shape, which has the first row.
    fn presets(&self, cx: &App) -> Vec<(u32, u32)> {
        let own = self.source_frame(cx).map(ratio_name);
        let presets = PRESETS.into_iter().chain([WIDE_FRAME]);

        presets
            .filter(|&frame| Some(ratio_name(frame)) != own)
            .collect()
    }

    fn set_format(
        &mut self,
        (width, height): (u32, u32),
        platform: Option<Platform>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |session, cx| {
            let operation = Operation::SetVideoFormat {
                video_id: session.video_id(),
                width,
                height,
                platform,
            };
            session.apply(operation, window, cx);
        });
    }

    fn apply_own_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let side = |input: &Entity<InputState>| {
            let written = input.read(cx).value().trim().parse::<u32>().ok()?;
            Some(written & !1).filter(|side| (MIN_FRAME_SIDE..=MAX_FRAME_SIDE).contains(side))
        };
        let (Some(width), Some(height)) = (side(&self.sides[0]), side(&self.sides[1])) else {
            let message = match Language::current() {
                Language::English => {
                    format!("Each side must be a number from {MIN_FRAME_SIDE} to {MAX_FRAME_SIDE}")
                }
                Language::Russian => {
                    format!("Нужны числа от {MIN_FRAME_SIDE} до {MAX_FRAME_SIDE} для обеих сторон")
                }
            };
            self.session.update(cx, |session, cx| {
                session.message = Some(message);
                cx.notify();
            });
            return;
        };

        let platform = self.session.read(cx).video().platform;
        self.set_format((width, height), platform, window, cx);
        self.show_sides(window, cx);
    }

    fn show_sides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let video = self.session.read(cx).video();
        for (input, side) in self.sides.clone().iter().zip([video.width, video.height]) {
            input.update(cx, |input, cx| {
                input.set_value(side.to_string(), window, cx);
            });
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A row that changes nothing also ends the warning about a bad own size.
        self.session.update(cx, |session, cx| {
            session.message = None;
            cx.notify();
        });
        let video = self.session.read(cx).video();
        let (size, platform) = ((video.width, video.height), video.platform);

        let presets = self.presets(cx);
        let own_size_row = 1 + presets.len();
        let no_platform_row = own_size_row + 1;

        if index < no_platform_row {
            self.is_own_size = index == own_size_row;
            let chosen = if index == AS_VIDEO_ROW {
                // The row is already chosen for another size of the same shape, which stays.
                let source = self.source_frame(cx);
                source
                    .filter(|&frame| ratio_name(frame) != ratio_name(size))
                    .map(at_least_usual)
            } else {
                presets.get(index - 1).copied()
            };
            if let Some(frame) = chosen {
                self.set_format(frame, platform, window, cx);
            }
        } else {
            let platform = (index - no_platform_row)
                .checked_sub(1)
                .map(|index| Platform::ALL[index]);
            self.set_format(size, platform, window, cx);
        }

        if index == own_size_row {
            self.open = None;
            self.show_sides(window, cx);
            window.focus(&self.sides[0].focus_handle(cx), cx);
            cx.notify();
        } else {
            self.close(window, cx);
        }
    }

    fn toggle(&mut self, selected: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_some() {
            self.close(window, cx);
            return;
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.open = Some(OpenList {
            highlighted: selected,
            focus,
        });
        cx.notify();
    }

    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let video = self.session.read(cx).video();
        let (size, platform) = ((video.width, video.height), video.active_platform());
        let is_wide = video.is_wide();
        let source = self.source_frame(cx);
        let presets = self.presets(cx);
        let own_size_row = 1 + presets.len();
        let no_platform_row = own_size_row + 1;
        let selected = if source.map(ratio_name) == Some(ratio_name(size)) {
            AS_VIDEO_ROW
        } else {
            let preset = presets.iter().position(|&frame| frame == size);
            preset.map_or(own_size_row, |index| 1 + index)
        };

        let mut choices = vec![Choice {
            label: match source {
                Some(frame) => format!(
                    "{}, {}",
                    tr("As in the video", "Как в видео"),
                    ratio_name(frame)
                )
                .into(),
                None => tr("As in the video", "Как в видео").into(),
            },
            // "Shorts" does not fit on one row beside this label and the check.
            hint: source.and_then(usual_of).map(|frame| {
                let is_vertical = frame == PRESETS[0];
                let text = if is_vertical {
                    "Reels, TikTok"
                } else {
                    hint(frame)
                };
                text.into()
            }),
            ratio: source,
            unavailable: source
                .is_none()
                .then(|| tr("Add a video first", "Сначала добавьте видео").into()),
            ..Default::default()
        }];
        choices.extend(presets.into_iter().map(|frame| Choice {
            label: ratio_name(frame).into(),
            hint: Some(hint(frame).into()),
            ratio: Some(frame),
            ..Default::default()
        }));
        choices.push(Choice {
            label: tr("Own size", "Свой размер").into(),
            ..Default::default()
        });
        choices.push(Choice {
            label: if is_wide {
                "YouTube".into()
            } else {
                tr("No platform", "Без площадки").into()
            },
            starts_group: true,
            ..Default::default()
        });
        choices.extend(Platform::ALL.map(|platform| Choice {
            label: platform.name().into(),
            unavailable: is_wide.then(|| tr("Vertical frame only", "Для вертикального").into()),
            ..Default::default()
        }));
        let platform_row = no_platform_row + platform.map_or(0, |platform| 1 + platform as usize);
        for row in [selected, platform_row] {
            choices[row].is_selected = true;
        }

        let frame = format!("{} {}", tr("Frame", "Кадр"), ratio_name(size));
        let value = match platform {
            Some(platform) => format!("{frame} · {}", platform.name()),
            None if is_wide => format!("{frame} · YouTube"),
            None => frame,
        };
        let bar = cx.entity();
        let (toggled, moved, chosen, closed) = (bar.clone(), bar.clone(), bar.clone(), bar.clone());

        ChoiceField {
            id: "format-field".into(),
            width: FRAME_WIDTH,
            list_width: LIST_WIDTH,
            item_height: ITEM_HEIGHT,
            name: tr("Format and platform", "Формат и площадка"),
            value: value.into(),
            choices,
            is_enabled: true,
            focus: self.focus.clone(),
            open: self.open.clone(),
        }
        .render(
            move |window, cx| {
                toggled.update(cx, |bar, cx| bar.toggle(selected, window, cx));
            },
            move |index, _, cx| {
                moved.update(cx, |bar, cx| {
                    if let Some(list) = &mut bar.open {
                        list.highlighted = index;
                        cx.notify();
                    }
                });
            },
            move |index, window, cx| {
                chosen.update(cx, |bar, cx| bar.choose(index, window, cx));
            },
            move |window, cx| closed.update(cx, |bar, cx| bar.close(window, cx)),
        )
    }
}

/// The preset of the same shape.
fn usual_of(frame: (u32, u32)) -> Option<(u32, u32)> {
    let shape = ratio_name(frame);
    let mut presets = PRESETS.into_iter().chain([WIDE_FRAME]);

    presets.find(|&preset| ratio_name(preset) == shape)
}

/// A small video gets the usual size of its shape, a larger one keeps its own.
fn at_least_usual(frame: (u32, u32)) -> (u32, u32) {
    usual_of(frame)
        .filter(|usual| usual.0 > frame.0)
        .unwrap_or(frame)
}

/// Where a preset is usually posted.
fn hint(preset: (u32, u32)) -> &'static str {
    if preset == PRESETS[0] {
        "Reels, TikTok, Shorts"
    } else if preset == WIDE_FRAME {
        "YouTube"
    } else {
        tr("Post", "Пост")
    }
}

fn ratio_name((width, height): (u32, u32)) -> String {
    let (mut divisor, mut rest) = (width, height);
    while rest != 0 {
        (divisor, rest) = (rest, divisor % rest);
    }
    let (across, down) = (width / divisor.max(1), height / divisor.max(1));
    if across.max(down) > MAX_RATIO_TERM {
        format!("{width} × {height}")
    } else {
        format!("{across}:{down}")
    }
}

impl Render for FormatBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let video = self.session.read(cx).video();
        let platform = video
            .active_platform()
            .filter(|_| video.has_platform_buttons());
        let is_shown = cx
            .try_global::<ShowsInterface>()
            .is_some_and(|shows| shows.0);

        let own_size = self.is_own_size.then(|| {
            div()
                .w(px(CONTROL_WIDTH))
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(div().flex_1().child(Input::new(&self.sides[0])))
                .child("×")
                .child(div().flex_1().child(Input::new(&self.sides[1])))
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(12.0))
            .occlude()
            .child(self.list(cx))
            .children(own_size)
            .children(platform.map(|_| {
                let name = tr("Show its interface", "Интерфейс площадки");
                button("show-interface", name)
                    .aria_toggled(if is_shown {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .h(px(28.0))
                    .px(px(8.0))
                    .gap(px(8.0))
                    .child(icon(
                        if is_shown { "eye" } else { "eye-off" },
                        px(16.0),
                        theme::text(),
                    ))
                    .child(name)
                    .on_click(move |_, _, cx| {
                        cx.set_global(ShowsInterface(!is_shown));
                        cx.refresh_windows();
                    })
            }))
    }
}
