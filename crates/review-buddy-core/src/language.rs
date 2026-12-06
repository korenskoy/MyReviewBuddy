use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Language {
    #[default]
    English,
    Russian,
}

impl Language {
    pub fn from_locale(locale: &str) -> Option<Self> {
        let code = locale.split(['-', '_']).next()?.trim();
        if code.eq_ignore_ascii_case("en") {
            Some(Self::English)
        } else if code.eq_ignore_ascii_case("ru") {
            Some(Self::Russian)
        } else {
            None
        }
    }

    pub fn english_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Russian => "Russian",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InterfaceLanguage {
    #[default]
    System,
    English,
    Russian,
}

impl InterfaceLanguage {
    pub fn resolve(self) -> Language {
        static SYSTEM_LANGUAGE: OnceLock<Language> = OnceLock::new();
        match self {
            Self::System => *SYSTEM_LANGUAGE.get_or_init(|| {
                sys_locale::get_locales()
                    .find_map(|locale| Language::from_locale(&locale))
                    .unwrap_or_default()
            }),
            Self::English => Language::English,
            Self::Russian => Language::Russian,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiResponseLanguage {
    #[default]
    Automatic,
    Interface,
    English,
    Russian,
}

impl AiResponseLanguage {
    pub fn resolve(self, interface: InterfaceLanguage) -> Option<Language> {
        match self {
            Self::Automatic => None,
            Self::Interface => Some(interface.resolve()),
            Self::English => Some(Language::English),
            Self::Russian => Some(Language::Russian),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_tags_and_ai_language_are_independent() {
        assert_eq!(Language::from_locale("ru-RU"), Some(Language::Russian));
        assert_eq!(Language::from_locale("en_GB"), Some(Language::English));
        assert_eq!(Language::from_locale("de-DE"), None);
        assert_eq!(
            AiResponseLanguage::Automatic.resolve(InterfaceLanguage::Russian),
            None
        );
        assert_eq!(
            AiResponseLanguage::English.resolve(InterfaceLanguage::Russian),
            Some(Language::English)
        );
        assert_eq!(
            AiResponseLanguage::Interface.resolve(InterfaceLanguage::Russian),
            Some(Language::Russian)
        );
    }
}
