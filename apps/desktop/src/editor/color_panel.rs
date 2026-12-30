use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};
use editor_core::{
    Clip, ClipId, ColorAdjustment, Filter, FilterKind, Item, Operation, Project, VideoId,
};
use editor_engine::{ClipPicture, look_samples};
use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, IntoElement, KeyDownEvent, ParentElement,
    Render, RenderImage, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*,
    px,
};

use super::effects_panel::{apply_choice, clip_picture, layer_step, resolved};
use super::panel::{labelled_slider, look_target_line, panel_shell, sample_tile};
use crate::color_match;
use crate::files::render_image;
use crate::language::{Label, tr};
use crate::parts::{SlidePhase, Slider, icon, plain_button, quiet_button, revealed, wide_button};
use crate::session::{Panel, Session, one_step};
use crate::theme;

const TILE_WIDTH: f32 = 59.0;
const TILE_HEIGHT: f32 = 80.0;
const SAMPLE_WIDTH: u32 = 118;
const SAMPLE_HEIGHT: u32 = 160;
const DEFAULT_STRENGTH: u32 = 80;
const COLOR_LIMIT: f32 = 100.0;
const BUTTON_HEIGHT: f32 = 32.0;

/// Stays as the person left it until the app quits.
static IS_FINE_TUNING_OPEN: AtomicBool = AtomicBool::new(false);

pub(super) type ColorValue = (&'static str, Label, fn(&mut ColorAdjustment) -> &mut i32);

const FILTERS: [(FilterKind, Label); 8] = [
    (FilterKind::Warm, Label("Warm", "Тёплый")),
    (FilterKind::Cinema, Label("Cinema", "Кино")),
    (FilterKind::Soft, Label("Soft", "Мягкий")),
    (FilterKind::Mono, Label("B&W", "Ч/б")),
    (FilterKind::Cool, Label("Cool", "Холодный")),
    (FilterKind::Vivid, Label("Vivid", "Яркий")),
    (FilterKind::Noir, Label("Noir", "Нуар")),
    (FilterKind::Vintage, Label("Vintage", "Винтаж")),
];

/// The values both this panel and the clip properties show, under one name and in one order.
pub(super) const BASIC: [ColorValue; 4] = [
    ("color-light", Label("Light", "Свет"), |color| {
        &mut color.brightness
    }),
    (
        "color-contrast",
        Label("Contrast", "Контраст"),
        |color| &mut color.contrast,
    ),
    ("color-warmth", Label("Warmth", "Тепло"), |color| {
        &mut color.temperature
    }),
    (
        "color-saturation",
        Label("Saturation", "Насыщенность"),
        |color| &mut color.saturation,
    ),
];

const FINE: [ColorValue; 8] = [
    (
        "color-exposure",
        Label("Exposure", "Экспозиция"),
        |color| &mut color.exposure,
    ),
    (
        "color-highlights",
        Label("Highlights", "Света"),
        |color| &mut color.highlights,
    ),
    ("color-shadows", Label("Shadows", "Тени"), |color| {
        &mut color.shadows
    }),
    ("color-whites", Label("Whites", "Белые"), |color| {
        &mut color.whites
    }),
    ("color-blacks", Label("Blacks", "Чёрные"), |color| {
        &mut color.blacks
    }),
    ("color-tint", Label("Tint", "Оттенок"), |color| {
        &mut color.tint
    }),
    (
        "color-vibrance",
        Label("Vibrance", "Сочность"),
        |color| &mut color.vibrance,
    ),
    (
        "color-fade",
        Label("Fade", "Выцветание"),
        |color| &mut color.fade,
    ),
];

pub(super) fn filter_name(kind: FilterKind) -> &'static str {
    FILTERS
        .iter()
        .find(|(filter, _)| *filter == kind)
        .map_or_else(|| tr("Filter", "Фильтр"), |(_, name)| name.text())
}

pub(super) fn signed(value: i32) -> String {
    if value > 0 {
        format!("+{value}")
    } else {
        value.to_string().replace('-', "−")
    }
}

pub struct ColorPanel {
    scroll: gpui::ScrollHandle,
    filters_scroll: gpui::ScrollHandle,
    session: Entity<Session>,
    samples: Vec<Option<Arc<RenderImage>>>,
    subject: Option<ClipPicture>,
    is_sampling: bool,
    /// The clips that wait for the person to pick the clip to look like, and where the playhead was.
    matching: Option<(Vec<ClipId>, i64)>,
    note: Option<Label>,
    /// The line shown while waiting for a clip, so that Enter reaches it.
    waiting_focus: FocusHandle,
    _changed: [Subscription; 2],
}

impl ColorPanel {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();

        Self {
            scroll: gpui::ScrollHandle::new(),
            filters_scroll: gpui::ScrollHandle::new(),
            _changed: [
                cx.observe_in(&session, window, |panel, _, window, cx| {
                    panel.take_picked_clip(window, cx);
                    cx.notify();
                }),
                cx.observe(&playback, |panel, playback, cx| {
                    if panel.session.read(cx).panel() == Some(Panel::Color)
                        && !playback.read(cx).is_playing()
                        && panel.subject_now(cx) != panel.subject
                    {
                        cx.notify();
                    }
                }),
            ],
            session,
            samples: Vec::new(),
            subject: None,
            is_sampling: false,
            matching: None,
            note: None,
            waiting_focus: cx.focus_handle().tab_stop(true),
        }
    }

    /// Whether there was a wait for a clip to stop.
    pub fn stop_matching(&mut self, cx: &mut Context<Self>) -> bool {
        cx.notify();
        self.matching.take().is_some()
    }

    /// The frame on the screen, or the first one of a selected clip that is not on it.
    fn subject_now(&self, cx: &App) -> Option<ClipPicture> {
        let session = self.session.read(cx);
        if session.panel() != Some(Panel::Color) {
            return None;
        }

        let placed = session.current_clip(cx)?;
        let media = session.project().media(placed.clip.media_id)?;
        let into = session.playback.read(cx).frame() - placed.start;
        let into = if (0..placed.clip.duration).contains(&into) {
            into
        } else {
            0
        };
        let ticks = placed
            .clip
            .source_ticks_at(into, session.video().frame_rate, media.time_base);

        clip_picture(session, placed.clip, ticks)
    }

    /// Every filter on the person's own picture. One drawing at a time: the next one starts when
    /// this one is done.
    fn make_samples(&mut self, cx: &mut Context<Self>) {
        let subject = self.subject_now(cx);
        if self.is_sampling || subject == self.subject {
            return;
        }
        if self.subject.is_some() && self.session.read(cx).playback.read(cx).is_playing() {
            return;
        }

        let is_other_picture = subject.as_ref().map(|subject| &subject.path)
            != self.subject.as_ref().map(|subject| &subject.path);
        if is_other_picture {
            self.samples.clear();
        }
        self.subject = subject.clone();
        let Some(subject) = subject else {
            return;
        };

        self.is_sampling = true;
        let folder = self.session.read(cx).folder().to_owned();
        cx.spawn(async move |panel, cx| {
            let made = cx
                .background_spawn(async move {
                    let looks = FILTERS.map(|(kind, _)| {
                        let filter = Filter {
                            kind,
                            strength_percent: DEFAULT_STRENGTH,
                        };
                        (subject.color, Some(filter), subject.effect)
                    });
                    let subject = resolved(&folder, &subject)?;
                    look_samples(
                        &subject.path,
                        subject.ticks,
                        &looks,
                        SAMPLE_WIDTH,
                        SAMPLE_HEIGHT,
                    )
                })
                .await;

            let _ = panel.update(cx, |panel, cx| {
                panel.is_sampling = false;
                match made {
                    Ok(samples) => {
                        panel.samples = samples
                            .into_iter()
                            .map(|sample| render_image(sample.width, sample.height, sample.bgra))
                            .collect();
                    }
                    Err(error) => {
                        tracing::warn!(error = format!("{error:#}"), "no color samples");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn take_picked_clip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        // A layer and a range take the choices, so no clip waits to be picked.
        if session.panel() != Some(Panel::Color)
            || session.selected_effect().is_some()
            || session.range().is_some()
        {
            self.matching = None;
        }
        let Some((clip_ids, _)) = &self.matching else {
            return;
        };
        // A plain click leaves one clip selected. The only clip that waits is not a pick.
        if let [Item::Clip(like_clip_id)] = session.picked()[..]
            && clip_ids[..] != [like_clip_id]
        {
            self.look_like(like_clip_id, window, cx);
        }
    }

    fn look_like(&mut self, like_clip_id: ClipId, window: &mut Window, cx: &mut Context<Self>) {
        let Some((clip_ids, frame)) = self.matching.take() else {
            return;
        };
        let changed: Vec<ClipId> = clip_ids
            .iter()
            .copied()
            .filter(|clip_id| *clip_id != like_clip_id)
            .collect();
        self.measure(
            move |folder, project, video_id| {
                let operations = changed
                    .into_iter()
                    .map(|clip_id| {
                        color_match::like(&folder, &project, video_id, clip_id, like_clip_id)
                    })
                    .collect::<Result<_>>()?;
                one_step(operations).context("no clip to change")
            },
            window,
            cx,
        );
        // The person picked a clip to read from, and goes on with the ones they were changing.
        let session = self.session.clone();
        window.defer(cx, move |window, cx| {
            let items = clip_ids.into_iter().map(Item::Clip).collect();
            session.update(cx, |session, cx| session.pick(items, cx));
            let playback = session.read(cx).playback.clone();
            playback.update(cx, |playback, cx| playback.seek(frame, window, cx));
        });
    }

    /// Makes an operation from the pictures of the clips, off the UI thread.
    fn measure(
        &mut self,
        make: impl FnOnce(PathBuf, Arc<Project>, VideoId) -> Result<Operation> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx);
        let folder = session.folder().to_owned();
        let project = session.project().clone();
        let video_id = session.video_id();
        self.note = None;

        cx.spawn_in(window, async move |panel, cx| {
            let made = cx
                .background_spawn(async move { make(folder, project, video_id) })
                .await;
            let _ = panel.update_in(cx, |panel, window, cx| {
                match made {
                    Ok(operation) => panel.session.update(cx, |session, cx| {
                        session.apply(operation, window, cx);
                    }),
                    Err(error) => {
                        tracing::warn!(error = format!("{error:#}"), "no color from the picture");
                        panel.note = Some(Label(
                            "Could not read the frame. Try another clip.",
                            "Кадр не прочитан. Попробуйте другой клип.",
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply(&self, operation: Operation, window: &mut Window, cx: &mut Context<Self>) {
        self.session
            .update(cx, |session, cx| session.apply(operation, window, cx));
    }

    fn automatic(&self, targets: &Rc<[ClipId]>, cx: &mut Context<Self>) -> AnyElement {
        if self.matching.is_some() {
            let text = tr(
                "Pick a clip: click or Enter · Esc",
                "Выберите клип: щелчок или Enter · Esc",
            );

            return plain_button("color-picking", text)
                .w_full()
                .h(px(BUTTON_HEIGHT))
                .justify_center()
                .text_size(px(11.0))
                .text_color(theme::muted())
                .child(text)
                .track_focus(&self.waiting_focus)
                .on_key_down(cx.listener(|panel, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key != "enter" {
                        return;
                    }
                    let session = panel.session.read(cx);
                    let frame = session.playback.read(cx).frame();
                    let under = session.video().clip_at(frame);
                    let under = under.map(|placed| placed.clip.clip_id);
                    if let Some(((clip_ids, _), like_clip_id)) = panel.matching.as_ref().zip(under)
                        && clip_ids[..] != [like_clip_id]
                    {
                        panel.look_like(like_clip_id, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .into_any_element();
        }

        let auto_name = tr("Auto", "Авто");
        let (measured, matched) = (targets.clone(), targets.clone());
        let auto = wide_button("color-auto", auto_name)
            .w(px(88.0))
            .h(px(BUTTON_HEIGHT))
            .child(auto_name)
            .on_click(cx.listener(move |panel, _, window, cx| {
                let clip_ids = measured.to_vec();
                panel.measure(
                    move |folder, project, video_id| {
                        let operations = clip_ids
                            .into_iter()
                            .map(|clip_id| color_match::auto(&folder, &project, video_id, clip_id))
                            .collect::<Result<_>>()?;
                        one_step(operations).context("no clip to measure")
                    },
                    window,
                    cx,
                );
            }));
        let like_name = tr("Like another clip", "Как в другом клипе");
        let like = wide_button("color-like", like_name)
            .h(px(BUTTON_HEIGHT))
            .flex_1()
            .child(like_name)
            .on_click(cx.listener(move |panel, _, window, cx| {
                window.focus(&panel.waiting_focus, cx);
                let frame = panel.session.read(cx).playback.read(cx).frame();
                panel.matching = Some((matched.to_vec(), frame));
                cx.notify();
            }));

        div()
            .flex()
            .gap(px(8.0))
            .child(auto)
            .child(like)
            .into_any_element()
    }

    fn filters(
        &self,
        current: Option<Filter>,
        targets: &Rc<[ClipId]>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let session = self.session.read(cx);
        let is_shared = session.selected_effect().is_some()
            || session.clips_share(targets, |clip| clip.filter.map(|filter| filter.kind));
        let tiles = (0..).zip(FILTERS).map(|(index, (kind, name))| {
            let is_current = is_shared && current.is_some_and(|filter| filter.kind == kind);
            let filter = (!is_current).then_some(Filter {
                kind,
                strength_percent: current
                    .map_or(DEFAULT_STRENGTH, |filter| filter.strength_percent),
            });
            let sample = self.samples.get(index).cloned().flatten();
            let targets = targets.clone();

            let tile = sample_tile(name.text(), sample, is_current, TILE_WIDTH, TILE_HEIGHT)
                .items_center()
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.session.update(cx, |session, cx| {
                        let video_id = session.video_id();
                        let operation =
                            layer_step(session, |layer| layer.filter = filter).or_else(|| {
                                session.for_clips(&targets, |clip| {
                                    Some(Operation::SetClipFilter {
                                        video_id,
                                        clip_id: clip.clip_id,
                                        filter,
                                    })
                                })
                            });
                        if let Some(operation) = operation {
                            apply_choice(session, operation, SlidePhase::Start, window, cx);
                        }
                    });
                }));
            revealed(("reveal-filter", index), &self.filters_scroll, tile)
        });

        div()
            .id("color-filters")
            .flex()
            .gap(px(8.0))
            .overflow_x_scroll()
            .track_scroll(&self.filters_scroll)
            .children(tiles)
            .into_any_element()
    }

    fn strength(&self, targets: Rc<[ClipId]>, strength: u32) -> Div {
        let session = self.session.clone();
        let label = tr("Strength", "Сила");
        let slider = Slider::new(
            "filter-strength",
            label,
            strength as f32 / 100.0,
            move |position, phase, window, cx| {
                session.update(cx, |session, cx| {
                    let video_id = session.video_id();
                    let strength_percent = (position * 100.0).round() as u32;
                    let operation = layer_step(session, |layer| {
                        if let Some(filter) = &mut layer.filter {
                            filter.strength_percent = strength_percent;
                        }
                    })
                    // Each clip keeps its own kind, and one without a filter gets none.
                    .or_else(|| {
                        session.for_clips(&targets, |clip| {
                            Some(Operation::SetClipFilter {
                                video_id,
                                clip_id: clip.clip_id,
                                filter: Some(Filter {
                                    strength_percent,
                                    ..clip.filter?
                                }),
                            })
                        })
                    });
                    if let Some(operation) = operation {
                        apply_choice(session, operation, phase, window, cx);
                    }
                });
            },
        );

        labelled_slider(label, format!("{strength}%"), slider)
    }

    fn value(
        &self,
        color: ColorAdjustment,
        targets: &Rc<[ClipId]>,
        (id, name, field): ColorValue,
    ) -> Div {
        let session = self.session.clone();
        let targets = targets.clone();
        let mut read = color;
        let value = *field(&mut read);
        let shown = signed(value);
        let position = (value as f32 + COLOR_LIMIT) / (2.0 * COLOR_LIMIT);
        let slider = Slider::new(
            id,
            name.text(),
            position,
            move |position, phase, window, cx| {
                let value = (position * 2.0 * COLOR_LIMIT - COLOR_LIMIT).round() as i32;
                session.update(cx, |session, cx| {
                    let video_id = session.video_id();
                    let operation = layer_step(session, |layer| *field(&mut layer.color) = value)
                        .or_else(|| {
                            session.for_clips(&targets, |clip| {
                                let mut color = clip.color;
                                *field(&mut color) = value;
                                Some(Operation::SetClipColor {
                                    video_id,
                                    clip_id: clip.clip_id,
                                    color,
                                })
                            })
                        });
                    if let Some(operation) = operation {
                        apply_choice(session, operation, phase, window, cx);
                    }
                });
            },
        )
        .centered();

        labelled_slider(name.text(), shown, slider)
    }

    /// `clip` is the one to spread over all clips; a layer and a range have none.
    fn fine_tuning(
        &self,
        color: ColorAdjustment,
        clip: Option<&Clip>,
        targets: &Rc<[ClipId]>,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_open = IS_FINE_TUNING_OPEN.load(Ordering::Relaxed);
        let name = tr("Fine tuning", "Точная настройка");
        let chevron = if is_open {
            "chevron-down"
        } else {
            "chevron-right"
        };
        let header = plain_button("color-fine", name)
            .aria_expanded(is_open)
            .justify_between()
            .h(px(28.0))
            .on_click(cx.listener(move |_, _, _, cx| {
                IS_FINE_TUNING_OPEN.store(!is_open, Ordering::Relaxed);
                cx.notify();
            }))
            .child(name)
            .child(icon(chevron, px(14.0), theme::muted()));
        let section = div().flex().flex_col().gap(px(8.0)).child(header);
        if !is_open {
            return section;
        }

        section
            .children((0_usize..).zip(FINE).map(|(index, value)| {
                revealed(
                    ("reveal-fine", index),
                    &self.scroll,
                    self.value(color, targets, value),
                )
            }))
            .children(
                clip.map(|clip| {
                    revealed("reveal-everywhere", &self.scroll, self.everywhere(clip, cx))
                }),
            )
            .children(
                self.reset(targets, cx)
                    .map(|reset| revealed("reveal-color-reset", &self.scroll, reset)),
            )
    }

    fn everywhere(&self, clip: &Clip, cx: &mut Context<Self>) -> AnyElement {
        let (color, filter) = (clip.color, clip.filter);
        let name = tr("Apply to all clips", "Применить ко всем клипам");

        wide_button("color-everywhere", name)
            .mt(px(8.0))
            .child(name)
            .on_click(cx.listener(move |panel, _, window, cx| {
                let session = panel.session.read(cx);
                let video_id = session.video_id();
                let operations = session
                    .video()
                    .clips
                    .iter()
                    .flat_map(|clip| {
                        let clip_id = clip.clip_id;
                        [
                            Operation::SetClipColor {
                                video_id,
                                clip_id,
                                color,
                            },
                            Operation::SetClipFilter {
                                video_id,
                                clip_id,
                                filter,
                            },
                        ]
                    })
                    .collect();
                panel.apply(Operation::Batch { operations }, window, cx);
            }))
            .into_any_element()
    }

    /// `None` when there is nothing to reset.
    fn reset(&self, targets: &[ClipId], cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.session.read(cx);
        let video_id = session.video_id();
        let is_changed = |color: ColorAdjustment, filter: Option<Filter>| {
            color != ColorAdjustment::default() || filter.is_some()
        };
        let operation = match session.selected_effect() {
            Some(layer) if is_changed(layer.color, layer.filter) => layer_step(session, |layer| {
                layer.color = ColorAdjustment::default();
                layer.filter = None;
            }),
            Some(_) => None,
            None if session.range().is_some() => None,
            None => session.for_clips(targets, |clip| {
                let clip_id = clip.clip_id;
                is_changed(clip.color, clip.filter).then(|| Operation::Batch {
                    operations: vec![
                        Operation::SetClipColor {
                            video_id,
                            clip_id,
                            color: ColorAdjustment::default(),
                        },
                        Operation::SetClipFilter {
                            video_id,
                            clip_id,
                            filter: None,
                        },
                    ],
                })
            }),
        }?;
        let button = quiet_button("reset-color", tr("Reset", "Сбросить"))
            .mx_0()
            .w_full()
            .justify_center()
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.apply(operation.clone(), window, cx);
            }));

        Some(button.into_any_element())
    }

    fn controls(&self, clip: &Clip, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let targets: Rc<[ClipId]> = session.look_targets(cx).into();
        let (color, filter, is_on_clips) = match session.selected_effect() {
            Some(layer) => (layer.color, layer.filter, false),
            None if session.range().is_some() => (ColorAdjustment::default(), None, false),
            None => (clip.color, clip.filter, true),
        };
        let strength = filter.map(|filter| self.strength(targets.clone(), filter.strength_percent));

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .children(is_on_clips.then(|| self.automatic(&targets, cx)))
            .children(self.note.filter(|_| is_on_clips).map(|note| {
                div()
                    .text_size(px(11.0))
                    .text_color(theme::muted())
                    .child(note.text())
            }))
            .child(self.filters(filter, &targets, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(strength)
                    .children(BASIC.map(|value| self.value(color, &targets, value))),
            )
            .child(self.fine_tuning(color, is_on_clips.then_some(clip), &targets, cx))
            .into_any_element()
    }
}

impl Render for ColorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.make_samples(cx);

        let session = self.session.read(cx);
        let clip = session.current_clip(cx).map(|placed| placed.clip.clone());
        let target = clip.is_some().then(|| look_target_line(session));
        let content = match clip {
            Some(clip) => self.controls(&clip, cx),
            None => div()
                .text_color(theme::muted())
                .child(tr(
                    "Add a video to adjust its color here",
                    "Добавьте видео, и здесь появятся настройки цвета",
                ))
                .into_any_element(),
        };

        panel_shell(
            tr("Color", "Цвет"),
            &self.session,
            &self.scroll,
            target,
            content,
        )
    }
}
