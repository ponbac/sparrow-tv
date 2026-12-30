#![forbid(unsafe_code)]

//! The languages of the installed apps. A text has all of them where it is used.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum Language {
    #[serde(rename = "sv")]
    Swedish,
    #[default]
    #[serde(rename = "en", other)]
    English,
}

impl Language {
    /// What the language calls itself.
    pub const fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Swedish => "Svenska",
        }
    }

    pub const fn other(self) -> Self {
        match self {
            Self::English => Self::Swedish,
            Self::Swedish => Self::English,
        }
    }
}

/// A text of the app in every language.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Text {
    english: &'static str,
    swedish: &'static str,
}

pub const fn text(english: &'static str, swedish: &'static str) -> Text {
    Text { english, swedish }
}

impl Text {
    pub const fn get(self, language: Language) -> &'static str {
        match language {
            Language::English => self.english,
            Language::Swedish => self.swedish,
        }
    }

    /// For what someone types: they may know the name from another language.
    pub fn all(self) -> [&'static str; 2] {
        [self.english, self.swedish]
    }
}

/// Formats a text in the language: `say!(language, "{n} left", "{n} kvar")`.
#[macro_export]
macro_rules! say {
    ($language:expr, $english:literal, $swedish:literal $(, $argument:expr)* $(,)?) => {
        match $language {
            $crate::Language::English => ::std::format!($english $(, $argument)*),
            $crate::Language::Swedish => ::std::format!($swedish $(, $argument)*),
        }
    };
}
