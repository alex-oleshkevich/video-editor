use gpui::{AnyElement, App, Div, IntoElement, ParentElement, SharedString, Styled, Window, div};
use gpui_component::select::SelectItem;

use crate::language::tr;

#[derive(Clone)]
pub(super) struct FontItem(pub(super) SharedString);

impl FontItem {
    /// The name in its own font.
    fn name(&self) -> Div {
        // See `NAME_FILES` in assets.rs.
        let family = match self.0.as_ref() {
            "Montserrat" | "Rubik" | "Nunito" => format!("{} Name", self.0).into(),
            _ => self.0.clone(),
        };

        div().font_family(family).child(self.0.clone())
    }
}

impl SelectItem for FontItem {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.0.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(self.name().into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.name()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

#[derive(Clone)]
pub(super) struct WeightItem(pub(super) u16);

impl SelectItem for WeightItem {
    type Value = u16;

    fn title(&self) -> SharedString {
        let name = match self.0 {
            100 => tr("Thin", "Тонкий"),
            200 => tr("Extra light", "Сверхсветлый"),
            300 => tr("Light", "Светлый"),
            400 => tr("Regular", "Обычный"),
            500 => tr("Medium", "Средний"),
            600 => tr("Semibold", "Полужирный"),
            700 => tr("Bold", "Жирный"),
            800 => tr("Extra bold", "Сверхжирный"),
            _ => tr("Black", "Чёрный"),
        };
        name.into()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}
