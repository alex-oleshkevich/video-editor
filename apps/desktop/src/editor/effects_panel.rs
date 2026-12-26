use std::path::Path;
use std::sync::Arc;

use anyhow::Context as _;
use editor_core::{Clip, ClipId, Effect, EffectKind, Operation, media_path};
use editor_engine::{ClipPicture, PreviewFrame, look_samples};
use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, Render, RenderImage,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*, px,
};

use super::panel::{labelled_slider, panel_shell, sample_tile, slide};
use crate::files::render_image;
use crate::language::{Label, tr};
use crate::parts::Slider;
use crate::session::{Panel, Session};
use crate::theme;

const TILE_WIDTH: f32 = 126.0;
const TILE_HEIGHT: f32 = 80.0;
const SAMPLE_WIDTH: u32 = 252;
const SAMPLE_HEIGHT: u32 = 160;
const DEFAULT_STRENGTH: u32 = 70;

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

pub struct EffectsPanel {
    session: Entity<Session>,
    samples: Vec<Option<Arc<RenderImage>>>,
    subject: Option<ClipPicture>,
    _changed: [Subscription; 2],
}

impl EffectsPanel {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();

        Self {
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.observe(&playback, |panel, playback, cx| {
                    if panel.session.read(cx).panel == Some(Panel::Effects)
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
        }
    }

    fn subject_now(&self, cx: &App) -> Option<ClipPicture> {
        let session = self.session.read(cx);
        if session.panel != Some(Panel::Effects) {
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

    fn effects(&self, clip: &Clip, cx: &mut Context<Self>) -> AnyElement {
        let clip_id = clip.clip_id;
        let current = clip.effect;
        let tiles = (0..).zip(EFFECTS).map(|(index, (kind, name))| {
            let is_current = current.is_some_and(|effect| effect.kind == kind);
            let effect = (!is_current).then_some(Effect {
                kind,
                strength_percent: current
                    .map_or(DEFAULT_STRENGTH, |effect| effect.strength_percent),
            });

            self.tile(index, name, is_current)
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.session.update(cx, |session, cx| {
                        let video_id = session.video_id();
                        let operation = Operation::SetClipEffect {
                            video_id,
                            clip_id,
                            effect,
                        };
                        session.apply(operation, window, cx);
                    });
                }))
        });
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .children(tiles)
            .into_any_element()
    }

    fn strength_slider(&self, clip_id: ClipId, effect: Effect) -> impl IntoElement + use<> {
        let session = self.session.clone();
        let strength = effect.strength_percent;

        let label = tr("Strength", "Сила");
        let slider = Slider::new(
            "effect-strength",
            label,
            strength as f32 / 100.0,
            move |position, phase, window, cx| {
                session.update(cx, |session, cx| {
                    let operation = Operation::SetClipEffect {
                        video_id: session.video_id(),
                        clip_id,
                        effect: Some(Effect {
                            strength_percent: (position * 100.0).round() as u32,
                            ..effect
                        }),
                    };
                    slide(session, operation, phase, window, cx);
                });
            },
        );

        labelled_slider(label, format!("{strength}%"), slider)
    }
}

impl Render for EffectsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.make_samples(cx);

        let session = self.session.read(cx);
        let clip = session.current_clip(cx).map(|placed| placed.clip.clone());
        // Under the tiles, not inside them: it stays in sight while they scroll. A mirror is
        // either there or not.
        let strength = clip.as_ref().and_then(|clip| {
            let effect = clip
                .effect
                .filter(|effect| effect.kind != EffectKind::Mirror)?;
            Some(self.strength_slider(clip.clip_id, effect))
        });
        let content = match clip {
            Some(clip) => self.effects(&clip, cx),
            None => hint(tr("Add a video first", "Сначала добавьте видео")),
        };

        panel_shell(tr("Effects", "Эффекты"), &self.session, content)
            .children(strength.map(|strength| div().px(px(20.0)).py(px(12.0)).child(strength)))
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
