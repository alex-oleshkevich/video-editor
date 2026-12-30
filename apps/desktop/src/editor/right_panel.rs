use std::path::Path;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    Role, StatefulInteractiveElement, StyleRefinement, Styled, Subscription, Window, div,
    prelude::*, px,
};

use super::chat::ChatView;
use super::clip_properties::ClipProperties;
use super::crop::{self, CropPanel};
use super::speech_tab::{SpeechProperties, SpeechTab};
use super::text_properties::TextProperties;
use super::transition_properties::TransitionProperties;
use crate::assistant::{Assistant, Problem, Watching};
use crate::creation::{self, Job};
use crate::language::tr;
use crate::parts::{icon, is_news, plain_button};
use crate::session::{Panel, RightTab, Session};
use crate::theme;

const TABS_HEIGHT: f32 = 32.0;

#[derive(Clone, Copy, PartialEq)]
enum Content {
    Crop,
    Transition,
    Clip,
    Speech,
    Text,
    Chat,
}

pub struct RightPanel {
    session: Entity<Session>,
    chat: Entity<ChatView>,
    text: Entity<TextProperties>,
    clip: Entity<ClipProperties>,
    transition: Entity<TransitionProperties>,
    crop: Entity<CropPanel>,
    speech: Entity<SpeechProperties>,
    _changed: [Subscription; 3],
}

impl RightPanel {
    pub fn new(
        session: Entity<Session>,
        chat: Entity<ChatView>,
        speech: Entity<SpeechTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let assistant = chat.read(cx).assistant().clone();
        let mut shown = None;

        Self {
            _changed: [
                // Drawing this panel draws what it holds again. The text properties follow the
                // session themselves, so they are left alone until something else takes their place.
                cx.observe(&session, move |_, session, cx| {
                    let session = session.read(cx);
                    let now = (session.tab, content(session, cx));
                    if is_news(&mut shown, now) || now.1 != Content::Text {
                        cx.notify();
                    }
                }),
                cx.observe(&assistant, |_, _, cx| cx.notify()),
                cx.observe(&creation::jobs(cx), |_, _, cx| cx.notify()),
            ],
            text: cx.new(|cx| TextProperties::new(session.clone(), window, cx)),
            clip: cx.new(|cx| ClipProperties::new(session.clone(), window, cx)),
            transition: cx.new(|cx| TransitionProperties::new(session.clone(), cx)),
            crop: cx.new(|cx| CropPanel::new(session.clone(), window, cx)),
            speech: cx.new(|cx| SpeechProperties::new(speech, cx)),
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
            .then(|| {
                activity(
                    self.chat.read(cx).assistant().read(cx),
                    self.session.read(cx).folder(),
                    cx,
                )
            })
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
pub(super) enum Activity {
    Working,
    Waiting,
}

pub(super) fn activity(assistant: &Assistant, folder: &Path, cx: &App) -> Option<Activity> {
    let is_waiting = assistant.exchanges.last().is_some_and(|exchange| {
        let asks_money = matches!(
            exchange.problem,
            Some(Problem::Ask { .. } | Problem::OverLimit { .. } | Problem::CostIncreased { .. })
        );
        asks_money
            || !exchange.permissions.is_empty()
            || creation::jobs(cx)
                .read(cx)
                .of_task(folder, &exchange.task_id())
                .any(Job::asks)
            || (exchange.is_busy()
                && matches!(
                    exchange.watching,
                    Some(Watching::Offered(_) | Watching::Short { .. })
                ))
    });

    if is_waiting {
        Some(Activity::Waiting)
    } else {
        assistant.is_busy().then_some(Activity::Working)
    }
}

/// What the panel holds under its tabs.
fn content(session: &Session, cx: &App) -> Content {
    let is_clip = session.selected_clip().is_some()
        || session.selected_overlay().is_some()
        || session.selected_music().is_some();
    let is_cut = session.panel == Some(Panel::Transitions) && session.video().clips.len() > 1;
    // The open speech tab has its own settings, unless something else is picked.
    let is_speech = session.panel == Some(Panel::Captions)
        && session.hatched.is_some()
        && !is_clip
        && session.selected_title().is_none();

    match session.tab {
        RightTab::Properties if crop::is_cropping(session, cx) => Content::Crop,
        RightTab::Properties if is_cut => Content::Transition,
        RightTab::Properties if is_clip => Content::Clip,
        RightTab::Properties if is_speech => Content::Speech,
        RightTab::Properties => Content::Text,
        RightTab::Agent => Content::Chat,
    }
}

impl Render for RightPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let current = session.tab;
        let fill = StyleRefinement::default().size_full();
        let content = match content(session, cx) {
            Content::Crop => self.crop.clone().cached(fill).into_any_element(),
            Content::Transition => self.transition.clone().cached(fill).into_any_element(),
            Content::Clip => self.clip.clone().cached(fill).into_any_element(),
            Content::Speech => self.speech.clone().cached(fill).into_any_element(),
            Content::Text => self.text.clone().cached(fill).into_any_element(),
            Content::Chat => self.chat.clone().cached(fill).into_any_element(),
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
