use editor_core::{CameraKind, EffectKind, FilterKind, TextEffect, TransitionKind};
use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::{AddText, SetCaptions};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum CatalogKind {
    Transition,
    Effect,
    Filter,
    Camera,
    TextAnimation,
    CaptionStyle,
    TitleStyle,
}

/// The names the other tools take, from the same lists the app draws from.
pub fn describe_catalog(kind: CatalogKind) -> String {
    let names = match kind {
        CatalogKind::Transition => listed(&TransitionKind::ALL),
        CatalogKind::Effect => listed(&EffectKind::ALL),
        CatalogKind::Filter => listed(&FilterKind::ALL),
        CatalogKind::Camera => choices(schema_for!(CameraKind), ""),
        CatalogKind::TextAnimation => choices(schema_for!(TextEffect), ""),
        CatalogKind::CaptionStyle => choices(schema_for!(SetCaptions), "/properties/style"),
        CatalogKind::TitleStyle => choices(schema_for!(AddText), "/properties/style"),
    };

    json!({ "names": names }).to_string()
}

fn listed<T: Serialize>(all: &[T]) -> Value {
    serde_json::to_value(all).unwrap_or_default()
}

fn choices(schema: Schema, at: &str) -> Value {
    let found = schema.as_value().pointer(at);
    found
        .and_then(|found| found.get("enum"))
        .cloned()
        .unwrap_or_default()
}
