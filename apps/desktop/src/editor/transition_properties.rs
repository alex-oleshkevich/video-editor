use std::time::Duration;

use editor_core::{ClipId, FrameRate, Operation, Transition, TransitionKind, TransitionSound};
use editor_engine::FileSound;
use gpui::{
    App, Context, Entity, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

use super::panel::slide;
use super::property_parts::row;
use super::transitions_panel::TRANSITIONS;
use crate::language::tr;
use crate::parts::{Slider, button, icon, wide_button};
use crate::session::Session;
use crate::theme;

const MIN_TRANSITION_MILLIS: i64 = 100;
const MAX_TRANSITION_MILLIS: i64 = 1500;
const SLIDER_WIDTH: f32 = 140.0;
const SOUNDS_HEIGHT: f32 = 320.0;
// Opening the sound device takes a moment before the sound starts.
const HEAR_TAIL: Duration = Duration::from_millis(500);

pub struct TransitionProperties {
    session: Entity<Session>,
    cut: Option<(ClipId, Option<Transition>)>,
    /// The sound picked last, until it ends.
    heard: Option<(FileSound, Task<()>)>,
    _changed: [Subscription; 2],
}

impl TransitionProperties {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();

        Self {
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.observe(&playback, |properties, _, cx| {
                    if properties.cut_now(cx) != properties.cut {
                        cx.notify();
                    }
                }),
            ],
            session,
            cut: None,
            heard: None,
        }
    }

    fn cut_now(&self, cx: &App) -> Option<(ClipId, Option<Transition>)> {
        let (from, _) = self.session.read(cx).nearest_cut(cx)?;

        Some((from.clip.clip_id, from.clip.transition))
    }

    fn choose_sound(
        &mut self,
        clip_id: ClipId,
        transition: Transition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        set_transition(&self.session, clip_id, Some(transition), window, cx);
        self.heard = None;
        let Some(kind) = transition.swoosh() else {
            return;
        };

        let frame_rate = self.session.read(cx).video().frame_rate;
        let micros = frame_rate.frames_to_micros(transition.duration);
        match FileSound::swoosh(kind, micros) {
            Ok(sound) => {
                let length = Duration::from_micros(micros.max(0) as u64) + HEAR_TAIL;
                let ended = cx.spawn(async move |properties, cx| {
                    cx.background_executor().timer(length).await;
                    let _ = properties.update(cx, |properties, _| properties.heard = None);
                });
                self.heard = Some((sound, ended));
            }
            Err(error) => tracing::warn!(%error, "cannot play a sound"),
        }
    }

    fn sound(
        &self,
        clip_id: ClipId,
        transition: Transition,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let properties = cx.weak_entity();
        let label = sound_name(transition.sound);
        let choices: Vec<_> = [None, Some(TransitionSound::Silent)]
            .into_iter()
            .chain(
                TRANSITIONS
                    .iter()
                    .filter(|(kind, _)| *kind != transition.kind)
                    .map(|(kind, _)| Some(TransitionSound::Of(*kind))),
            )
            .collect();
        let menu = Button::new("transition-sound")
            .ghost()
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.scrollable(true).max_h(px(SOUNDS_HEIGHT));
                for sound in choices.clone() {
                    let properties = properties.clone();
                    let item = PopupMenuItem::new(sound_name(sound))
                        .checked(sound == transition.sound)
                        .on_click(move |_, window, cx| {
                            let changed = Transition {
                                sound,
                                ..transition
                            };
                            let _ = properties.update(cx, |properties, cx| {
                                properties.choose_sound(clip_id, changed, window, cx);
                            });
                        });
                    menu = menu.item(item);
                }

                menu
            });

        row(tr("Sound", "Звук")).child(menu)
    }

    fn length(
        &self,
        clip_id: ClipId,
        transition: Transition,
        frame_rate: FrameRate,
    ) -> impl IntoElement + use<> {
        let session = self.session.clone();
        let millis = frame_rate.frames_to_micros(transition.duration) / 1000;
        let range = MAX_TRANSITION_MILLIS - MIN_TRANSITION_MILLIS;
        let name = tr("Length", "Длина");
        let slider = Slider::new(
            "transition-length",
            name,
            (millis - MIN_TRANSITION_MILLIS) as f32 / range as f32,
            move |position, phase, window, cx| {
                let millis = MIN_TRANSITION_MILLIS + (position * range as f32) as i64;
                session.update(cx, |session, cx| {
                    let operation = Operation::SetClipTransition {
                        video_id: session.video_id(),
                        clip_id,
                        transition: Some(Transition {
                            duration: frame_rate.nearest_frame(millis * 1000).max(1),
                            ..transition
                        }),
                    };
                    slide(session, operation, phase, window, cx);
                });
            },
        );
        let number = format!("{:.1}", millis as f32 / 1000.0).replace('.', tr(".", ","));
        let seconds = format!("{number} {}", tr("s", "с"));

        row(name)
            .child(div().text_color(theme::muted()).child(seconds))
            .child(div().w(px(SLIDER_WIDTH)).child(slider))
    }
}

impl Render for TransitionProperties {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.cut = self.cut_now(cx);

        let content = div()
            .id("transition-properties")
            .size_full()
            .overflow_y_scroll()
            .px(px(16.0))
            .pt(px(4.0))
            .pb(px(24.0))
            .text_size(px(12.0));
        let Some((clip_id, transition)) = self.cut else {
            return content;
        };
        let Some(transition) = transition else {
            return content.text_color(theme::muted()).child(tr(
                "Pick a transition on the left to put it on this cut.",
                "Выберите переход слева, чтобы поставить его на этот стык.",
            ));
        };

        let name = TRANSITIONS
            .iter()
            .find(|(kind, _)| *kind == transition.kind)
            .map_or("", |(_, name)| name.text());
        let frame_rate = self.session.read(cx).video().frame_rate;
        let sound = self.sound(clip_id, transition, cx);

        let session = self.session.clone();
        let label = tr("Apply to all cuts", "На все стыки");
        let everywhere = wide_button("transition-everywhere", label)
            .mt(px(16.0))
            .on_click(move |_, window, cx| {
                session.update(cx, |session, cx| {
                    let video_id = session.video_id();
                    let clips = &session.video().clips;
                    let operations = clips[..clips.len().saturating_sub(1)]
                        .iter()
                        .map(|clip| Operation::SetClipTransition {
                            video_id,
                            clip_id: clip.clip_id,
                            transition: Some(transition),
                        })
                        .collect();
                    session.apply(Operation::Batch { operations }, window, cx);
                });
            })
            .child(label);

        let session = self.session.clone();
        let label = tr("Remove the transition", "Убрать переход");
        let remove = button("transition-remove", label)
            .mt(px(8.0))
            .w_full()
            .h(px(28.0))
            .justify_center()
            .gap(px(8.0))
            .text_color(theme::muted())
            .on_click(move |_, window, cx| {
                set_transition(&session, clip_id, None, window, cx);
            })
            .child(icon("trash", px(14.0), theme::muted()))
            .child(label);

        content
            .child(
                div()
                    .py(px(12.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(self.length(clip_id, transition, frame_rate))
            .child(sound)
            .child(everywhere)
            .child(remove)
    }
}

fn set_transition(
    session: &Entity<Session>,
    clip_id: ClipId,
    transition: Option<Transition>,
    window: &mut Window,
    cx: &mut App,
) {
    session.update(cx, |session, cx| {
        let operation = Operation::SetClipTransition {
            video_id: session.video_id(),
            clip_id,
            transition,
        };
        session.apply(operation, window, cx);
    });
}

fn sound_name(sound: Option<TransitionSound>) -> &'static str {
    let of_kind = |kind: TransitionKind| {
        TRANSITIONS
            .iter()
            .find(|(listed, _)| *listed == kind)
            .map_or("", |(_, name)| name.text())
    };

    match sound {
        None => tr("Its own", "Свой"),
        Some(TransitionSound::Silent) => tr("No sound", "Без звука"),
        Some(TransitionSound::Of(kind)) => of_kind(kind),
    }
}
