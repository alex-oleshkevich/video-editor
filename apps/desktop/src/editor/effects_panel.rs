use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Context as _;
use editor_core::{
    Clip, ClipId, ColorAdjustment, Effect, EffectId, EffectKind, EffectLayer, Keyframe, Operation,
    Project, Property, VideoId, VideoStyle, media_path,
};
use editor_engine::{ClipPicture, FrameMaker, PreviewFrame, look_samples};
use gpui::{
    AnyElement, App, Context, Div, Entity, IntoElement, ParentElement, Render, RenderImage,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*, px,
};

use super::panel::{
    labelled_slider, look_target_line, panel_footer, panel_shell, range_target_line, sample_tile,
    slide, target_line,
};
use crate::files::render_image;
use crate::language::{Label, tr};
use crate::parts::{Segmented, SlidePhase, Slider, revealed, wide_button};
use crate::session::{Panel, Session};
use crate::theme;

const TILE_WIDTH: f32 = 126.0;
const TILE_HEIGHT: f32 = 80.0;
const SAMPLE_WIDTH: u32 = 252;
const SAMPLE_HEIGHT: u32 = 160;
const DEFAULT_STRENGTH: u32 = 70;
const LAYER_MICROS: i64 = 3_000_000;
const STYLE_TILE_HEIGHT: f32 = 184.0;
const STYLE_SAMPLE_SIDE: u32 = 320;
const STYLES: [(Option<VideoStyle>, Label); 5] = [
    (None, Label("No style", "Без стиля")),
    (Some(VideoStyle::Calm), Label("Calm", "Спокойный")),
    (Some(VideoStyle::Upbeat), Label("Upbeat", "Бодрый")),
    (Some(VideoStyle::Film), Label("Film", "Плёнка")),
    (Some(VideoStyle::Clean), Label("Clean", "Чистый")),
];

const EFFECTS: [(EffectKind, Label); 16] = [
    (EffectKind::Film, Label("Film", "Плёнка")),
    (EffectKind::Blur, Label("Blur", "Размытие")),
    (EffectKind::Vignette, Label("Vignette", "Виньетка")),
    (EffectKind::Grain, Label("Grain", "Зерно")),
    (EffectKind::Vhs, Label("VHS", "VHS")),
    (EffectKind::Glow, Label("Glow", "Свечение")),
    (EffectKind::Glitch, Label("Glitch", "Глитч")),
    (EffectKind::Mirror, Label("Mirror", "Зеркало")),
    (
        EffectKind::ChannelSplit,
        Label("Channel split", "Сдвиг каналов"),
    ),
    (EffectKind::Shake, Label("Shake", "Тряска")),
    (EffectKind::Pulse, Label("Pulse", "Пульс")),
    (EffectKind::Flash, Label("Flash", "Вспышка")),
    (EffectKind::Pixels, Label("Pixels", "Пиксели")),
    (EffectKind::Flare, Label("Flare", "Блик")),
    (EffectKind::Sharpen, Label("Sharpen", "Резкость")),
    (EffectKind::Duotone, Label("Duotone", "Дуотон")),
];

pub(super) fn effect_name(kind: EffectKind) -> &'static str {
    EFFECTS
        .iter()
        .find(|(effect, _)| *effect == kind)
        .map_or_else(|| tr("Effect", "Эффект"), |(_, name)| name.text())
}

struct StyleSubject {
    project: Arc<Project>,
    video_id: VideoId,
    range: Option<(i64, i64)>,
    frame: i64,
}

pub struct EffectsPanel {
    scroll: gpui::ScrollHandle,
    session: Entity<Session>,
    samples: Vec<Option<Arc<RenderImage>>>,
    subject: Option<ClipPicture>,
    is_style: bool,
    chosen_style: Option<(VideoId, Option<VideoStyle>, Option<VideoStyle>)>,
    style_subject: Option<StyleSubject>,
    style_samples: [Option<Arc<RenderImage>>; STYLES.len()],
    is_sampling_style: bool,
    _changed: [Subscription; 2],
}

impl EffectsPanel {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();

        Self {
            scroll: gpui::ScrollHandle::new(),
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.observe(&playback, |panel, playback, cx| {
                    if panel.session.read(cx).panel() == Some(Panel::Effects)
                        && !playback.read(cx).is_playing()
                        && (panel.is_style
                            || panel.session.read(cx).selected_effect().is_some()
                            || panel.subject_now(cx) != panel.subject)
                    {
                        cx.notify();
                    }
                }),
            ],
            session,
            samples: Vec::new(),
            subject: None,
            is_style: true,
            chosen_style: None,
            style_subject: None,
            style_samples: [const { None }; STYLES.len()],
            is_sampling_style: false,
        }
    }

    fn subject_now(&self, cx: &App) -> Option<ClipPicture> {
        let session = self.session.read(cx);
        if session.panel() != Some(Panel::Effects) {
            return None;
        }

        let clip = session.current_clip(cx)?.clip;
        let picture = clip_picture(session, clip, clip.source_start)?;
        Some(ClipPicture {
            effect: None,
            ..picture
        })
    }

    /// Every choice is shown on the person's own picture.
    fn make_samples(&mut self, cx: &mut Context<Self>) {
        let subject = self.subject_now(cx);
        if subject == self.subject {
            return;
        }

        if self.subject.is_some() && self.session.read(cx).playback.read(cx).is_playing() {
            return;
        }

        self.subject = subject.clone();
        self.samples.clear();
        let Some(subject) = subject else {
            return;
        };

        let folder = self.session.read(cx).folder().to_owned();
        cx.spawn(async move |panel, cx| {
            let wanted = subject.clone();
            let made = cx
                .background_spawn(async move { draw_samples(&resolved(&folder, &wanted)?) })
                .await;
            let samples = match made {
                Ok(samples) => samples,
                Err(error) => {
                    tracing::warn!(error = format!("{error:#}"), "no effect samples");
                    return;
                }
            };

            let _ = panel.update(cx, |panel, cx| {
                if panel.subject.as_ref() == Some(&subject) {
                    panel.samples = samples
                        .into_iter()
                        .map(|sample| render_image(sample.width, sample.height, sample.bgra))
                        .collect();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn tile(&self, index: usize, name: Label, is_current: bool) -> gpui::Stateful<gpui::Div> {
        let sample = self.samples.get(index).cloned().flatten();
        sample_tile(name.text(), sample, is_current, TILE_WIDTH, TILE_HEIGHT)
    }

    fn make_style_samples(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let playback = session.playback.read(cx);
        let video = session.video();
        if self.is_sampling_style || playback.is_playing() || video.clips.is_empty() {
            return;
        }
        let project = session.project().clone();
        let video_id = video.video_id;
        let range = session.range();
        let playhead = playback.frame();
        let frame = match range {
            Some((start, end)) if !(start..end).contains(&playhead) => (start + end) / 2,
            _ => playhead,
        };
        if self.style_subject.as_ref().is_some_and(|subject| {
            Arc::ptr_eq(&subject.project, &project)
                && subject.video_id == video_id
                && subject.range == range
                && subject.frame == frame
        }) {
            return;
        }
        let folder = session.folder().to_owned();
        let scale = video.width.max(video.height);
        let width = (video.width * STYLE_SAMPLE_SIDE / scale).max(1);
        let height = (video.height * STYLE_SAMPLE_SIDE / scale).max(1);
        self.style_subject = Some(StyleSubject {
            project: project.clone(),
            video_id,
            range,
            frame,
        });
        self.style_samples.fill(None);
        self.is_sampling_style = true;

        cx.spawn(async move |panel, cx| {
            let samples = cx
                .background_spawn(async move {
                    let mut maker = FrameMaker::new(folder, project.clone(), video_id)?;
                    anyhow::Ok(STYLES.map(|(style, _)| {
                        let mut styled = (*project).clone();
                        Operation::SetLook {
                            video_id,
                            style,
                            range,
                        }
                        .apply(&mut styled)
                        .ok()?;
                        maker.set_project(Arc::new(styled), video_id);
                        maker
                            .pictures(&[frame], width, height)
                            .ok()?
                            .pop()
                            .map(|sample| sample.bgra)
                    }))
                })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                panel.is_sampling_style = false;
                if let Ok(samples) = samples {
                    panel.style_samples = samples
                        .map(|sample| sample.and_then(|bytes| render_image(width, height, bytes)));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn styles(&self, tabs: Segmented, cx: &mut Context<Self>) -> Div {
        let session = self.session.read(cx);
        let video = session.video();
        let video_id = video.video_id;
        let applied = video.style;
        let range = session.range();
        let (target, apply_name) = match range {
            Some(range) => (
                range_target_line(video.frame_rate, range),
                tr("Apply to the range", "Применить к отрезку"),
            ),
            None => (
                target_line("film", tr("To the whole video", "На всё видео"), None),
                tr("Apply to whole video", "Применить ко всему видео"),
            ),
        };
        let aspect = video.width as f32 / video.height as f32;
        let width = TILE_WIDTH.min(STYLE_TILE_HEIGHT * aspect);
        let height = STYLE_TILE_HEIGHT.min(TILE_WIDTH / aspect);
        let choice = self
            .chosen_style
            .filter(|(id, before, _)| *id == video_id && *before == applied)
            .map_or(applied, |(_, _, style)| style);
        // A range cannot be left without a style: it has no tile for that.
        let choice = choice.or(range.map(|_| VideoStyle::Calm));
        let tiles = STYLES
            .into_iter()
            .enumerate()
            .skip(usize::from(range.is_some()))
            .map(|(index, (style, name))| {
                let tile = sample_tile(
                    name.text(),
                    self.style_samples[index].clone(),
                    style == choice,
                    width,
                    height,
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.chosen_style = Some((video_id, applied, style));
                    cx.notify();
                }));
                div()
                    .w(px(TILE_WIDTH))
                    .flex()
                    .justify_center()
                    .child(revealed(("reveal-style", index), &self.scroll, tile))
            });

        let apply = wide_button("apply-video-style", apply_name)
            .child(apply_name)
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.session.update(cx, |session, cx| {
                    session.apply(
                        Operation::SetLook {
                            video_id: session.video_id(),
                            style: choice,
                            range: session.range(),
                        },
                        window,
                        cx,
                    );
                });
            }));

        panel_shell(
            tr("Effects", "Эффекты"),
            &self.session,
            &self.scroll,
            Some(pinned(tabs, Some(target))),
            div().flex().flex_wrap().gap_2().children(tiles),
        )
        .child(panel_footer(apply))
    }

    fn effects(
        &self,
        clip: &Clip,
        layer: Option<&EffectLayer>,
        targets: Rc<[ClipId]>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A range has no effect of its own yet: no tile is current.
        let has_range = self.session.read(cx).range().is_some();
        let current = match layer {
            Some(layer) => layer.kind.map(|kind| Effect {
                kind,
                strength_percent: layer.strength_percent,
            }),
            None => clip.effect.filter(|_| !has_range),
        };
        let has_grade = layer.is_some_and(|layer| {
            layer.filter.is_some() || layer.color != ColorAdjustment::default()
        });
        let session = self.session.read(cx);
        let is_shared = layer.is_some()
            || session.clips_share(&targets, |clip| clip.effect.map(|effect| effect.kind));
        let tiles = (0..).zip(EFFECTS).map(|(index, (kind, name))| {
            let is_current = is_shared && current.is_some_and(|effect| effect.kind == kind);
            let effect = (!is_current).then_some(Effect {
                kind,
                strength_percent: current
                    .map_or(DEFAULT_STRENGTH, |effect| effect.strength_percent),
            });
            // A layer with a color or a filter stays without the effect.
            let layer_kind = (!(is_current && has_grade)).then_some(kind);

            let targets = targets.clone();

            let tile = self.tile(index, name, is_current).on_click(cx.listener(
                move |panel, _, window, cx| {
                    panel.session.update(cx, |session, cx| {
                        let video_id = session.video_id();
                        let operation = layer_step(session, |layer| layer.kind = layer_kind)
                            .or_else(|| {
                                session.for_clips(&targets, |clip| {
                                    Some(Operation::SetClipEffect {
                                        video_id,
                                        clip_id: clip.clip_id,
                                        effect,
                                    })
                                })
                            });
                        if let Some(operation) = operation {
                            apply_choice(session, operation, SlidePhase::Start, window, cx);
                        }
                    });
                },
            ));
            revealed(("reveal-effect", index), &self.scroll, tile)
        });
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .children(tiles)
            .into_any_element()
    }

    fn strength_slider(&self, targets: Rc<[ClipId]>, strength: u32) -> impl IntoElement + use<> {
        let session = self.session.clone();

        let label = tr("Strength", "Сила");
        let slider = Slider::new(
            "effect-strength",
            label,
            strength as f32 / 100.0,
            move |position, phase, window, cx| {
                session.update(cx, |session, cx| {
                    let video_id = session.video_id();
                    let strength_percent = (position * 100.0).round() as u32;
                    // Each clip keeps its own kind, and one without an effect gets none.
                    let operation = session.for_clips(&targets, |clip| {
                        Some(Operation::SetClipEffect {
                            video_id,
                            clip_id: clip.clip_id,
                            effect: Some(Effect {
                                strength_percent,
                                ..clip.effect?
                            }),
                        })
                    });
                    if let Some(operation) = operation {
                        slide(session, operation, phase, window, cx);
                    }
                });
            },
        );

        labelled_slider(label, format!("{strength}%"), slider)
    }

    fn add_layer(&self, kind: EffectKind, cx: &mut Context<Self>) -> impl IntoElement {
        let label = tr("Add effect layer", "Добавить слой эффекта");
        wide_button("add-effect-layer", label)
            .child(label)
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.session.update(cx, |session, cx| {
                    let video = session.video();
                    let start = session.playback.read(cx).frame();
                    let end = video
                        .duration()
                        .min(start + video.frame_rate.nearest_frame(LAYER_MICROS));
                    if end > start {
                        let operation = Operation::AddEffectLayer {
                            video_id: session.video_id(),
                            layer: new_layer((start, end), Some(kind)),
                        };
                        apply_choice(session, operation, SlidePhase::Start, window, cx);
                    }
                });
            }))
    }

    fn layer_strength(
        &self,
        layer: &EffectLayer,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let session = self.session.clone();
        let frame = session.read(cx).playback.read(cx).frame();
        let at = frame - layer.start;
        let strength = layer.strength_at(frame);
        let key = layer.keyframes.iter().position(|key| key.at == at);
        let is_inside = (0..layer.duration).contains(&at);
        let label = tr("Strength", "Сила");
        let initial = layer.clone();
        let slider = Slider::new(
            "layer-strength",
            label,
            strength as f32 / 100.0,
            move |position, phase, window, cx| {
                session.update(cx, |session, cx| {
                    let mut layer = initial.clone();
                    let value = (position * 100.0).round() as i32;
                    if let Some(key) = key {
                        layer.keyframes[key].value = value;
                    } else if is_inside && !layer.keyframes.is_empty() {
                        layer.keyframes.push(Keyframe {
                            at,
                            property: Property::EffectStrengthPercent,
                            value,
                        });
                    } else {
                        layer.strength_percent = value as u32;
                    }
                    let operation = Operation::SetEffectLayer {
                        video_id: session.video_id(),
                        layer,
                    };
                    slide(session, operation, phase, window, cx);
                })
            },
        );
        let mut layer = layer.clone();
        let key_button = is_inside.then(|| {
            let label = if key.is_some() {
                tr("Remove strength keyframe", "Удалить ключ силы")
            } else {
                tr("Add strength keyframe", "Добавить ключ силы")
            };
            if let Some(key) = key {
                layer.keyframes.remove(key);
            } else {
                layer.keyframes.push(Keyframe {
                    at,
                    property: Property::EffectStrengthPercent,
                    value: strength as i32,
                });
            }
            wide_button("layer-strength-keyframe", label)
                .child(label)
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.session.update(cx, |session, cx| {
                        session.apply(
                            Operation::SetEffectLayer {
                                video_id: session.video_id(),
                                layer: layer.clone(),
                            },
                            window,
                            cx,
                        );
                    });
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(labelled_slider(label, format!("{strength}%"), slider))
            .children(key_button)
    }
}

impl Render for EffectsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let has_layer = self.session.read(cx).selected_effect().is_some();
        let tabs = Segmented::new(
            "effects-tab",
            [tr("Style", "Стиль"), tr("Effects", "Эффекты")],
            usize::from(!self.is_style || has_layer),
            move |index, _, cx| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.is_style = index == 0;
                    if panel.is_style && panel.session.read(cx).selected_effect().is_some() {
                        panel
                            .session
                            .update(cx, |session, cx| session.select(None, cx));
                    }
                    cx.notify();
                });
            },
        );

        let has_clips = !self.session.read(cx).video().clips.is_empty();
        if self.is_style && !has_layer && has_clips {
            self.make_style_samples(cx);
            return self.styles(tabs, cx);
        }
        self.make_samples(cx);
        let session = self.session.read(cx);
        let clip = session.current_clip(cx).map(|placed| placed.clip.clone());
        let layer = session.selected_effect().cloned();
        let targets: Rc<[ClipId]> = session.look_targets(cx).into();
        let range = session.range();
        let target = clip.is_some().then(|| look_target_line(session));
        // Under the tiles, not inside them: it stays in sight while they scroll. A mirror is
        // either there or not.
        let strength = match &layer {
            Some(layer) => layer
                .kind
                .map(|_| self.layer_strength(layer, cx).into_any_element()),
            None => clip.as_ref().filter(|_| range.is_none()).and_then(|clip| {
                let effect = clip
                    .effect
                    .filter(|effect| effect.kind != EffectKind::Mirror)?;
                Some(
                    self.strength_slider(targets.clone(), effect.strength_percent)
                        .into_any_element(),
                )
            }),
        };
        let content = match clip {
            Some(clip) => {
                let kind = clip.effect.map_or(EffectKind::Film, |effect| effect.kind);
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(layer.is_none() && range.is_none(), |panel| {
                        panel.child(self.add_layer(kind, cx))
                    })
                    .child(self.effects(&clip, layer.as_ref(), targets, cx))
                    .into_any_element()
            }
            None => hint(tr("Add a video first", "Сначала добавьте видео")),
        };

        panel_shell(
            tr("Effects", "Эффекты"),
            &self.session,
            &self.scroll,
            Some(pinned(tabs, target)),
            content,
        )
        .children(strength.map(panel_footer))
    }
}

fn pinned(tabs: Segmented, target: Option<Div>) -> Div {
    div().flex().flex_col().gap_3().child(tabs).children(target)
}

fn new_layer((start, end): (i64, i64), kind: Option<EffectKind>) -> EffectLayer {
    EffectLayer {
        effect_id: EffectId::new(),
        start,
        duration: end - start,
        kind,
        strength_percent: DEFAULT_STRENGTH,
        filter: None,
        color: ColorAdjustment::default(),
        keyframes: Vec::new(),
    }
}

/// `change` made to the selected effect layer, or to a new one over the range. `None` when there
/// is neither, and the choice goes to the clips.
pub(super) fn layer_step(
    session: &Session,
    change: impl FnOnce(&mut EffectLayer),
) -> Option<Operation> {
    let video_id = session.video_id();
    if let Some(layer) = session.selected_effect() {
        let mut layer = layer.clone();
        change(&mut layer);
        return Some(Operation::SetEffectLayer { video_id, layer });
    }

    let mut layer = new_layer(session.range()?, None);
    change(&mut layer);

    Some(Operation::AddEffectLayer { video_id, layer })
}

/// A click, or a step of a slider drag. A layer that it adds gets selected; a refused one leaves
/// the selection and the range as they were.
pub(super) fn apply_choice(
    session: &mut Session,
    operation: Operation,
    phase: SlidePhase,
    window: &mut Window,
    cx: &mut Context<Session>,
) {
    let added = match &operation {
        Operation::AddEffectLayer { layer, .. } => Some(layer.effect_id),
        _ => None,
    };
    slide(session, operation, phase, window, cx);

    let layers = &session.video().effects;
    if let Some(effect_id) = added
        && layers.iter().any(|layer| layer.effect_id == effect_id)
    {
        session.select_effect(effect_id, cx);
    }
}

fn hint(text: &'static str) -> AnyElement {
    div()
        .text_color(theme::muted())
        .child(text)
        .into_any_element()
}

pub(super) fn clip_picture(session: &Session, clip: &Clip, ticks: i64) -> Option<ClipPicture> {
    let media = session.project().media(clip.media_id)?;

    Some(ClipPicture {
        // As the project names it: `resolved` checks the file, off the UI thread.
        path: media.file.clone(),
        ticks,
        color: clip.color,
        filter: clip.filter,
        effect: clip.effect,
    })
}

pub(super) fn resolved(folder: &Path, picture: &ClipPicture) -> anyhow::Result<ClipPicture> {
    let path = media_path(folder, &picture.path).context("the file is not safe")?;

    Ok(ClipPicture {
        path,
        ..picture.clone()
    })
}

fn draw_samples(clip: &ClipPicture) -> anyhow::Result<Vec<PreviewFrame>> {
    let looks = EFFECTS.map(|(kind, _)| {
        let effect = Effect {
            kind,
            strength_percent: DEFAULT_STRENGTH,
        };
        (clip.color, clip.filter, Some(effect))
    });

    look_samples(&clip.path, clip.ticks, &looks, SAMPLE_WIDTH, SAMPLE_HEIGHT)
}
