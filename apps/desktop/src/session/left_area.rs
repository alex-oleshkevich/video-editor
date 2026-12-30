use serde::{Deserialize, Serialize};

use super::Panel;

/// What the left side of the window holds.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LeftArea {
    panel: Option<Panel>,
    is_hidden: bool,
    /// Properties stand over the two above, which come back when the selection is cleared.
    has_properties: bool,
}

impl LeftArea {
    /// The rail with this panel beside it.
    pub fn with_panel(panel: Option<Panel>) -> Self {
        Self {
            panel,
            ..Self::default()
        }
    }

    /// The panel on screen.
    pub fn panel(self) -> Option<Panel> {
        self.panel
            .filter(|_| !self.is_hidden && !self.has_properties)
    }

    pub fn has_properties(self) -> bool {
        self.has_properties
    }

    pub fn is_shown(self) -> bool {
        !self.is_hidden || self.has_properties
    }

    pub fn has_materials(self) -> bool {
        !self.is_hidden && !self.has_properties
    }

    pub fn toggled_materials(self) -> Self {
        Self {
            is_hidden: self.has_materials(),
            has_properties: false,
            ..self
        }
    }

    pub fn toggled_properties(self) -> Self {
        Self {
            is_hidden: self.has_properties || self.is_hidden,
            has_properties: !self.has_properties,
            ..self
        }
    }

    /// Something on the timeline or the picture was selected.
    pub(super) fn selected(self) -> Self {
        // These act on the selection, so they stay.
        let acts_on_it = matches!(
            self.panel(),
            Some(Panel::Effects | Panel::Color | Panel::Transitions | Panel::Captions)
        );

        Self {
            has_properties: self.has_properties || !acts_on_it,
            ..self
        }
    }

    pub(super) fn deselected(self) -> Self {
        Self {
            has_properties: false,
            ..self
        }
    }
}
