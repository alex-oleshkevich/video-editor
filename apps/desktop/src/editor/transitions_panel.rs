use std::path::Path;
use std::sync::Arc;

use editor_core::{ClipId, Operation, PlacedClip, TimeBase, Transition, TransitionKind};
use editor_engine::{ClipPicture, PreviewFrame, transition_samples};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, IntoElement, ParentElement, Render,
    RenderImage, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::*,
    px,
};
use image::{Delay, Frame, RgbaImage};

use super::effects_panel::{clip_picture, resolved};
use super::panel::{panel_header, panel_shell, sample_tile, scrolled};
use super::transition_properties::TransitionProperties;
use crate::files::render_image;
use crate::language::{Label, tr};
use crate::parts::revealed;
use crate::session::{Panel, Session};
use crate::theme;

// The longest names have to fit their tile.
const NAME_SIZE: f32 = 11.0;
const TILE_WIDTH: f32 = 82.0;
const TILE_HEIGHT: f32 = 65.0;
const TILE_GAP: f32 = 7.0;
const SAMPLE_WIDTH: u32 = 164;
const SAMPLE_HEIGHT: u32 = 130;
const STILL_PROGRESS: f32 = 0.35;
// Half way these are a plain black or white square: their stills are taken while the picture shows.
const FADE_STILL_PROGRESS: f32 = 0.29;
const FLASH_STILL_PROGRESS: f32 = 0.355;
const ANIMATION_STEPS: u16 = 16;
const STEP_MILLIS: u32 = 40;
const HOLD_MILLIS: u32 = 400;
const DEFAULT_TRANSITION_MILLIS: i64 = 400;

pub const TRANSITIONS: [(TransitionKind, Label); 15] = [
    (TransitionKind::Dissolve, Label("Dissolve", "Растворение")),
    (
        TransitionKind::ThroughBlack,
        Label("Through black", "Через чёрный"),
    ),
    (
        TransitionKind::ThroughWhite,
        Label("Through white", "Через белый"),
    ),
    (TransitionKind::SlideOver, Label("Slide", "Сдвиг")),
    (TransitionKind::Push, Label("Push", "Выталкивание")),
    (TransitionKind::Wipe, Label("Wipe", "Шторка")),
    (TransitionKind::Zoom, Label("Zoom in", "Наезд")),
    (TransitionKind::ZoomOut, Label("Zoom out", "Отъезд")),
    (TransitionKind::Whip, Label("Whip", "Рывок")),
    (TransitionKind::Rotate, Label("Rotate", "Поворот")),
    (TransitionKind::Blur, Label("Blur", "Размытие")),
    (TransitionKind::Flash, Label("Flash", "Вспышка")),
    (TransitionKind::Glitch, Label("Glitch", "Глитч")),
    (TransitionKind::Pixels, Label("Pixels", "Пиксели")),
    (TransitionKind::Circle, Label("Circle", "Круг")),
];

/// The two frames of the chosen cut.
type Cut = (ClipPicture, ClipPicture);

pub struct TransitionsPanel {
    scroll: gpui::ScrollHandle,
    session: Entity<Session>,
    subject: Option<Cut>,
    stills: Vec<Option<Arc<RenderImage>>>,
    moving: Vec<Option<Arc<RenderImage>>>,
    sample_job: Option<Task<()>>,
    hovered: Option<usize>,
    is_open: bool,
    focus: Vec<FocusHandle>,
    properties: Entity<TransitionProperties>,
    _changed: [Subscription; 2],
}

impl TransitionsPanel {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();
        let focus = TRANSITIONS
            .iter()
            .map(|_| cx.focus_handle().tab_stop(true))
            .collect();

        Self {
            scroll: gpui::ScrollHandle::new(),
            _changed: [
                // The cut's properties are what the panel is opened for.
                cx.observe(&session, |panel, session, cx| {
                    panel.is_open = session.read(cx).panel() == Some(Panel::Transitions);
                    cx.notify();
                }),
                cx.observe(&playback, |panel, playback, cx| {
                    if panel.is_open
                        && !playback.read(cx).is_playing()
                        && panel.subject_now(cx) != panel.subject
                    {
                        cx.notify();
                    }
                }),
            ],
            properties: cx.new(|cx| TransitionProperties::new(session.clone(), cx)),
            session,
            subject: None,
            stills: Vec::new(),
            moving: Vec::new(),
            sample_job: None,
            hovered: None,
            is_open: false,
            focus,
        }
    }

    fn subject_now(&self, cx: &App) -> Option<Cut> {
        let session = self.session.read(cx);
        let (from, to) = session.nearest_cut(cx)?;

        Some((
            clip_picture(session, from.clip, last_ticks(session, &from))?,
            clip_picture(session, to.clip, to.clip.source_start)?,
        ))
    }

    /// The stills come first, so the tiles are not blank while the animations are drawn.
    fn make_samples(&mut self, cx: &mut Context<Self>) {
        let subject = self.subject_now(cx);
        if subject == self.subject {
            return;
        }

        if self.subject.is_some() && self.session.read(cx).playback.read(cx).is_playing() {
            return;
        }

        self.sample_job = None;
        self.subject = subject.clone();
        for picture in self.stills.drain(..).chain(self.moving.drain(..)).flatten() {
            cx.drop_image(picture, None);
        }
        let Some(subject) = subject else {
            return;
        };

        let folder = self.session.read(cx).folder().to_owned();
        self.sample_job = Some(cx.spawn(async move |panel, cx| {
            let wanted = subject.clone();
            let looked = folder.clone();
            let stills = cx
                .background_spawn(async move {
                    let shots = TRANSITIONS.map(|(kind, _)| (kind, still_progress(kind)));
                    pictures(draw_samples(&looked, &wanted, &shots), 1)
                })
                .await;
            let is_wanted = panel.update(cx, |panel, cx| {
                let is_wanted = panel.subject.as_ref() == Some(&subject);
                if is_wanted {
                    panel.stills = stills;
                    cx.notify();
                }
                is_wanted
            });
            if !matches!(is_wanted, Ok(true)) {
                return;
            }

            let wanted = subject.clone();
            let moving = cx
                .background_spawn(async move {
                    let shots: Vec<_> = TRANSITIONS
                        .iter()
                        .flat_map(|&(kind, _)| {
                            (0..=ANIMATION_STEPS).map(move |step| {
                                (kind, f32::from(step) / f32::from(ANIMATION_STEPS))
                            })
                        })
                        .collect();
                    pictures(
                        draw_samples(&folder, &wanted, &shots),
                        usize::from(ANIMATION_STEPS) + 1,
                    )
                })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                if panel.subject.as_ref() == Some(&subject) {
                    panel.moving = moving;
                    cx.notify();
                }
            });
        }));
    }

    fn tile(&self, index: usize, is_current: bool, is_moving: bool) -> gpui::Stateful<gpui::Div> {
        let (_, name) = TRANSITIONS[index];
        let still = self.stills.get(index);
        let shown = self
            .moving
            .get(index)
            .filter(|_| is_moving)
            .or(still)
            .cloned()
            .flatten();

        sample_tile(name.text(), shown, is_current, TILE_WIDTH, TILE_HEIGHT)
            .text_size(px(NAME_SIZE))
    }

    fn choose(
        &self,
        clip_id: ClipId,
        kind: TransitionKind,
        cut: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let playback = self.session.read(cx).playback.clone();

        self.session.update(cx, |session, cx| {
            let video = session.video();
            let Some(placed) = video.placed_clip(clip_id) else {
                return;
            };
            let transition = match placed.clip.transition {
                Some(transition) => Transition { kind, ..transition },
                None => Transition {
                    kind,
                    duration: video
                        .frame_rate
                        .nearest_frame(DEFAULT_TRANSITION_MILLIS * 1000)
                        .max(1),
                    sound: None,
                },
            };
            let operation = Operation::SetClipTransition {
                video_id: session.video_id(),
                clip_id,
                transition: Some(transition),
            };
            session.apply(operation, window, cx);
            cx.notify();
        });
        playback.update(cx, |playback, cx| playback.seek(cut, window, cx));
    }
}

impl Render for TransitionsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.make_samples(cx);

        let cut = self.session.read(cx).nearest_cut(cx).map(|(from, to)| {
            let kind = from.clip.transition.map(|transition| transition.kind);
            (from.clip.clip_id, kind, to.start)
        });
        let Some((clip_id, current, cut)) = cut else {
            return panel_shell(
                tr("Transitions", "Переходы"),
                &self.session,
                &self.scroll,
                None,
                hint(tr(
                    "Add a second clip to the timeline: a transition goes on the cut between two clips.",
                    "Добавьте на дорожку второй клип: переход ставится на стык двух клипов.",
                )),
            );
        };

        let focused = self
            .focus
            .iter()
            .position(|focus| focus.is_focused(window))
            .filter(|_| window.last_input_was_keyboard());
        let moving = self.hovered.or(focused);
        let tiles =
            TRANSITIONS
                .iter()
                .zip(&self.focus)
                .enumerate()
                .map(|(index, (&(kind, _), focus))| {
                    let tile = self
                        .tile(index, current == Some(kind), moving == Some(index))
                        .track_focus(focus)
                        .on_hover(cx.listener(move |panel, is_hovered: &bool, _, cx| {
                            if *is_hovered {
                                panel.hovered = Some(index);
                            } else if panel.hovered == Some(index) {
                                panel.hovered = None;
                            }
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            panel.choose(clip_id, kind, cut, window, cx);
                        }));
                    revealed(("reveal-transition", index), &self.scroll, tile)
                });

        let tiles = div()
            .px(px(16.0))
            .py(px(8.0))
            .flex()
            .flex_wrap()
            .gap(px(TILE_GAP))
            .children(tiles);
        let properties = current.map(|_| self.properties.clone());

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(panel_header(tr("Transitions", "Переходы"), &self.session))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(scrolled("transitions", &self.scroll, tiles)),
            )
            .children(properties)
    }
}

fn hint(text: &'static str) -> AnyElement {
    div()
        .text_color(theme::muted())
        .child(text)
        .into_any_element()
}

fn last_ticks(session: &Session, placed: &PlacedClip) -> i64 {
    let clip = placed.clip;
    let time_base = session
        .project()
        .media(clip.media_id)
        .map_or(TimeBase::MICROS, |media| media.time_base);

    clip.source_ticks_at(clip.duration - 1, session.video().frame_rate, time_base)
}

fn still_progress(kind: TransitionKind) -> f32 {
    match kind {
        TransitionKind::ThroughBlack | TransitionKind::ThroughWhite => FADE_STILL_PROGRESS,
        TransitionKind::Flash => FLASH_STILL_PROGRESS,
        _ => STILL_PROGRESS,
    }
}

fn draw_samples(
    folder: &Path,
    cut: &Cut,
    shots: &[(TransitionKind, f32)],
) -> anyhow::Result<Vec<PreviewFrame>> {
    transition_samples(
        &resolved(folder, &cut.0)?,
        &resolved(folder, &cut.1)?,
        shots,
        SAMPLE_WIDTH,
        SAMPLE_HEIGHT,
    )
}

/// One picture per kind out of `frames_each` frames of it; more than one makes it move.
fn pictures(
    samples: anyhow::Result<Vec<PreviewFrame>>,
    frames_each: usize,
) -> Vec<Option<Arc<RenderImage>>> {
    let samples = match samples {
        Ok(samples) => samples,
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "no transition samples");
            return Vec::new();
        }
    };
    if frames_each == 1 {
        return samples
            .into_iter()
            .map(|sample| render_image(sample.width, sample.height, sample.bgra))
            .collect();
    }

    let mut samples = samples.into_iter();
    std::iter::from_fn(|| {
        let frames: Vec<Frame> = samples
            .by_ref()
            .take(frames_each)
            .enumerate()
            .filter_map(|(step, sample)| {
                let is_end = step == 0 || step == frames_each - 1;
                let millis = if is_end { HOLD_MILLIS } else { STEP_MILLIS };
                let buffer = RgbaImage::from_raw(sample.width, sample.height, sample.bgra)?;
                let delay = Delay::from_numer_denom_ms(millis, 1);
                Some(Frame::from_parts(buffer, 0, 0, delay))
            })
            .collect();
        (!frames.is_empty()).then(|| Some(Arc::new(RenderImage::new(frames))))
    })
    .collect()
}
