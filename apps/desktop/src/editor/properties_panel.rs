use gpui::{
    App, AppContext, Context, Div, Entity, IntoElement, ParentElement, Render, StyleRefinement,
    Styled, Subscription, Window, div, prelude::*, px,
};

use super::brief_fields::BriefFields;
use super::clip_properties::ClipProperties;
use super::crop::{self, CropPanel};
use super::panel::panel_header;
use super::text_properties::TextProperties;
use crate::language::tr;
use crate::parts::{is_news, quiet_button};
use crate::session::{Panel, Session};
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
    Effect,
}

/// The properties of what is selected, in the place of the left panel.
pub struct PropertiesPanel {
    session: Entity<Session>,
    text: Entity<TextProperties>,
    clip: Entity<ClipProperties>,
    crop: Entity<CropPanel>,
    /// The properties of the project itself, shown while nothing is selected.
    brief: Entity<BriefFields>,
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
            brief: cx.new(|cx| BriefFields::new(session.clone(), window, cx)),
            session,
        }
    }

    pub fn save_brief(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.brief.update(cx, |brief, cx| brief.save(window, cx));
    }

    fn layer_pointer(&self, cx: &mut Context<Self>) -> Div {
        let open = quiet_button("open-layer-settings", tr("Open them", "Открыть")).on_click(
            cx.listener(|panel, _, _, cx| {
                panel.session.update(cx, |session, cx| {
                    // A layer with a color or a filter alone was set up in "Color".
                    let has_effect = session
                        .selected_effect()
                        .is_some_and(|layer| layer.kind.is_some());
                    let panel = if has_effect {
                        Panel::Effects
                    } else {
                        Panel::Color
                    };
                    session.show_panel(Some(panel), cx);
                });
            }),
        );

        div()
            .px(px(16.0))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.0))
            .child(div().text_color(theme::muted()).child(tr(
                "The effect layer is set up in “Effects” or “Color”.",
                "Слой эффекта настраивается в «Эффектах» или «Цвете».",
            )))
            .child(open)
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
    } else if session.selected_effect().is_some() {
        Content::Effect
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
            Content::Effect => tr("Effect layer", "Слой эффекта"),
        };
        let fill = StyleRefinement::default().size_full();
        let body = match content {
            Content::Nothing => div()
                .flex()
                .flex_col()
                .gap(px(24.0))
                .child(div().px(px(16.0)).text_color(theme::muted()).child(tr(
                    "Select a clip, a text or a sound on the timeline or the picture to set it up.",
                    "Выделите клип, текст или звук на дорожке или в кадре, чтобы настроить.",
                )))
                .child(self.brief.clone())
                .into_any_element(),
            Content::Effect => self.layer_pointer(cx).into_any_element(),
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
