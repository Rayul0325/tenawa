//! The language of a run: decided once, from the option, the settings or the environment, and said in the
//! report.

use super::*;

pub(super) fn language_named(word: &str) -> Option<Language> {
    match word.trim() {
        "en" => Some(Language::En),
        "ko" => Some(Language::Ko),
        _ => None,
    }
}

/// The language of the text setup writes for `language`.
fn lang_of(language: Language) -> Lang {
    match language {
        Language::En => Lang::En,
        Language::Ko => Lang::Ko,
    }
}

/// The variables of the environment that name a locale, the first of which
/// that is set and not empty counts.
const LOCALE_VARIABLES: [&str; 3] = ["LC_ALL", "LC_MESSAGES", "LANG"];

/// The language a locale of the environment names: the language part of
/// the first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set and not empty
/// (the text before the first `_`, `.`, `@` or `-`), compared without
/// regard to case: exactly `ko` is Korean; anything else (`C`, `POSIX`,
/// `en_US.UTF-8`, `kok_IN`, ...), or none, is English.
pub(super) fn locale_language(var: &dyn Fn(&str) -> Option<String>) -> Language {
    let locale = LOCALE_VARIABLES.iter().find_map(|name| var(name).filter(|value| !value.is_empty()));
    let language = locale.as_deref().and_then(|locale| locale.split(['_', '.', '@', '-']).next());
    if language.is_some_and(|language| language.eq_ignore_ascii_case("ko")) {
        Language::Ko
    } else {
        Language::En
    }
}

/// Where the language of this run came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LanguageFrom {
    /// `--language`.
    Option,
    /// The settings held one.
    Settings,
    /// The settings held none, or could not be read: the locale of the
    /// environment named it.
    Environment,
    /// Windows, with none in the settings: the display language of the account (decision 0108).
    Display,
}

/// The language of this run of setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Spoken {
    pub(super) lang: Lang,
    /// What is written into the settings when setup carries things out:
    /// `None` leaves the settings as they are.
    pub(super) write: Option<Language>,
    pub(super) from: LanguageFrom,
}

/// Decide the language of this run: `--language`, else the one the
/// settings hold, else the one the environment names (the locale rule).
/// Settings that cannot be read hold none, so the locale rule decides then
/// too; the run stops at those settings before it writes anything. The
/// environment is not looked at when `--language` or the settings decide.
pub(super) fn decide_language(
    option: Option<Language>,
    settings: &Result<Settings, String>,
    var: &dyn Fn(&str) -> Option<String>,
) -> Spoken {
    if let Some(language) = option {
        return Spoken { lang: lang_of(language), write: Some(language), from: LanguageFrom::Option };
    }
    match settings {
        Ok(settings) => match settings.language {
            Some(language) => Spoken { lang: lang_of(language), write: None, from: LanguageFrom::Settings },
            None => {
                let language = locale_language(var);
                Spoken { lang: lang_of(language), write: Some(language), from: LanguageFrom::Environment }
            }
        },
        // Settings that cannot be read hold no language to keep: the locale
        // rule decides, as for settings without one. Nothing is written (the
        // run stops at those settings).
        Err(_) => {
            Spoken { lang: lang_of(locale_language(var)), write: None, from: LanguageFrom::Environment }
        }
    }
}

/// [`decide_language`] for a run on Windows or not. On Windows the environment names no locale
/// a person chose; without an option and without a language in the settings, the display language
/// of the account counts (`display`, decision 0108) and nothing is written, so that it goes on
/// being followed.
pub(super) fn language_of_run(
    on_windows: bool,
    display: Lang,
    option: Option<Language>,
    settings: &Result<Settings, String>,
    var: &dyn Fn(&str) -> Option<String>,
) -> Spoken {
    let none_chosen = settings.as_ref().is_ok_and(|settings| settings.language.is_none());
    if on_windows && option.is_none() && none_chosen {
        return Spoken { lang: display, write: None, from: LanguageFrom::Display };
    }
    decide_language(option, settings, var)
}

/// What the language line of the report says: the language this run used
/// (it is in the settings now), where it came from, and, for one taken from
/// the environment, how to change it. (Changing it is not undoing it:
/// `uninstall` leaves it as it leaves the other settings.)
pub(super) fn language_said(lang: Lang, from: LanguageFrom) -> String {
    let word = lang.pick("en", "ko");
    match (from, lang) {
        (LanguageFrom::Option, Lang::En) => format!("{word} (as asked)"),
        (LanguageFrom::Option, Lang::Ko) => format!("{word} (옵션대로)"),
        (LanguageFrom::Settings, Lang::En) => format!("{word} (as chosen before)"),
        (LanguageFrom::Settings, Lang::Ko) => format!("{word} (전에 고른 대로)"),
        (LanguageFrom::Display, Lang::En) => format!(
            "{word}, the display language of this account; nothing was written, so tenawa goes on following it. To fix one: `{PROGRAM} setup --language en|ko`."
        ),
        (LanguageFrom::Display, Lang::Ko) => format!(
            "{word}. 이 계정의 표시 언어입니다. 설정에 적지 않았으므로 tenawa 는 계속 그것을 따릅니다. 하나로 정하려면: `{PROGRAM} setup --language en|ko`."
        ),
        (LanguageFrom::Environment, Lang::En) => format!(
            "{word}, taken from the locale this run was started in (`LC_ALL`, `LC_MESSAGES` or `LANG`) and written into the settings; the service, the pages and every later command read it from there. To change it: `{PROGRAM} setup --language en|ko`."
        ),
        (LanguageFrom::Environment, Lang::Ko) => format!(
            "{word}. 이 실행이 시작된 환경의 로케일(`LC_ALL`, `LC_MESSAGES`, `LANG`)에서 가져와 설정에 적었습니다. 서비스와 웹 페이지와 이후의 모든 명령이 설정에서 읽습니다. 바꾸려면: `{PROGRAM} setup --language en|ko`."
        ),
    }
}
