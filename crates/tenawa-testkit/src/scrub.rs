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
//! Pure text: tested on every system (the Windows tests that use it run on the GitHub runner only).

use std::path::Path;

/// What stands in the place of the value that names a pipe.
const VALUE_WORD: &str = "<value>";
/// The start of that value (the digits that follow it are hexadecimal).
const VALUE_START: &str = "tnw_pipe_";
/// A name shorter than this is not hidden: it would hide every place it is a part of a word.
const SHORTEST_NAME: usize = 3;

/// What is to be hidden, and the word that stands in its place.
#[derive(Debug, Clone, Default)]
pub struct Hide {
    items: Vec<(String, &'static str)>,
}

impl Hide {
    /// Nothing hidden yet (the value that names a pipe is always hidden).
    #[must_use]
    pub fn new() -> Hide {
        Hide::default()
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
        out
    }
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
