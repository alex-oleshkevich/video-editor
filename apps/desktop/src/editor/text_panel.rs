use editor_core::{Operation, ProgressBar, TextLook, Title, TitleId, TitleStyle, TrackKind};
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, IntoElement, ParentElement, Render, ScrollHandle,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription,
    UniformListScrollHandle, Window, canvas, div, prelude::*, px, uniform_list,
};
use gpui_component::input::{InputEvent, InputState};

use super::panel::{labelled_slider, panel_header, slide};
use super::track_heads::track_name;
use super::{PANEL_RIGHT, RAIL_WIDTH};
use crate::language::{Label, tr};
use crate::parts::{
    Segmented, Slider, clock_text, icon, plain_button, revealed, search_field, wide_button,
};
use crate::session::Session;
use crate::theme;

mod stickers;

pub(super) use stickers::sticker_name;

const TITLE_SECONDS: i64 = 3;
const PADDING: f32 = 20.0;
const ROW_HEIGHT: f32 = 42.0;
const TIME_WIDTH: f32 = 40.0;
pub(super) const STYLES: [(TitleStyle, Label); 6] = [
    (TitleStyle::Large, Label("Large", "Крупный")),
    (TitleStyle::Plate, Label("On a plate", "На плашке")),
    (TitleStyle::Spaced, Label("Spaced", "Вразрядку")),
    (TitleStyle::Outline, Label("Outline", "Контур")),
    (
        TitleStyle::Step,
        Label("With a subtitle", "С подзаголовком"),
    ),
    (TitleStyle::Underline, Label("Underlined", "С чертой")),
];

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    New,
    Stickers,
    List,
}

const TABS: [Tab; 3] = [Tab::New, Tab::Stickers, Tab::List];

pub struct TextPanel {
    session: Entity<Session>,
    tab: Tab,
    search: Entity<InputState>,
    rows: UniformListScrollHandle,
    styles_scroll: ScrollHandle,
    stickers_scroll: ScrollHandle,
    _changed: [Subscription; 2],
}

impl TextPanel {
    fn set_progress_bar(
        &self,
        bar: Option<ProgressBar>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |session, cx| {
            session.apply(
                Operation::SetProgressBar {
                    video_id: session.video_id(),
                    bar,
                },
                window,
                cx,
            );
        });
    }

    fn progress_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let video = self.session.read(cx).video();
        let bar = video.progress_bar;
        let default_bar = video.default_progress_bar();
        let toggle = if bar.is_some() {
            tr("Remove progress bar", "Убрать полосу прогресса")
        } else {
            tr("Add progress bar", "Добавить полосу прогресса")
        };
        let warning = bar.is_some() && video.platform.is_some();
        let settings = bar.map(|bar| {
            let heights = [1, 2, 4];
            let colors = [0xff_ffff, 0xff_d34d, 0x78_caff];
            let panel = cx.weak_entity();
            let choose_height = move |index: usize, window: &mut Window, cx: &mut App| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.set_progress_bar(
                        Some(ProgressBar {
                            height_percent: heights[index],
                            ..bar
                        }),
                        window,
                        cx,
                    );
                });
            };
            let panel = cx.weak_entity();
            let choose_color = move |index: usize, window: &mut Window, cx: &mut App| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.set_progress_bar(
                        Some(ProgressBar {
                            color: colors[index],
                            ..bar
                        }),
                        window,
                        cx,
                    );
                });
            };
            let session = self.session.clone();
            let position = tr("Vertical position", "Положение по высоте");
            let slider = Slider::new(
                "progress-position",
                position,
                bar.center_y as f32 / 1000.0,
                move |position, phase, window, cx| {
                    session.update(cx, |session, cx| {
                        let operation = Operation::SetProgressBar {
                            video_id: session.video_id(),
                            bar: Some(ProgressBar {
                                center_y: (position * 1000.0).round() as i32,
                                ..bar
                            }),
                        };
                        slide(session, operation, phase, window, cx);
                    })
                },
            );
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(tr("Bar height", "Высота полосы"))
                .child(Segmented::new(
                    "progress-height",
                    ["1%", "2%", "4%"],
                    heights
                        .iter()
                        .position(|height| *height == bar.height_percent)
                        .unwrap_or(usize::MAX),
                    choose_height,
                ))
                .child(Segmented::new(
                    "progress-color",
                    [
                        tr("White", "Белый"),
                        tr("Gold", "Золотой"),
                        tr("Blue", "Голубой"),
                    ],
                    colors
                        .iter()
                        .position(|color| *color == bar.color)
                        .unwrap_or(usize::MAX),
                    choose_color,
                ))
                .child(labelled_slider(
                    position,
                    format!("{}%", bar.center_y / 10),
                    slider,
                ))
                .child(tr(
                    "Drag the bar to move it",
                    "Перетащите полосу, чтобы переместить её",
                ))
                .when(warning, |element| {
                    element.child(tr(
                        "Platform controls may cover the bar",
                        "Кнопки платформы могут закрыть полосу",
                    ))
                })
        });
        div()
            .py_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                wide_button("toggle-progress-bar", toggle)
                    .child(toggle)
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.set_progress_bar(bar.is_none().then_some(default_bar), window, cx);
                    })),
            )
            .children(settings)
    }

    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("Find text", "Найти текст")));

        Self {
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.subscribe_in(&search, window, |panel, _, event, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => panel.show_next(window, cx),
                    _ => {}
                }),
            ],
            session,
            tab: Tab::New,
            search,
            rows: UniformListScrollHandle::new(),
            styles_scroll: ScrollHandle::new(),
            stickers_scroll: ScrollHandle::new(),
        }
    }

    fn found(&self, cx: &App) -> Vec<TitleId> {
        let wanted = self.search.read(cx).value().to_lowercase();
        let mut titles: Vec<&Title> = self
            .session
            .read(cx)
            .video()
            .titles
            .iter()
            .filter(|title| title.text.to_lowercase().contains(wanted.trim()))
            .collect();
        titles.sort_by_key(|title| title.start);

        titles.into_iter().map(|title| title.title_id).collect()
    }

    fn show(&mut self, title_id: TitleId, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            let titles = &session.video().titles;
            let Some(frame) = titles
                .iter()
                .find(|title| title.title_id == title_id)
                .map(|title| title.settled_frame())
            else {
                return;
            };
            session
                .playback
                .clone()
                .update(cx, |playback, cx| playback.seek(frame, window, cx));
            session.select_title(title_id, cx);
        });
    }

    fn show_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.found(cx);
        let selected = self.selected(cx);
        let after = found
            .iter()
            .position(|title_id| Some(*title_id) == selected)
            .map_or(0, |index| index + 1);
        let Some(&title_id) = found.get(after).or_else(|| found.first()) else {
            return;
        };
        let index = found.iter().position(|other| *other == title_id);
        self.rows
            .scroll_to_item(index.unwrap_or(0), ScrollStrategy::Center);
        self.show(title_id, window, cx);
    }

    fn selected(&self, cx: &App) -> Option<TitleId> {
        let title = self.session.read(cx).selected_title();
        title.map(|title| title.title_id)
    }

    fn row(&self, title_id: TitleId, cx: &mut Context<Self>) -> AnyElement {
        let video = self.session.read(cx).video();
        let Some((index, title)) = video
            .titles
            .iter()
            .enumerate()
            .find(|(_, title)| title.title_id == title_id)
        else {
            return div().h(px(ROW_HEIGHT)).into_any_element();
        };
        let text: SharedString = title.text.replace('\n', " ").into();
        let time = clock_text(video.frame_rate.frames_to_micros(title.start) / 1_000_000);
        let is_selected = self.selected(cx) == Some(title_id);
        let track = track_name(video, TrackKind::Text, title.track);

        plain_button(("title-row", index), text.clone())
            .aria_selected(is_selected)
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(8.0))
            .gap(px(8.0))
            .rounded(px(8.0))
            .when(is_selected, |row| row.bg(theme::raised()))
            .hover(|row| row.bg(theme::raised()))
            .on_click(cx.listener(move |panel, _, window, cx| panel.show(title_id, window, cx)))
            .child(
                div()
                    .w(px(TIME_WIDTH))
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(theme::muted())
                    .child(time),
            )
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(theme::muted())
                    .child(track),
            )
            .into_any_element()
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let found = self.found(cx);
        let note = if self.session.read(cx).video().titles.is_empty() {
            Some(tr(
                "This video has no text yet",
                "В этом видео пока нет текста",
            ))
        } else if found.is_empty() {
            Some(tr("Nothing found", "Ничего не найдено"))
        } else {
            None
        };
        let width = f32::from(PANEL_RIGHT - RAIL_WIDTH) - 2.0 * PADDING;
        let list = uniform_list(
            "titles",
            found.len(),
            cx.processor(move |panel, range: std::ops::Range<usize>, _, cx| {
                found[range]
                    .iter()
                    .map(|title_id| panel.row(*title_id, cx))
                    .collect()
            }),
        )
        .track_scroll(&self.rows)
        .flex_1()
        .min_h_0()
        .mt(px(8.0))
        .px(px(PADDING - 8.0));

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(PADDING))
                    .child(search_field(&self.search, width)),
            )
            .children(note.map(|note| {
                div()
                    .px(px(PADDING))
                    .pt(px(16.0))
                    .text_color(theme::muted())
                    .child(note)
            }))
            .child(list)
            .into_any_element()
    }

    fn add_title(&mut self, style: TitleStyle, window: &mut Window, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            let video = session.video();
            let playhead = session.playback.read(cx).frame();
            let end = video.duration();
            let length = video
                .frame_rate
                .micros_to_frames(TITLE_SECONDS * 1_000_000)
                .min(end);
            if length < 1 {
                return;
            }
            // Near the end the title starts earlier and keeps its length.
            let start = playhead.min(end - length);

            let text = if style == TitleStyle::Step {
                tr("Subtitle\nText", "Подзаголовок\nТекст")
            } else {
                tr("Text", "Текст")
            };
            let title = Title {
                title_id: TitleId::new(),
                start,
                duration: length,
                text: text.into(),
                style,
                center_x: 500,
                center_y: 500,
                scale_percent: 100,
                look: TextLook::default(),
                track: video.free_track(TrackKind::Text, 0, (start, length), &[]),
                animation: Default::default(),
            };
            let title_id = title.title_id;
            let operation = Operation::AddTitle {
                video_id: session.video_id(),
                title,
            };
            session.apply(operation, window, cx);
            // The person types on the picture, so the playhead has to rest on the title.
            session.playback.update(cx, |playback, cx| {
                playback.seek(playhead.clamp(start, end - 1), window, cx);
            });
            session.is_typing_requested = true;
            session.select_title(title_id, cx);
        });
    }

    fn style_tile(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let (style, name) = STYLES[index];

        plain_button(("title-style", index), name.text())
            .w(px(126.0))
            .h(px(96.0))
            .justify_center()
            .bg(theme::raised())
            .hover(|tile| tile.bg(theme::track()))
            .on_click(cx.listener(move |panel, _, window, cx| panel.add_title(style, window, cx)))
            .child(style_sample(style))
            .into_any_element()
    }
}

/// How a style looks, drawn small.
fn style_sample(style: TitleStyle) -> AnyElement {
    let words = |text: &'static str, size: f32, weight: FontWeight| {
        div()
            .text_size(px(size))
            .line_height(px(size * 1.2))
            .font_weight(weight)
            .text_center()
            .child(text)
    };

    match style {
        TitleStyle::Large => words(
            tr("Latte\nat home", "Латте\nдома"),
            20.0,
            FontWeight::SEMIBOLD,
        )
        .into_any_element(),
        TitleStyle::Plate => words(tr("Daily recipe", "Рецепт дня"), 15.0, FontWeight::SEMIBOLD)
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(4.0))
            .bg(theme::white())
            .text_color(theme::black())
            .into_any_element(),
        TitleStyle::Spaced => div()
            .flex()
            .gap(px(3.0))
            .text_size(px(13.0))
            .children(tr("sunrise", "доброе утро").chars().map(|letter| {
                div()
                    .min_w(px(3.0))
                    .child(SharedString::from(letter.to_string()))
            }))
            .into_any_element(),
        TitleStyle::Outline => outline_sample().into_any_element(),
        TitleStyle::Step => div()
            .child(
                words(tr("step one", "шаг первый"), 12.0, FontWeight::NORMAL)
                    .text_color(theme::muted()),
            )
            .child(words(tr("Beans", "Зерно"), 20.0, FontWeight::MEDIUM))
            .into_any_element(),
        TitleStyle::Underline => div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .child(words(
                tr("25 seconds", "25 секунд"),
                18.0,
                FontWeight::MEDIUM,
            ))
            .child(div().w(px(32.0)).h(px(3.0)).bg(theme::white()))
            .into_any_element(),
    }
}

/// GPUI has no text outline: the word is drawn around its place in white, then over it in gray.
fn outline_sample() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |bounds, (), window, cx| {
            let size = px(24.0);
            let mut style = window.text_style();
            style.font_weight = FontWeight::SEMIBOLD;
            let text = SharedString::from(tr("Grind", "Помол"));
            let mut draw = |x: f32, y: f32, color| {
                let run = gpui::TextRun {
                    color,
                    ..style.to_run(text.len())
                };
                let line = window
                    .text_system()
                    .shape_line(text.clone(), size, &[run], None);
                let origin = gpui::point(
                    bounds.center().x - line.width / 2.0 + px(x),
                    bounds.top() + px(y),
                );
                let _ = line.paint(
                    origin,
                    bounds.size.height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            };

            for (x, y) in [
                (-1.0, 0.0),
                (1.0, 0.0),
                (0.0, -1.0),
                (0.0, 1.0),
                (-0.7, -0.7),
                (0.7, -0.7),
                (-0.7, 0.7),
                (0.7, 0.7),
            ] {
                draw(x, y, theme::white());
            }
            draw(0.0, 0.0, theme::raised());
        },
    )
    .w(px(100.0))
    .h(px(30.0))
}

impl TextPanel {
    fn styles(&self, cx: &mut Context<Self>) -> AnyElement {
        let has_clips = !self.session.read(cx).video().clips.is_empty();
        let tiles: Vec<AnyElement> = (0..STYLES.len())
            .map(|index| {
                let tile = self.style_tile(index, cx);
                revealed(("reveal-title-style", index), &self.styles_scroll, tile)
                    .into_any_element()
            })
            .collect();

        div()
            .id("title-styles")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.styles_scroll)
            .px(px(PADDING))
            .pb(px(PADDING))
            .child(
                wide_button("add-title", tr("Add text", "Добавить текст"))
                    .when(!has_clips, |button| button.opacity(0.4))
                    .on_click(cx.listener(|panel, _, window, cx| {
                        panel.add_title(TitleStyle::Large, window, cx);
                    }))
                    .child(icon("plus", px(16.0), theme::text()))
                    .child(tr("Add text", "Добавить текст")),
            )
            .child(
                div()
                    .mt(px(12.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .children(tiles),
            )
            .child(self.progress_bar(cx))
            .into_any_element()
    }
}

impl Render for TextPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let choose = move |index: usize, _: &mut Window, cx: &mut App| {
            let _ = panel.update(cx, |panel, cx| {
                panel.tab = TABS[index];
                cx.notify();
            });
        };
        let tabs = [
            tr("New", "Новый"),
            tr("Stickers", "Стикеры"),
            tr("List", "Список"),
        ];
        let content = match self.tab {
            Tab::New => self.styles(cx),
            Tab::Stickers => self.stickers(cx),
            Tab::List => self.list(cx),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(panel_header(tr("Text", "Текст"), &self.session))
            .child(div().px(px(PADDING)).py(px(16.0)).child(Segmented::new(
                "text-tab",
                tabs,
                self.tab as usize,
                choose,
            )))
            .child(content)
    }
}
