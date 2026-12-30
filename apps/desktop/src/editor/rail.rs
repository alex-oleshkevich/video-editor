use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Window, div, prelude::*, px,
};

use super::{STATUS_HEIGHT, TITLE_HEIGHT, timeline_height};
use crate::language::Label;
use crate::parts::{button, icon, is_news, window_room};
use crate::session::{Panel, Session};
use crate::theme;

/// What the items with their names need.
const LABELLED_HEIGHT: f32 = 336.0;

const ITEMS: [(Panel, &str, Label); 7] = [
    (Panel::Media, "media", Label("Media", "Медиа")),
    (Panel::Text, "text", Label("Text", "Текст")),
    (Panel::Captions, "captions", Label("Captions", "Субтитры")),
    (Panel::Sound, "sound", Label("Sound", "Звук")),
    (
        Panel::Transitions,
        "transition",
        Label("Transitions", "Переходы"),
    ),
    (Panel::Effects, "effects", Label("Effects", "Эффекты")),
    (Panel::Color, "color", Label("Color", "Цвет")),
];

pub struct RailView {
    session: Entity<Session>,
    _session_changed: Subscription,
}

impl RailView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let mut shown = None;

        Self {
            _session_changed: cx.observe(&session, move |_, session, cx| {
                if is_news(&mut shown, session.read(cx).panel()) {
                    cx.notify();
                }
            }),
            session,
        }
    }
}

impl Render for RailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.session.read(cx).panel();
        let room = window_room(window).height - TITLE_HEIGHT - STATUS_HEIGHT;
        let room = f32::from(room) - timeline_height(window, cx);
        let is_compact = room < LABELLED_HEIGHT;

        let items = ITEMS.map(|(panel, icon_name, label)| {
            let label = label.text();
            let is_open = open == Some(panel);
            let color = if is_open {
                theme::text()
            } else {
                theme::muted()
            };

            button(icon_name, label)
                .aria_selected(is_open)
                .w(px(60.0))
                .h(px(if is_compact { 28.0 } else { 44.0 }))
                .flex_col()
                .justify_center()
                .gap(px(3.0))
                .text_size(px(11.0))
                .line_height(px(13.0))
                .text_color(color)
                .when(is_open, |item| item.bg(theme::raised()))
                .on_click(cx.listener(move |rail, _, _, cx| {
                    rail.session.update(cx, |session, cx| {
                        session.show_panel((!is_open).then_some(panel), cx);
                    });
                }))
                .child(icon(icon_name, px(18.0), color))
                .when(!is_compact, |item| item.child(label))
        });

        div()
            .size_full()
            .overflow_hidden()
            .pt(px(8.0))
            .pl(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(items)
    }
}
