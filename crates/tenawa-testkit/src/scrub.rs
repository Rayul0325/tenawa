//! What a failure of a test may say in a public log: text without the places and names of a person or of the machine.
//!
//! The log of the Windows job is public. A program under test writes paths (the scratch folder of the space and the
//! folder it is in), the name of the computer and of the account, and the value that names the service's pipe; a
//! failure that quotes such a text must not carry them. [`Hide`] is the one place that says what is hidden and how:
//!
//! - a folder or file is hidden in every way it is written: as given, in its long form (the form of a path that the
//!   system gives back, with and without the `\\?\` prefix: the first run of a Windows job showed `RUNNER~1` for the
//!   account), with doubled backslashes (how a JSON text or a debug print writes it) and with forward slashes;
//! - a name (a computer, an account) is hidden in any letter case: a program may write a name in lower case that the
//!   environment says in upper case;
//! - the value that names a pipe (`tnw_pipe_` and the digits after it) is hidden whole, before anything else is
//!   looked for, so that a hidden name that is part of its digits cannot cut it in two;
//! - the longest text is looked for first, in one pass over the text: a folder is hidden as the folder it is, not as
//!   the folder it is in, and the word that stands in the place of a hidden text is never looked into again.
//!
//! For a test whose failure may say anything (a diagnosis, the text of an `unwrap`, the two values of an `assert_eq!`)
//! there is [`Hide::for_a_public_log`], which also hides two shapes that no list of values holds (a short name such as
//! `RUNNER~1`, and the engine's pipe name, whose user part is the account's name with letters left out), and
//! [`hide_panics_from_the_public_log`], which puts every panic text of the test program through it.
//!
//! Pure text but for that last one: tested on every system (the Windows tests that use it run on the GitHub runner
//! only).

use std::path::Path;
use std::sync::Once;

/// What stands in the place of the value that names a pipe.
const VALUE_WORD: &str = "<value>";
const KEY_WORD: &str = "<key>";
/// The start of that value (the digits that follow it are hexadecimal).
const VALUE_START: &str = "tnw_pipe_";
/// How the keys and tokens of the entrance start (`tnw_`, then nothing or `at_`, `rt_`, `ac_`), and how many hex
/// digits at least follow in one.
const KEY_START: &str = "tnw_";
const KEY_KINDS: [&str; 4] = ["at_", "rt_", "ac_", ""];
const KEY_DIGITS: usize = 32;
const TICKET_START: &str = "ticket=";
const TICKET_WORD: &str = "<ticket>";
/// A name shorter than this is not hidden: it would hide every place it is a part of a word.
const SHORTEST_NAME: usize = 3;

/// What is to be hidden, and the word that stands in its place.
#[derive(Debug, Clone, Default)]
pub struct Hide {
    items: Vec<(String, &'static str)>,
    /// Whether short names and the engine's pipe names are hidden too ([`Hide::for_a_public_log`]).
    shapes: bool,
}

impl Hide {
    /// Nothing hidden yet (the value that names a pipe is always hidden).
    #[must_use]
    pub fn new() -> Hide {
        Hide::default()
    }

    /// What a public log must not hold, from values that are handed in: every folder in every way it is written
    /// ([`Hide::path`], and with its backslashes doubled twice), every name, and the two shapes of the module.
    #[must_use]
    pub fn for_a_public_log(folders: &[(&Path, &'static str)], names: &[&str]) -> Hide {
        let mut hide = Hide::new();
        for (folder, word) in folders {
            hide = hide.path(folder, word);
            hide.push(folder.display().to_string().replace('\\', r"\\\\"), word);
        }
        for name in names {
            hide = hide.name(name, "<name>");
        }
        hide.shapes = true;
        hide
    }

    /// [`Hide::for_a_public_log`] of this process's own environment: the temporary folders, the profile, the checkout
    /// of the job, the computer and the account.
    #[must_use]
    pub fn for_a_public_log_of_this_process() -> Hide {
        let value = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let folders: Vec<(std::path::PathBuf, &'static str)> = [
            ("TENAWA_TEST_TMP", "<temp>"),
            ("RUNNER_TEMP", "<temp>"),
            ("TEMP", "<temp>"),
            ("TMP", "<temp>"),
            ("USERPROFILE", "<profile>"),
            ("GITHUB_WORKSPACE", "<workspace>"),
        ]
        .into_iter()
        .filter_map(|(name, word)| Some((value(name)?.into(), word)))
        .collect();
        let folders: Vec<(&Path, &'static str)> =
            folders.iter().map(|(folder, word)| (folder.as_path(), *word)).collect();
        let names: Vec<String> =
            ["COMPUTERNAME", "USERNAME", "USERDOMAIN"].into_iter().filter_map(value).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        Hide::for_a_public_log(&folders, &names)
    }

    /// A folder or file, in every way it is written (see the module).
    #[must_use]
    pub fn path(mut self, path: &Path, word: &'static str) -> Hide {
        let given = path.display().to_string();
        let mut forms = vec![given.clone()];
        if let Ok(long) = std::fs::canonicalize(path) {
            let long = long.display().to_string();
            forms.push(long.strip_prefix(r"\\?\").unwrap_or(&long).to_string());
            forms.push(long);
        }
        for form in forms.clone() {
            forms.push(form.replace('\\', r"\\"));
            forms.push(form.replace('\\', "/"));
        }
        for form in forms {
            self.push(form, word);
        }
        self
    }

    /// A name (a computer, an account), in any letter case. Fewer than three letters is not hidden.
    #[must_use]
    pub fn name(mut self, name: &str, word: &'static str) -> Hide {
        if name.chars().count() >= SHORTEST_NAME {
            self.push(name.to_string(), word);
        }
        self
    }

    /// The value of each of these variables of the environment of this process, as a name (a variable that is not
    /// set is skipped).
    #[must_use]
    pub fn from_environment(mut self, variables: &[&str], word: &'static str) -> Hide {
        for variable in variables {
            if let Ok(value) = std::env::var(variable) {
                self = self.name(&value, word);
            }
        }
        self
    }

    fn push(&mut self, text: String, word: &'static str) {
        if !text.is_empty() && !self.items.iter().any(|(known, _)| *known == text) {
            self.items.push((text, word));
        }
    }

    /// `text` with everything that this hides replaced by its word.
    #[must_use]
    pub fn text(&self, text: &str) -> String {
        let text = hide_values(text);
        let text = hide_keys(&text);
        let text = hide_tickets(&text);
        // The longest first, in one pass: at each place the longest hidden text that starts there is replaced.
        let mut items: Vec<(String, &'static str)> =
            self.items.iter().map(|(what, word)| (what.to_ascii_lowercase(), *word)).collect();
        items.sort_by_key(|(what, _)| std::cmp::Reverse(what.len()));
        // Lower-casing the ASCII letters keeps every byte where it was, so a place in one is a place in the other.
        let lower = text.to_ascii_lowercase();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        while at < text.len() {
            if let Some((what, word)) = items.iter().find(|(what, _)| lower[at..].starts_with(what.as_str()))
            {
                out.push_str(word);
                at += what.len();
            } else {
                let next = text[at..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&text[at..at + next]);
                at += next;
            }
        }
        if self.shapes { hide_short_names(&hide_engine_pipes(&out)) } else { out }
    }
}

/// `text` with every engine pipe name (`herdr-core-<user>-<session>.sock`, a holder's too) replaced by one word.
fn hide_engine_pipes(text: &str) -> String {
    const START: &str = "herdr-core-";
    const END: &str = ".sock";
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(START) {
        let start = at + found;
        let name = lower[start..]
            .find(END)
            .map(|end| start + end + END.len())
            .filter(|end| !lower[start..*end].contains(['"', '\n', '\\', '/']));
        out.push_str(&text[at..start]);
        if let Some(end) = name {
            out.push_str("<engine-pipe>");
            at = end;
        } else {
            out.push_str(&text[start..start + START.len()]);
            at = start + START.len();
        }
    }
    out.push_str(&text[at..]);
    out
}

/// `text` with every short (8.3) name (at most six characters, `~` and a number) replaced by one word: which long
/// name it stands for, the account's for one, cannot be known from a list of values.
fn hide_short_names(text: &str) -> String {
    let short = |word: &str| {
        word.split_once('~').is_some_and(|(stem, number)| {
            (1..=6).contains(&stem.chars().count())
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
        })
    };
    let ends = |c: char| c.is_whitespace() || "\\/\"'.,:;=()[]{}|<>".contains(c);
    text.split_inclusive(ends)
        .map(|piece| {
            let word = piece.trim_end_matches(ends);
            if short(word) { format!("<short>{}", &piece[word.len()..]) } else { piece.to_string() }
        })
        .collect()
}

/// What a panic says in the public log: where and what, hidden first and cut (from its start) after.
#[must_use]
pub fn panic_text(hide: &Hide, location: &str, message: &str) -> String {
    format!("panicked at {}: {}", hide.text(location), tail(&hide.text(message), 6000))
}

/// From here on, every panic of this program is said through [`Hide::for_a_public_log_of_this_process`]: the text of
/// an `assert!`, an `unwrap` or a `panic!` as much as one that a test wrote itself. A test whose failure may reach a
/// public log calls this before anything else.
pub fn hide_panics_from_the_public_log() {
    static PUT: Once = Once::new();
    PUT.call_once(|| {
        std::panic::set_hook(Box::new(|panic| {
            let message = panic
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| panic.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("(a panic without a text)");
            let location = panic.location().map(ToString::to_string).unwrap_or_default();
            // (`eprintln!`, so that the test harness keeps it with the output of the test that panicked.)
            #[allow(clippy::print_stderr)]
            {
                eprintln!("{}", panic_text(&Hide::for_a_public_log_of_this_process(), &location, message));
            }
        }));
    });
}

/// `text` with every key and token of the entrance replaced by one word: a test of the entrance on a public log
/// never prints one, and a failure that quotes an answer is no exception.
fn hide_keys(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let (mut at, mut from) = (0, 0);
    while let Some(found) = lower[from..].find(KEY_START) {
        let start = from + found;
        let rest = &lower[start + KEY_START.len()..];
        let whole = KEY_KINDS.iter().find_map(|kind| {
            let digits = rest.strip_prefix(kind)?.bytes().take_while(u8::is_ascii_hexdigit).count();
            (digits >= KEY_DIGITS).then_some(KEY_START.len() + kind.len() + digits)
        });
        from = start + KEY_START.len();
        if let Some(length) = whole {
            out.push_str(&text[at..start]);
            out.push_str(KEY_WORD);
            at = start + length;
            from = at;
        }
    }
    out.push_str(&text[at..]);
    out
}

/// `text` with the ticket in an address (`ticket=` and its hex digits: the page of a waiting login, and the
/// address of a file link) replaced by one word. A failing login test would otherwise quote it.
fn hide_tickets(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let (mut at, mut from) = (0, 0);
    while let Some(found) = lower[from..].find(TICKET_START) {
        let start = from + found + TICKET_START.len();
        let digits = lower[start..].bytes().take_while(u8::is_ascii_hexdigit).count();
        from = start;
        if digits >= KEY_DIGITS {
            out.push_str(&text[at..start]);
            out.push_str(TICKET_WORD);
            at = start + digits;
            from = at;
        }
    }
    out.push_str(&text[at..]);
    out
}

/// `text` with every value that names a pipe (`tnw_pipe_` and its digits) replaced by one word.
fn hide_values(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(VALUE_START) {
        let start = at + found;
        let digits = lower[start + VALUE_START.len()..].bytes().take_while(u8::is_ascii_hexdigit).count();
        out.push_str(&text[at..start]);
        out.push_str(VALUE_WORD);
        at = start + VALUE_START.len() + digits;
    }
    out.push_str(&text[at..]);
    out
}

/// `text` on one line (the ends of its lines become ` | `, runs of blanks become one) and at most `most` characters
/// long (a longer text ends in `...`). Cut AFTER the hiding, so that no part of a hidden text is left at the cut.
#[must_use]
pub fn one_line(text: &str, most: usize) -> String {
    let joined = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" | ");
    let joined = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= most {
        return joined;
    }
    let mut cut: String = joined.chars().take(most).collect();
    cut.push_str("...");
    cut
}

/// The last `most` characters of `text` (a shorter text is returned as it is; a longer one starts with `...`). For a
/// log, whose end is what the failure is about.
#[must_use]
pub fn tail(text: &str, most: usize) -> String {
    let count = text.chars().count();
    if count <= most {
        return text.to_string();
    }
    let kept: String = text.chars().skip(count - most).collect();
    format!("...{kept}")
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn a_key_or_a_token_of_the_entrance_is_never_said() {
        let digits = "0123456789abcdef".repeat(4);
        for kind in ["", "at_", "rt_", "ac_"] {
            let said = Hide::new().text(&format!("answered tnw_{kind}{digits} and TNW_{kind}{digits}."));
            assert_eq!(said, "answered <key> and <key>.", "{kind}");
        }
        // What only starts like one stays: a name, a short run of digits.
        let plain = "tnw_tools tnw_at_12 xtnw";
        assert_eq!(Hide::new().text(plain), plain);
    }

    #[test]
    fn the_ticket_of_a_page_or_of_a_file_link_is_never_said() {
        let digits = "0123456789abcdef".repeat(4);
        let page = format!(
            "no page: 303 http://127.0.0.1:1/oauth/wait?ticket={digits} and /file?TICKET={digits}&x=1"
        );
        assert_eq!(
            Hide::new().text(&page),
            "no page: 303 http://127.0.0.1:1/oauth/wait?ticket=<ticket> and /file?TICKET=<ticket>&x=1"
        );
        // Words that only start like one stay.
        let plain = "ticket=none ticket=12";
        assert_eq!(Hide::new().text(plain), plain);
    }
}
