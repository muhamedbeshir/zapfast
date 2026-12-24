//! Bundled gettext localization.
//!
//! Catalogs are compiled from `assets/i18n/*.po` into Rust modules at build
//! time, so there is no libintl, no runtime PO parsing, and no network access.
//! English is both the source language and the fallback for any untranslated
//! message. Only languages with a catalog are offered.

pub use fastframe_i18n::{gettext, ngettext, pgettext};
use serde::{Deserialize, Serialize};

include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

/// The interface languages ZapFast knows about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Locale {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "ar")]
    Arabic,
}

impl Locale {
    /// Every locale shown in the language picker, in a stable order.
    pub const ALL: [Locale; 2] = [Self::English, Self::Arabic];

    /// The language's own name, for the picker.
    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Arabic => "العربية",
        }
    }

    /// Maps a system language tag (BCP 47 or POSIX) to a supported locale by
    /// its language subtag, whatever the region: every Arabic-speaking
    /// country gets the one Arabic catalog.
    pub fn from_system(identifier: &str) -> Option<Locale> {
        fastframe_i18n::LanguageTag::parse(identifier).and_then(|tag| Self::from_tag(&tag))
    }

    /// Maps a parsed language tag to a supported locale, or `None` when the
    /// language has no catalog.
    fn from_tag(tag: &fastframe_i18n::LanguageTag) -> Option<Locale> {
        match tag.language.as_str() {
            "en" => Some(Self::English),
            "ar" => Some(Self::Arabic),
            _ => None,
        }
    }
}

/// Reads a stored language choice. One this build has no catalog for follows
/// the system instead of failing: an error here would make the whole settings
/// file unreadable, and reset everything in it, the app lock included.
pub fn read_choice<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Locale>, D::Error> {
    let tag = Option::<String>::deserialize(deserializer)?;
    Ok(tag.and_then(|tag| Locale::from_system(&tag)))
}

impl fastframe_i18n::Locale for Locale {
    /// The compiled message catalog for this locale. English has none: the
    /// source strings are already English.
    fn catalog(self) -> Option<&'static dyn fastframe_i18n::Translator> {
        match self {
            Self::English => None,
            Self::Arabic => Some(&ar::Translator),
        }
    }
}

/// The first supported language the operating system prefers, falling back
/// to English.
///
/// Unit tests assert the English source strings, so the machine the suite runs
/// on must not decide their outcome: a developer with a Portuguese Brazil
/// system would otherwise see failures that the continuous integration, running
/// in English, does not.
pub fn detect() -> Locale {
    if cfg!(test) {
        return Locale::English;
    }
    fastframe_i18n::detect(Locale::from_tag).unwrap_or_default()
}

/// Resolves a stored preference: an explicit choice wins, otherwise detect.
pub fn resolve(interface_language: Option<Locale>) -> Locale {
    interface_language.unwrap_or_else(detect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arabic_is_detected_and_preserved_as_a_language_choice() {
        for identifier in ["ar", "ar-EG", "ar_EG.UTF-8", "ar-SA", "ar-001"] {
            assert_eq!(Locale::from_system(identifier), Some(Locale::Arabic));
        }
        assert_eq!(serde_json::to_string(&Locale::Arabic).unwrap(), "\"ar\"");
        assert_eq!(
            serde_json::from_str::<Locale>("\"ar\"").unwrap(),
            Locale::Arabic
        );
        assert_eq!(resolve(Some(Locale::Arabic)), Locale::Arabic);
    }

    #[test]
    fn only_english_and_arabic_are_offered() {
        assert_eq!(Locale::ALL, [Locale::English, Locale::Arabic]);
        assert_eq!(Locale::from_system("en-US"), Some(Locale::English));
        for identifier in ["de-DE", "fr", "pt_BR.UTF-8", "zh-Hans", "ja-JP"] {
            assert_eq!(Locale::from_system(identifier), None, "{identifier}");
        }
        assert_eq!(Locale::default(), Locale::English);
    }

    #[test]
    fn arabic_catalog_translates_plain_contextual_and_plural_messages() {
        assert_eq!(gettext(Locale::Arabic, "Search"), "بحث");
        assert_eq!(gettext(Locale::Arabic, "Settings"), "الإعدادات");
        assert_eq!(gettext(Locale::Arabic, "About"), "حول");
        assert_eq!(pgettext(Locale::Arabic, "profile", "About"), "الأخبار");
        assert_eq!(pgettext(Locale::Arabic, "mention", "all"), "الجميع");
        let missing = "A string nobody has translated";
        assert_eq!(gettext(Locale::Arabic, missing), missing);
        // Beside a numeral, 3 to 10 take the plural and every other count
        // the singular, by the last two digits.
        for (count, expected) in [
            (0, "{} عضو"),
            (1, "{} عضو"),
            (2, "{} عضو"),
            (3, "{} أعضاء"),
            (10, "{} أعضاء"),
            (11, "{} عضو"),
            (99, "{} عضو"),
            (100, "{} عضو"),
            (103, "{} أعضاء"),
        ] {
            assert_eq!(
                ngettext(Locale::Arabic, "{} member", "{} members", count),
                expected,
                "{count}"
            );
        }
    }

    /// Every message the template names has Arabic words, so no part of the
    /// Arabic interface falls back to English.
    #[test]
    fn the_arabic_catalog_is_complete() {
        let messages = |catalog: &str| {
            let catalog = catalog.replace("\r\n", "\n");
            let entries = catalog.split("\n\n").skip(1);
            entries
                .map(|entry| {
                    let key: Vec<String> = entry
                        .lines()
                        .filter(|line| line.starts_with("msgctxt") || line.starts_with("msgid"))
                        .map(str::to_owned)
                        .collect();
                    let empty = entry
                        .lines()
                        .any(|line| line.starts_with("msgstr") && line.ends_with(" \"\""));
                    (key, empty)
                })
                .collect::<Vec<_>>()
        };
        let template = messages(include_str!("../assets/i18n/zapfast.pot"));
        let arabic = messages(include_str!("../assets/i18n/ar.po"));
        assert!(template.len() > 1000);
        for (key, _) in template {
            let entry = arabic.iter().find(|(known, _)| *known == key);
            assert!(
                entry.is_some_and(|(_, empty)| !empty),
                "untranslated: {key:?}"
            );
        }
    }

    /// A settings file naming a language earlier builds offered still opens,
    /// with everything else in it kept.
    /// A translation that starts with a Latin word or a name put in later
    /// still reads right to left, so it opens with a mark that says so. A
    /// count leaves the rest to decide, and our own chat is a name.
    #[test]
    fn arabic_that_opens_in_latin_letters_says_which_way_it_reads() {
        let catalog = include_str!("../assets/i18n/ar.po");
        for line in catalog.lines().filter(|line| line.starts_with("msgstr \"")) {
            let Some(text) = line
                .split_once('"')
                .and_then(|(_, text)| text.strip_suffix('"'))
            else {
                continue;
            };
            let counts = ["{count}", "{received}", "{seconds}", "{minutes}", "{hours}"];
            if counts.iter().any(|count| text.starts_with(count)) || text == "{name} (أنت)" {
                continue;
            }
            let arabic = |c: char| crate::bidi::is_strong_rtl(c) && c.is_alphabetic();
            let opens_in_latin = text
                .chars()
                .find(|c| *c == '{' || c.is_alphabetic() || matches!(c, '\u{200E}' | '\u{200F}'))
                .is_some_and(|c| c == '{' || c.is_ascii_alphabetic());
            assert!(
                !(text.chars().any(arabic) && opens_in_latin),
                "put U+200F first: {text}"
            );
        }
    }

    #[test]
    fn a_stored_language_without_a_catalog_follows_the_system() {
        for (stored, expected) in [
            ("\"de\"", None),
            ("\"pt-BR\"", None),
            ("null", None),
            ("\"en\"", Some(Locale::English)),
            ("\"ar\"", Some(Locale::Arabic)),
        ] {
            let settings: crate::settings::Settings = serde_json::from_str(&format!(
                "{{\"interface_language\": {stored}, \"app_lock_hash\": \"kept\"}}"
            ))
            .expect("the settings still open");
            assert_eq!(settings.interface_language, expected, "{stored}");
            assert_eq!(settings.app_lock_hash.as_deref(), Some("kept"));
        }
    }

    /// Every preferred language is tried in order, not only the first: a
    /// desktop that lists an unsupported language first still gets the next.
    #[test]
    fn the_first_supported_preferred_language_wins() {
        assert_eq!(
            fastframe_i18n::first_supported(["nb-NO", "ar-EG", "en-US"], Locale::from_tag),
            Some(Locale::Arabic)
        );
    }

    /// The suite asserts the English source strings, so the language of the
    /// machine that runs it must not decide whether it passes, while an
    /// explicit choice still wins over the detection.
    #[test]
    fn detection_is_english_under_test_and_a_choice_still_wins() {
        assert_eq!(detect(), Locale::English);
        assert_eq!(resolve(Some(Locale::Arabic)), Locale::Arabic);
        assert_eq!(resolve(None), Locale::English);
    }

    /// Without a catalog the bare English count rule applies.
    #[test]
    fn english_plurals_need_no_catalog() {
        for (count, expected) in [(0, "{} members"), (1, "{} member"), (2, "{} members")] {
            assert_eq!(
                ngettext(Locale::English, "{} member", "{} members", count),
                expected
            );
        }
    }

    /// The same English word with two meanings stays two different strings,
    /// and an unknown context falls back to the source.
    #[test]
    fn contextual_lookups_stay_separate_from_plain_ones() {
        assert_eq!(pgettext(Locale::Arabic, "verb", "Chats"), "Chats");
        assert_eq!(pgettext(Locale::English, "verb", "Chats"), "Chats");
        assert_eq!(gettext(Locale::Arabic, "Chats"), "الدردشات");
        assert_eq!(pgettext(Locale::Arabic, "sound", "None"), "بلا صوت");
        assert_eq!(gettext(Locale::Arabic, "None"), "None");
    }

    /// Checks that private reply controls use dedicated translated catalog entries.
    #[test]
    fn private_reply_labels_use_their_own_catalog_entries() {
        assert_eq!(gettext(Locale::Arabic, "Reply privately"), "الرد بشكل خاص");
        assert_eq!(
            gettext(Locale::Arabic, "Original group message unavailable"),
            "رسالة المجموعة الأصلية غير متاحة"
        );
    }
}
