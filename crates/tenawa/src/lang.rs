//! The language of the text written for a person (`ls`, `status`, `agents`,
//! help). JSON results are never translated.

use tenawa_store::{Language, Settings};

/// The language to write in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Ko,
}

impl Lang {
    /// The language the settings choose: English until one is chosen.
    pub fn of(settings: &Settings) -> Lang {
        match settings.language_or_default() {
            Language::En => Lang::En,
            Language::Ko => Lang::Ko,
        }
    }

    /// The language to write in: the one the settings choose; without one, the display language of the account
    /// (`display_language`, a Windows language id that `main` read: `None` where nothing is read, which is every
    /// operating system but Windows); without that, English. `settings` is `None` when the settings could not be
    /// read: they choose nothing then (decision 0108).
    pub fn chosen(settings: Option<&Settings>, display_language: Option<u16>) -> Lang {
        if let Some(language) = settings.and_then(|settings| settings.language) {
            return match language {
                Language::En => Lang::En,
                Language::Ko => Lang::Ko,
            };
        }
        display_language.map_or(Lang::En, of_language_id)
    }

    /// The wording for this language.
    pub fn pick<'a>(self, en: &'a str, ko: &'a str) -> &'a str {
        match self {
            Lang::En => en,
            Lang::Ko => ko,
        }
    }

    /// The word for something that is not chosen yet.
    pub fn none(self) -> &'static str {
        self.pick("none", "없음")
    }
}

/// The primary language of a Windows language id that means Korean (`LANG_KOREAN`).
const LANG_KOREAN: u16 = 0x12;

/// The language a Windows language id means: Korean when its primary language (the low ten bits; the rest is the
/// sublanguage) is Korean, English for every other id and for 0, which Windows gives when it knows none.
pub fn of_language_id(language_id: u16) -> Lang {
    if language_id & 0x3ff == LANG_KOREAN { Lang::Ko } else { Lang::En }
}

/// One wording in both languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Words {
    pub en: &'static str,
    pub ko: &'static str,
}

impl Words {
    pub const fn new(en: &'static str, ko: &'static str) -> Words {
        Words { en, ko }
    }

    pub fn pick(&self, lang: Lang) -> &'static str {
        match lang {
            Lang::En => self.en,
            Lang::Ko => self.ko,
        }
    }
}

/// How many columns a text takes in a terminal: Korean and other wide
/// characters take two.
pub fn display_width(text: &str) -> usize {
    text.chars().map(|c| if is_wide(c) { 2 } else { 1 }).sum()
}

fn is_wide(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
}

/// `text` followed by spaces up to `width` columns.
pub fn padded(text: &str, width: usize) -> String {
    let fill = width.saturating_sub(display_width(text));
    format!("{text}{}", " ".repeat(fill))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Process;

    #[test]
    fn english_until_a_language_is_chosen() {
        assert_eq!(Lang::of(&Settings::default()), Lang::En);
        let korean = Settings { language: Some(Language::Ko), ..Settings::default() };
        assert_eq!(Lang::of(&korean), Lang::Ko);
        assert_eq!(Lang::Ko.pick("none", "없음"), "없음");
        assert_eq!(Lang::En.none(), "none");
        assert_eq!(Words::new("a", "가").pick(Lang::Ko), "가");
    }

    #[test]
    fn a_language_id_whose_primary_language_is_korean_is_korean_and_every_other_is_english() {
        // Korean (Korea) is 0x0412; the primary language is the low ten bits, so any sublanguage counts.
        for id in [0x0412, 0x0012, 0x0812, 0x0c12, 0x1412] {
            assert_eq!(of_language_id(id), Lang::Ko, "{id:#06x}");
        }
        // English (United States), German, Japanese, Chinese (Simplified), nothing (0), and the ids next to Korean.
        // (0x0112, 0x0212 and 0x0312 have 0x12 in the low byte, but their primary language is not Korean: only the low ten bits count.)
        for id in [0x0409, 0x0407, 0x0411, 0x0804, 0, 0x0011, 0x0013, 0x0400, 0xffff, 0x0112, 0x0212, 0x0312]
        {
            assert_eq!(of_language_id(id), Lang::En, "{id:#06x}");
        }
    }

    #[test]
    fn the_settings_choose_the_language_first_then_the_display_language_then_english() {
        let korean = Settings { language: Some(Language::Ko), ..Settings::default() };
        let english = Settings { language: Some(Language::En), ..Settings::default() };
        let none = Settings::default();
        let (korean_ui, english_ui) = (Some(0x0412), Some(0x0409));
        // A language in the settings wins over every display language, and over none.
        assert_eq!(Lang::chosen(Some(&english), korean_ui), Lang::En);
        assert_eq!(Lang::chosen(Some(&korean), english_ui), Lang::Ko);
        assert_eq!(Lang::chosen(Some(&korean), None), Lang::Ko);
        assert_eq!(Lang::chosen(Some(&english), None), Lang::En);
        // No language in the settings: the display language, Korean or not.
        assert_eq!(Lang::chosen(Some(&none), korean_ui), Lang::Ko);
        assert_eq!(Lang::chosen(Some(&none), english_ui), Lang::En);
        assert_eq!(Lang::chosen(Some(&none), Some(0)), Lang::En);
        // Settings that could not be read choose nothing: the display language still speaks.
        assert_eq!(Lang::chosen(None, korean_ui), Lang::Ko);
        assert_eq!(Lang::chosen(None, english_ui), Lang::En);
        // Nothing read (every operating system but Windows): English, as it has always been.
        assert_eq!(Lang::chosen(Some(&none), None), Lang::En);
        assert_eq!(Lang::chosen(None, None), Lang::En);
        assert_eq!(Process::default().display_language, None);
    }

    #[test]
    fn korean_takes_two_columns() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("세션"), 4);
        assert_eq!(padded("세션", 6), "세션  ");
        assert_eq!(padded("toolong", 3), "toolong");
    }
}
