//! Comparing and cutting conversation text.
//!
//! Text is compared without case, in one Unicode normalization form (Korean
//! reaches the logs composed and decomposed) and with every run of
//! whitespace counted as one space. What is shown (a snippet, a first
//! prompt) is one line in the composed form, cut to a modest length.

use std::borrow::Cow;
use tenawa_session::nfc;

/// The longest first prompt, in characters (a cut one ends in `…`).
pub const MAX_FIRST_PROMPT_CHARS: usize = 200;

/// The longest snippet, in characters (a cut end is marked with `…`).
pub const MAX_SNIPPET_CHARS: usize = 200;

/// How many characters of a snippet come before the match, at most.
const SNIPPET_LEAD_CHARS: usize = 60;

/// What marks a cut end.
const CUT_MARK: char = '…';

/// Hand `text` over character by character as it is shown: composed, every
/// run of whitespace as one space, none at either end.
fn shown(text: &str, mut each: impl FnMut(char)) {
    let composed = if text.is_ascii() { Cow::Borrowed(text) } else { Cow::Owned(nfc(text)) };
    let (mut any, mut gap) = (false, false);
    for character in composed.chars() {
        if character.is_whitespace() {
            gap = any;
            continue;
        }
        if gap {
            each(' ');
            gap = false;
        }
        any = true;
        each(character);
    }
}

/// `text` as it is compared, written into `folded` (emptied first).
fn fold_into(text: &str, folded: &mut String) {
    folded.clear();
    shown(text, |character| folded.extend(character.to_lowercase()));
}

/// `text` on one line, at most `max` characters; a cut text ends in `…`.
pub(crate) fn cut(text: &str, max: usize) -> String {
    let mut line = String::new();
    let mut count = 0;
    shown(text, |character| {
        if count < max {
            line.push(character);
        }
        count += 1;
    });
    if count > max {
        line.push(CUT_MARK);
    }
    line
}

/// What a search looks for.
pub(crate) struct Needle {
    folded: String,
}

impl Needle {
    /// The needle of `query`; `None` when the query holds nothing to look for.
    pub(crate) fn new(query: &str) -> Option<Needle> {
        let mut folded = String::new();
        fold_into(query, &mut folded);
        (!folded.is_empty()).then_some(Needle { folded })
    }

    /// Whether `text` holds the needle. `scratch` is working space that is
    /// reused from call to call.
    pub(crate) fn is_in(&self, text: &str, scratch: &mut String) -> bool {
        // Folding keeps ASCII as ASCII: a needle with anything else in it
        // cannot be in an all-ASCII text.
        if text.is_ascii() && !self.folded.is_ascii() {
            return false;
        }
        fold_into(text, scratch);
        scratch.contains(&self.folded)
    }

    /// The part of `text` around the first match, on one line: up to
    /// [`MAX_SNIPPET_CHARS`] characters, with `…` at each end that was cut.
    /// `None` when `text` does not hold the needle.
    pub(crate) fn snippet(&self, text: &str) -> Option<String> {
        let mut line: Vec<char> = Vec::new();
        shown(text, |character| line.push(character));
        // The folded line, and where in it each character of the line starts.
        let mut folded = String::new();
        let mut starts = Vec::with_capacity(line.len());
        for character in &line {
            starts.push(folded.len());
            folded.extend(character.to_lowercase());
        }
        let found = folded.find(&self.folded)?;
        let first = starts.partition_point(|start| *start <= found).saturating_sub(1);
        let from = first.saturating_sub(SNIPPET_LEAD_CHARS);
        let to = (from + MAX_SNIPPET_CHARS).min(line.len());
        let mut snippet = String::new();
        if from > 0 {
            snippet.push(CUT_MARK);
        }
        snippet.extend(&line[from..to]);
        if to < line.len() {
            snippet.push(CUT_MARK);
        }
        Some(snippet)
    }
}

/// How the heading opens that Codex puts over the instruction files
/// (`AGENTS.md`) it read.
const INSTRUCTIONS_HEADING: &str = "# AGENTS.md instructions";

/// The tag Codex wraps those files in, under the heading.
const INSTRUCTIONS_OPEN: &str = "<INSTRUCTIONS>";

/// What ends that tag, and with it the text.
const INSTRUCTIONS_CLOSE: &str = "</INSTRUCTIONS>";

/// Whether a text a user record holds was put there by the program, not
/// typed. Two shapes are known:
///
/// - both agents wrap such context in a tag (`<environment_context>`,
///   `<command-name>`, `<system-reminder>`), so a text that opens with a tag
///   AND ends by closing one (`</cwd>`) is taken for inserted. A text that
///   opens with a tag and does not end by closing one is what a person
///   typed (`<div> does not close`, `<T> is the type parameter`). A person
///   who pastes a block that opens with a tag and closes one at its end is
///   still taken for inserted: the shape cannot tell the two apart;
/// - Codex puts the instruction files it read in front of a conversation as
///   a user text of its own that opens with a heading, not a tag (see
///   [`is_instruction_block`]).
pub(crate) fn is_inserted(text: &str) -> bool {
    (opens_with_a_tag(text) && ends_by_closing_a_tag(text)) || is_instruction_block(text)
}

fn opens_with_a_tag(text: &str) -> bool {
    let mut characters = text.trim_start().chars();
    characters.next() == Some('<') && characters.next().is_some_and(|next| next.is_ascii_alphabetic())
}

/// Whether the text, with the whitespace around it taken off, ends with a
/// closing tag: it ends with `>`, before that stands `</` and a name, the
/// name starts with an ASCII letter and holds no whitespace and no `<` or
/// `>`. Nothing else about the name is checked.
fn ends_by_closing_a_tag(text: &str) -> bool {
    let Some(end) = text.trim_end().strip_suffix('>') else { return false };
    let Some((_, name)) = end.rsplit_once("</") else { return false };
    name.chars().next().is_some_and(|first| first.is_ascii_alphabetic())
        && !name.chars().any(|c| c.is_whitespace() || c == '<' || c == '>')
}

/// Whether `text` is nothing but the block of instruction files as Codex
/// writes it (seen with Codex 0.170.0):
///
/// ```text
/// # AGENTS.md instructions
///
/// <INSTRUCTIONS>
/// (the files)
/// </INSTRUCTIONS>
/// ```
///
/// All three parts are asked for, because a person may well open a prompt
/// with a heading, quote that tag, or go on after such a block: the first
/// line that is not blank opens with the heading, the next one is the tag,
/// and the text ends where the tag is closed. The heading line is judged by
/// how it opens: only the bare heading was seen, and what makes the block is
/// the tag under it.
fn is_instruction_block(text: &str) -> bool {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines.next().is_some_and(|line| line.starts_with(INSTRUCTIONS_HEADING))
        && lines.next() == Some(INSTRUCTIONS_OPEN)
        && text.trim_end().ends_with(INSTRUCTIONS_CLOSE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(query: &str, text: &str) -> bool {
        Needle::new(query).is_some_and(|needle| needle.is_in(text, &mut String::new()))
    }

    #[test]
    fn comparing_ignores_case_form_and_the_kind_of_whitespace() {
        assert!(found("LOGIN bug", "the login\n\tBug again"));
        assert!(found("\u{1112}\u{1161}\u{11AB}", "\u{D55C}글"), "decomposed query, composed text");
        assert!(found("\u{D55C}", "\u{1112}\u{1161}\u{11AB}글"), "composed query, decomposed text");
        assert!(!found("\u{D55C}", "only ascii here"));
        assert!(!found("bug", "bu g"));
        assert!(Needle::new("").is_none() && Needle::new(" \n\t").is_none());
    }

    #[test]
    fn a_snippet_is_where_the_match_is_even_when_folding_changes_lengths() {
        // "İ" lowers to two characters: positions before and after differ.
        let needle = Needle::new("needle").unwrap();
        let text = format!("{} NEEDLE end", "İ".repeat(100));
        let snippet = needle.snippet(&text).unwrap();
        assert!(snippet.starts_with('…') && snippet.ends_with("NEEDLE end"), "{snippet}");
        assert_eq!(snippet.chars().count(), 1 + SNIPPET_LEAD_CHARS + "NEEDLE end".len());
        assert_eq!(needle.snippet("nothing here"), None);
        assert_eq!(needle.snippet("needle"), Some("needle".to_string()));
    }

    #[test]
    fn cutting_counts_characters_and_marks_the_cut() {
        assert_eq!(cut("  one\n two  ", 20), "one two");
        assert_eq!(cut("가나다라마", 5), "가나다라마");
        assert_eq!(cut("가나다라마바", 5), "가나다라마…");
        assert_eq!(cut("", 5), "");
    }

    #[test]
    fn a_text_that_opens_with_a_tag_was_inserted() {
        assert!(is_inserted("  \n<command-name>/x</command-name>"));
        assert!(!is_inserted("< 5 is the limit"));
        assert!(!is_inserted("<3"));
        assert!(!is_inserted("Fix <div> please"));
        assert!(!is_inserted(""));
    }

    #[test]
    fn a_text_that_opens_with_a_tag_and_does_not_end_by_closing_one_is_what_a_person_typed() {
        for typed in
            ["<div> 가 안 닫혀요", "<T> is the type parameter", "<environment_context>x", "<a>x</a> and more"]
        {
            assert!(!is_inserted(typed), "{typed:?}");
        }
    }

    #[test]
    fn after_the_less_than_sign_of_an_opening_tag_stands_a_letter() {
        assert!(opens_with_a_tag("<div>"));
        assert!(!opens_with_a_tag("<3"));
        assert!(!opens_with_a_tag("< 5 is the limit"));
    }

    #[test]
    fn what_closes_a_tag_is_a_slash_a_name_that_starts_with_a_letter_and_a_greater_than_sign() {
        for closed in ["</cwd>", "x </cwd>\n\t", "</command-name>", "</A_b.c:d9>", "</a-1.b:c_d>"] {
            assert!(ends_by_closing_a_tag(closed), "{closed:?}");
        }
        for open in [
            "", "</>", "</3>", "</a b>", "</a\tb>", "</a<b>", "</a>>", "a>", "<a>", "x </cwd", "</cwd> x",
            "<b>x<c>",
        ] {
            assert!(!ends_by_closing_a_tag(open), "{open:?}");
        }
    }

    #[test]
    fn a_heading_a_person_typed_is_not_the_block_codex_inserts() {
        for typed in [
            "# Plan\n\nRewrite the uploader",
            "## Notes\n<br>\nKeep the old name",
            // The heading, but no block under it.
            "# AGENTS.md instructions\n\nMove what stands between <INSTRUCTIONS> and </INSTRUCTIONS>",
            // The block, but under no heading.
            "Shorten this:\n<INSTRUCTIONS>\nBe brief.\n</INSTRUCTIONS>",
            // Heading and block, and then the person goes on.
            "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nBe brief.\n</INSTRUCTIONS>\n\nNow count the pelicans",
        ] {
            assert!(!is_inserted(typed), "{typed:?}");
        }
    }
}
