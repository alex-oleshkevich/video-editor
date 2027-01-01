use editor_core::{Operation, Track, TrackKind, Video};
use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, Input, InputState};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;

use super::timeline::{Row, TimelineView};
use crate::language::tr;
use crate::parts::{SlidePhase, Slider, button, field_ring, icon};
use crate::session::Session;
use crate::theme;

const NAME_LEFT: f32 = 20.0;
const NAME_WIDTH: f32 = 76.0;
const SLIDER_LEFT: f32 = 100.0;
const SLIDER_WIDTH: f32 = 60.0;
const HEAD_RIGHT: f32 = 12.0;
const HEAD_BUTTON: f32 = 24.0;
const HEAD_ICON: f32 = 16.0;
const LOUDEST_PERCENT: f32 = 200.0;

/// What the app calls a track the person has not named.
pub fn track_name(video: &Video, kind: TrackKind, track: u32) -> SharedString {
    let name = video.tracks.get(kind, track).name;
    if !name.is_empty() {
        return name.into();
    }
    // A detached sound or a recorded voice is no music.
    let mut sounds = video
        .music
        .iter()
        .filter(|music| music.track == track)
        .peekable();
    let is_voice = sounds.peek().is_some() && sounds.all(|music| music.is_voice);
    match kind {
        TrackKind::Main => tr("Video", "Видео").into(),
        TrackKind::Overlays => tr("Overlay", "Наложение").into(),
        TrackKind::Captions => tr("Captions", "Субтитры").into(),
        TrackKind::Effects => tr("Effects", "Эффекты").into(),
        TrackKind::Text => format!("{} {}", tr("Text", "Текст"), track + 1).into(),
        TrackKind::Music if is_voice && track == 0 => tr("Voice", "Голос").into(),
        TrackKind::Music if is_voice => format!("{} {}", tr("Voice", "Голос"), track + 1).into(),
        TrackKind::Music if track == 0 => tr("Music", "Музыка").into(),
        TrackKind::Music => format!("{} {}", tr("Sound", "Звук"), track + 1).into(),
    }
}

pub(super) fn set_track(
    session: &Entity<Session>,
    (kind, index): (TrackKind, u32),
    change: impl FnOnce(&mut Track),
    phase: SlidePhase,
    window: &mut Window,
    cx: &mut App,
) {
    session.update(cx, |session, cx| {
        let mut track = session.video().tracks.get(kind, index);
        change(&mut track);
        let operation = Operation::SetTrack {
            video_id: session.video_id(),
            kind,
            index,
            track,
        };
        match phase {
            SlidePhase::Start => session.apply(operation, window, cx),
            SlidePhase::Move => session.apply_drag(operation, window, cx),
        }
    });
}

pub(super) fn add_track(
    session: &Entity<Session>,
    kind: TrackKind,
    window: &mut Window,
    cx: &mut App,
) {
    session.update(cx, |session, cx| {
        let operation = Operation::AddTrack {
            video_id: session.video_id(),
            kind,
        };
        session.apply(operation, window, cx);
    });
}

fn add_item(name: &'static str, session: &Entity<Session>, kind: TrackKind) -> PopupMenuItem {
    let session = session.clone();
    PopupMenuItem::new(name).on_click(move |_, window, cx| add_track(&session, kind, window, cx))
}

/// The button over the heads that adds a track of text or sound.
pub fn add_button(session: &Entity<Session>) -> impl IntoElement + use<> {
    let session = session.clone();

    Button::new("add-track")
        .ghost()
        .label(tr("+ Track", "+ Дорожка"))
        .text_color(theme::muted())
        .dropdown_menu(move |menu, _, _| {
            menu.item(add_item(
                tr("Text track", "Дорожка текста"),
                &session,
                TrackKind::Text,
            ))
            .item(add_item(
                tr("Sound track", "Дорожка звука"),
                &session,
                TrackKind::Music,
            ))
        })
}

/// The head of one row: its name, one switch, a volume for sound. The rest is in its menu.
pub fn head(
    session: &Entity<Session>,
    video: &Video,
    row: Row,
    (top, width): (f32, f32),
    renaming: Option<&Entity<InputState>>,
    cx: &mut Context<TimelineView>,
) -> AnyElement {
    let (kind, index) = (row.kind, row.track);
    let track = video.tracks.get(kind, index);
    let id = kind as usize * 100 + index as usize;
    let name = track_name(video, kind, index);
    let is_heard = matches!(kind, TrackKind::Main | TrackKind::Music);
    let (switch_name, icon_name, is_off) = match (is_heard, track.is_muted, track.is_hidden) {
        (true, true, _) => (tr("Turn the sound on", "Включить звук"), "volume-off", true),
        (true, false, _) => (tr("No sound", "Без звука"), "volume", false),
        (false, _, true) => (tr("Show", "Показать"), "eye-off", true),
        (false, _, false) => (tr("Hide", "Скрыть"), "eye", false),
    };
    let toggle = move |track: &mut Track| {
        if is_heard {
            track.is_muted = !track.is_muted;
        } else {
            track.is_hidden = !track.is_hidden;
        }
    };
    let (switched, menu_session, slid) = (session.clone(), session.clone(), session.clone());
    let color = if is_off {
        theme::text()
    } else {
        theme::muted()
    };
    let switch = button(("track-switch", id), switch_name)
        .absolute()
        .right(px(HEAD_RIGHT))
        .top(px((row.height - HEAD_BUTTON) / 2.0))
        .size(px(HEAD_BUTTON))
        .justify_center()
        .tooltip(move |window: &mut Window, cx: &mut App| {
            Tooltip::new(switch_name).build(window, cx)
        })
        .on_click(move |_, window, cx| {
            set_track(
                &switched,
                (kind, index),
                toggle,
                SlidePhase::Start,
                window,
                cx,
            );
        })
        .child(icon(icon_name, px(HEAD_ICON), color));
    let title = div()
        .absolute()
        .left(px(NAME_LEFT))
        .top(px((row.height - 16.0) / 2.0))
        .w(px(NAME_WIDTH))
        .flex()
        .items_center()
        .gap(px(4.0))
        .text_size(px(11.0))
        .line_height(px(16.0))
        .when(track.is_locked, |title| {
            title.child(icon("lock", px(12.0), theme::text()))
        });
    let title = match renaming {
        Some(input) => title.child(
            div()
                .relative()
                .flex_1()
                .on_action(cx.listener(|timeline, _: &Escape, window, cx| {
                    timeline.end_rename(window, cx);
                }))
                .child(Input::new(input).appearance(false))
                .child(field_ring(input, 4.0)),
        ),
        None => title.child(div().min_w_0().truncate().child(name)),
    };
    let volume = (kind == TrackKind::Music).then(|| {
        let position = track.volume_percent as f32 / LOUDEST_PERCENT;
        div()
            .absolute()
            .left(px(SLIDER_LEFT))
            .top(px((row.height - 24.0) / 2.0))
            .w(px(SLIDER_WIDTH))
            .child(Slider::new(
                ("track-volume", id),
                tr("Track volume", "Громкость дорожки"),
                position,
                move |position, phase, window, cx| {
                    let percent = (position * LOUDEST_PERCENT).round() as u32;
                    let change = |track: &mut Track| track.volume_percent = percent;
                    set_track(&slid, (kind, index), change, phase, window, cx);
                },
            ))
    });
    let timeline = cx.weak_entity();

    div()
        .id(("track-head", id))
        .absolute()
        .left_0()
        .top(px(top))
        .w(px(width))
        .h(px(row.height))
        .bg(theme::background())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(title)
        .children(volume)
        .child(switch)
        .context_menu(move |menu, _, _| {
            let session = menu_session.clone();
            let renamed = timeline.clone();
            let mut menu = menu.item(PopupMenuItem::new(tr("Rename", "Переименовать")).on_click(
                move |_, window, cx| {
                    let renamed = renamed.clone();
                    // After the menu has given the focus back.
                    window.defer(cx, move |window, cx| {
                        let _ = renamed.update(cx, |timeline, cx| {
                            timeline.rename_track(kind, index, window, cx);
                        });
                    });
                },
            ));
            let switched = session.clone();
            menu = menu.item(
                PopupMenuItem::new(switch_name).on_click(move |_, window, cx| {
                    set_track(
                        &switched,
                        (kind, index),
                        toggle,
                        SlidePhase::Start,
                        window,
                        cx,
                    );
                }),
            );
            let locked = session.clone();
            let lock_name = if track.is_locked {
                tr("Unlock", "Снять замок")
            } else {
                tr("Lock", "Заблокировать")
            };
            menu = menu.item(
                PopupMenuItem::new(lock_name).on_click(move |_, window, cx| {
                    let change = |track: &mut Track| track.is_locked = !track.is_locked;
                    set_track(
                        &locked,
                        (kind, index),
                        change,
                        SlidePhase::Start,
                        window,
                        cx,
                    );
                }),
            );
            if !matches!(kind, TrackKind::Text | TrackKind::Music) {
                return menu;
            }
            let deleted = session.clone();
            menu.separator()
                .item(add_item(
                    tr("Add a track", "Добавить дорожку"),
                    &session,
                    kind,
                ))
                .item(
                    PopupMenuItem::new(tr("Delete the track", "Удалить дорожку")).on_click(
                        move |_, window, cx| {
                            deleted.update(cx, |session, cx| {
                                let operation = Operation::DeleteTrack {
                                    video_id: session.video_id(),
                                    kind,
                                    index,
                                };
                                session.apply(operation, window, cx);
                            });
                        },
                    ),
                )
        })
        .into_any_element()
}
