use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};

use editor_agent::dollars;
use serde::{Deserialize, Serialize};

const MICRO_DOLLARS_PER_CENT: i64 = 10_000;
static IS_RUSSIAN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    English,
    Russian,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::Russian];

    /// The two-letter code, as speech recognition names it.
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Russian => "ru",
        }
    }

    /// In the language itself, so a person finds it in any interface.
    pub fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Russian => "Русский",
        }
    }

    pub fn current() -> Self {
        if IS_RUSSIAN.load(Ordering::Relaxed) {
            Self::Russian
        } else {
            Self::English
        }
    }

    pub fn use_everywhere(self) {
        IS_RUSSIAN.store(self == Self::Russian, Ordering::Relaxed);
        gpui_component::set_locale(match self {
            Self::English => "en",
            Self::Russian => "ru",
        });
    }
}

/// One label in every language of the app.
#[derive(Clone, Copy)]
pub struct Label(pub &'static str, pub &'static str);

impl Label {
    pub fn text(self) -> &'static str {
        tr(self.0, self.1)
    }
}

pub fn tr(english: &'static str, russian: &'static str) -> &'static str {
    match Language::current() {
        Language::English => english,
        Language::Russian => russian,
    }
}

/// Money that was spent: below a cent it does not read as nothing.
pub fn spent_dollars(micro_dollars: i64) -> String {
    if (1..MICRO_DOLLARS_PER_CENT).contains(&micro_dollars) {
        return "<$0.01".to_owned();
    }
    dollars(micro_dollars)
}

/// A fraction as this language writes it.
pub fn decimal(number: impl Display) -> String {
    number.to_string().replace('.', tr(".", ","))
}
