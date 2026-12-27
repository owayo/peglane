use serde_json::Value;

/// The saved choice stays independent of the locale used for rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Auto,
    Japanese,
    English,
}

impl Language {
    pub fn read(settings: &Value) -> Self {
        match settings["language"].as_str() {
            Some("ja") => Self::Japanese,
            Some("en") => Self::English,
            _ => Self::Auto,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Japanese => "ja",
            Self::English => "en",
        }
    }

    pub fn locale(self) -> &'static str {
        match self {
            Self::Auto => preferred_locale(sys_locale::get_locales()),
            explicit => explicit.key(),
        }
    }
}

fn preferred_locale(tags: impl IntoIterator<Item = impl AsRef<str>>) -> &'static str {
    for tag in tags {
        let language = tag.as_ref().split(['-', '_']).next().unwrap_or_default();
        if language.eq_ignore_ascii_case("ja") {
            return "ja";
        }
        if language.eq_ignore_ascii_case("en") {
            return "en";
        }
    }
    "en"
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_i18n::t;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn auto_uses_the_first_supported_language_or_english() {
        assert_eq!(preferred_locale(["fr", "JA-jp", "en"]), "ja");
        assert_eq!(preferred_locale(["de-DE", "EN_us", "ja-JP"]), "en");
        assert_eq!(preferred_locale(["eng", "ja_JP"]), "ja");
        assert_eq!(preferred_locale(["jam", "fr"]), "en");
        assert_eq!(preferred_locale(std::iter::empty::<&str>()), "en");
    }

    #[test]
    fn saved_choice_is_distinct_from_the_resolved_locale() {
        assert_eq!(Language::read(&json!({})), Language::Auto);
        for key in ["ja", "en"] {
            let choice = Language::read(&json!({"language":key}));
            assert_eq!(choice.key(), key);
            assert_eq!(choice.locale(), key);
        }
        let auto = Language::read(&json!({"language":"auto"}));
        assert!(matches!(auto.locale(), "ja" | "en"));
        assert_eq!(auto.key(), "auto");
    }

    #[test]
    fn translations_have_matching_keys_and_placeholders() {
        fn placeholders(text: &str) -> Vec<&str> {
            let mut names: Vec<_> = text
                .split("%{")
                .skip(1)
                .map(|part| part.split_once('}').expect("unclosed placeholder").0)
                .collect();
            names.sort_unstable();
            names
        }

        let en: BTreeMap<String, String> =
            serde_json::from_str(include_str!("../locales/en.json")).unwrap();
        let ja: BTreeMap<String, String> =
            serde_json::from_str(include_str!("../locales/ja.json")).unwrap();
        assert_eq!(en.keys().collect::<Vec<_>>(), ja.keys().collect::<Vec<_>>());
        for (key, english) in &en {
            let japanese = &ja[key];
            assert!(
                !english.trim().is_empty() && !japanese.trim().is_empty(),
                "{key}"
            );
            assert!(
                !english
                    .chars()
                    .any(|c| matches!(c, 'ぁ'..='ヿ' | '一'..='鿿')),
                "{key}"
            );
            assert_eq!(placeholders(english), placeholders(japanese), "{key}");
            assert_eq!(t!(key.as_str(), locale = "en"), english.as_str(), "{key}");
            assert_eq!(t!(key.as_str(), locale = "ja"), japanese.as_str(), "{key}");
        }
    }
}
