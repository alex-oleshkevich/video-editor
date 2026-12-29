use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, StyleRefinement, Styled,
    Subscription, Window, div, prelude::*, px,
};

use super::clip_properties::ClipProperties;
use super::crop::{self, CropPanel};
use super::panel::panel_header;
use super::text_properties::TextProperties;
use crate::language::tr;
use crate::parts::is_news;
use crate::session::Session;
use crate::theme;

#[derive(Clone, Copy, PartialEq)]
enum Content {
    Nothing,
    Crop,
    Clip,
    Overlay,
    Music,
    Title,
    Captions,
}

/// The properties of what is selected, in the place of the left panel.
pub struct PropertiesPanel {
    session: Entity<Session>,
    text: Entity<TextProperties>,
    clip: Entity<ClipProperties>,
    crop: Entity<CropPanel>,
    _changed: Subscription,
}

impl PropertiesPanel {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut shown = None;

        Self {
            // Drawing this panel draws what it holds again. The text properties follow the
            // session themselves, so they are left alone until something else takes their place.
            _changed: cx.observe(&session, move |_, session, cx| {
                let now = content(session.read(cx), cx);
                if is_news(&mut shown, now) || !matches!(now, Content::Title | Content::Captions) {
                    cx.notify();
                }
            }),
            text: cx.new(|cx| TextProperties::new(session.clone(), window, cx)),
            clip: cx.new(|cx| ClipProperties::new(session.clone(), window, cx)),
            crop: cx.new(|cx| CropPanel::new(session.clone(), window, cx)),
            session,
        }
    }
}

fn content(session: &Session, cx: &App) -> Content {
    if crop::is_cropping(session, cx) {
        Content::Crop
    } else if session.selected_clip().is_some() {
        Content::Clip
    } else if session.selected_overlay().is_some() {
        Content::Overlay
    } else if session.selected_music().is_some() {
        Content::Music
    } else if session.selected_title().is_some() {
        Content::Title
    } else if session.selected_captions().is_some() {
        Content::Captions
    } else {
        Content::Nothing
    }
}

impl Render for PropertiesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = content(self.session.read(cx), cx);
        let title = match content {
            Content::Nothing => tr("Properties", "Свойства"),
            Content::Crop => tr("Crop the picture", "Обрезать кадр"),
            Content::Clip => tr("Clip", "Клип"),
            Content::Overlay => tr("Overlay", "Наложение"),
            Content::Music => tr("Sound", "Звук"),
            Content::Title => tr("Text", "Текст"),
            Content::Captions => tr("Captions", "Субтитры"),
        };
        let fill = StyleRefinement::default().size_full();
        let body = match content {
            Content::Nothing => div()
                .px(px(16.0))
                .text_color(theme::muted())
                .child(tr(
                    "Select a clip, a text or a sound on the timeline or the picture to set it up.",
                    "Выделите клип, текст или звук на дорожке или в кадре, чтобы настроить.",
                ))
                .into_any_element(),
            Content::Crop => self.crop.clone().cached(fill).into_any_element(),
            Content::Clip | Content::Overlay | Content::Music => {
                self.clip.clone().cached(fill).into_any_element()
            }
            Content::Title | Content::Captions => self.text.clone().cached(fill).into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(panel_header(title, &self.session))
            .child(div().flex_1().min_h_0().pt(px(8.0)).child(body))
    }
}
