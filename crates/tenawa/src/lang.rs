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
    fn korean_takes_two_columns() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("세션"), 4);
        assert_eq!(padded("세션", 6), "세션  ");
        assert_eq!(padded("toolong", 3), "toolong");
    }
}
