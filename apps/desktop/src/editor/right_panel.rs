use gpui::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    Role, StatefulInteractiveElement, StyleRefinement, Styled, Subscription, Window, div,
    prelude::*, px,
};

use super::chat::ChatView;
use super::clip_properties::ClipProperties;
use super::crop::{self, CropPanel};
use super::text_properties::TextProperties;
use super::transition_properties::TransitionProperties;
use crate::assistant::{Assistant, Problem};
use crate::language::tr;
use crate::parts::{icon, plain_button};
use crate::session::{Panel, RightTab, Session};
use crate::theme;

const TABS_HEIGHT: f32 = 32.0;

pub struct RightPanel {
    session: Entity<Session>,
    chat: Entity<ChatView>,
    text: Entity<TextProperties>,
    clip: Entity<ClipProperties>,
    transition: Entity<TransitionProperties>,
    crop: Entity<CropPanel>,
    _changed: [Subscription; 2],
}

impl RightPanel {
    pub fn new(
        session: Entity<Session>,
        chat: Entity<ChatView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let assistant = chat.read(cx).assistant().clone();

        Self {
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.observe(&assistant, |_, _, cx| cx.notify()),
            ],
            text: cx.new(|cx| TextProperties::new(session.clone(), window, cx)),
            clip: cx.new(|cx| ClipProperties::new(session.clone(), window, cx)),
            transition: cx.new(|cx| TransitionProperties::new(session.clone(), cx)),
            crop: cx.new(|cx| CropPanel::new(session.clone(), window, cx)),
            session,
            chat,
        }
    }

    fn tab(&self, tab: RightTab, current: RightTab, cx: &App) -> AnyElement {
        let (id, name) = match tab {
            RightTab::Properties => ("properties-tab", tr("Properties", "Свойства")),
            RightTab::Agent => ("agent-tab", tr("Agent", "Агент")),
        };
        // What the agent does has to show while its own tab is closed.
        let activity = (tab == RightTab::Agent)
            .then(|| activity(self.chat.read(cx).assistant().read(cx)))
            .flatten();
        let (mark, text) = match activity {
            Some(Activity::Working) => (Some("spinner"), tr("Agent works", "Агент работает")),
            Some(Activity::Waiting) => (Some("warning"), tr("Agent asks", "Агент ждёт вас")),
            None => (None, name),
        };
        let is_current = tab == current;
        let color = if is_current {
            theme::text()
        } else {
            theme::muted()
        };
        let session = self.session.clone();

        plain_button(id, text)
            .role(Role::Tab)
            .aria_selected(is_current)
            .flex_1()
            .h_full()
            .justify_center()
            .gap(px(6.0))
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color)
            .when(is_current, |tab| {
                tab.bg(theme::track())
                    .hover(|style| style.bg(theme::track()))
            })
            .on_click(move |_, _, cx| {
                session.update(cx, |session, cx| {
                    session.tab = tab;
                    cx.notify();
                });
            })
            .children(mark.map(|name| icon(name, px(14.0), color)))
            .child(text)
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum Activity {
    Working,
    Waiting,
}

fn activity(assistant: &Assistant) -> Option<Activity> {
    let is_waiting = assistant.exchanges.last().is_some_and(|exchange| {
        let asks_money = matches!(
            exchange.problem,
            Some(Problem::Ask { .. } | Problem::OverLimit { .. })
        );
        asks_money || !exchange.permissions.is_empty()
    });

    if is_waiting {
        Some(Activity::Waiting)
    } else {
        assistant.is_busy().then_some(Activity::Working)
    }
}

impl Render for RightPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let current = session.tab;
        let is_clip = session.selected_clip().is_some()
            || session.selected_overlay().is_some()
            || session.selected_music().is_some();
        let fill = StyleRefinement::default().size_full();
        let is_cut = session.panel == Some(Panel::Transitions) && session.video().clips.len() > 1;
        let is_cropping = crop::is_cropping(session, cx);
        let content = match current {
            RightTab::Properties if is_cropping => {
                self.crop.clone().cached(fill).into_any_element()
            }
            RightTab::Properties if is_cut => {
                self.transition.clone().cached(fill).into_any_element()
            }
            RightTab::Properties if is_clip => self.clip.clone().cached(fill).into_any_element(),
            RightTab::Properties => self.text.clone().cached(fill).into_any_element(),
            RightTab::Agent => self.chat.clone().cached(fill).into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("right-tabs")
                    .role(Role::TabList)
                    .mt(px(16.0))
                    .mx(px(24.0))
                    .h(px(TABS_HEIGHT))
                    .flex_none()
                    .flex()
                    .rounded(px(8.0))
                    .bg(theme::raised())
                    .children(
                        [RightTab::Properties, RightTab::Agent]
                            .map(|tab| self.tab(tab, current, cx)),
                    ),
            )
            .child(div().flex_1().min_h_0().mt(px(12.0)).child(content))
    }
}
