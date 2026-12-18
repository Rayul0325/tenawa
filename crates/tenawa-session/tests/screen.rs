//! The screen token.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use tenawa_session::normalize_screen;

const SCREEN: &str = "$ cargo test\n\n  running 3 tests\nok";

/// A key as a computer keeps one: the prefix of tenawa's keys and 64 hex digits.
const KEY: &[u8] = b"tnw_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// The token of `screen` on the computer that holds [`KEY`].
fn screen_token(screen: &str) -> String {
    tenawa_session::screen_token(KEY, screen)
}

#[test]
fn the_token_is_16_lowercase_hex_characters() {
    for screen in ["", SCREEN, "한글 화면\n"] {
        let token = screen_token(screen);
        assert_eq!(token.len(), 16, "{token}");
        assert!(token.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')), "{token}");
    }
}

#[test]
fn the_same_screen_gives_the_same_token() {
    let again = ["$ cargo test", "", "  running 3 tests", "ok"].join("\n");
    assert_eq!(screen_token(SCREEN), screen_token(&again));
}

#[test]
fn one_different_character_gives_a_different_token() {
    assert_ne!(screen_token(SCREEN), screen_token(&SCREEN.replace("3 tests", "4 tests")));
    assert_ne!(screen_token("Allow? (y/n)"), screen_token("Allow? (Y/n)"));
}

#[test]
fn the_token_is_the_start_of_the_keyed_hash_of_the_normalized_text() {
    // Pinned (the first 8 bytes of HMAC-SHA-256 under the key): a token
    // handed out before a restart must still compare equal after it.
    assert_eq!(screen_token("hello"), "71ac7619a704f6b0");
    assert_eq!(screen_token("hello  \n\n"), "71ac7619a704f6b0");
}

/// A caller who sees a redacted screen knows all of it but the redacted
/// characters. Were the token a plain hash of the screen, it could try
/// candidates for them until the token fits.
#[test]
fn the_token_cannot_be_computed_without_the_key() {
    // Not the plain SHA-256 of the text, which anybody can compute ...
    assert_ne!(screen_token("hello"), "2cf24dba5fb0a30e");
    // ... and not what another computer, or a caller guessing a key, gets.
    let other: &[u8] = b"tnw_fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    assert_ne!(screen_token("hello"), tenawa_session::screen_token(other, "hello"));
    assert_ne!(screen_token("hello"), tenawa_session::screen_token(b"", "hello"));
    assert_ne!(screen_token(SCREEN), tenawa_session::screen_token(other, SCREEN));
}

#[test]
fn whitespace_at_line_ends_is_ignored() {
    assert_eq!(normalize_screen("a  \nb\t\nc \u{a0}"), "a\nb\nc");
    assert_eq!(screen_token("a  \nb\t\nc "), screen_token("a\nb\nc"));
}

#[test]
fn line_ending_style_is_ignored() {
    assert_eq!(normalize_screen("a\r\nb\r\n"), "a\nb");
    assert_eq!(screen_token("a\r\nb"), screen_token("a\nb"));
}

#[test]
fn trailing_blank_lines_are_ignored() {
    assert_eq!(normalize_screen("a\nb\n\n   \n\n"), "a\nb");
    assert_eq!(screen_token("a\nb\n\n   \n\n"), screen_token("a\nb"));
    assert_eq!(screen_token("a\nb\n"), screen_token("a\nb"));
}

#[test]
fn an_empty_and_an_all_blank_screen_are_the_same_screen() {
    assert_eq!(normalize_screen(" \n\n  \n"), "");
    assert_eq!(screen_token(" \n\n  \n"), screen_token(""));
}

#[test]
fn blank_lines_inside_and_before_the_text_count() {
    assert_eq!(normalize_screen("\n\na\n\n\nb"), "\n\na\n\n\nb");
    assert_ne!(screen_token("a\n\nb"), screen_token("a\nb"));
    assert_ne!(screen_token("\na"), screen_token("a"));
}

#[test]
fn whitespace_before_and_inside_a_line_counts() {
    assert_eq!(normalize_screen("  a  b"), "  a  b");
    assert_ne!(screen_token("  a"), screen_token("a"));
    assert_ne!(screen_token("a  b"), screen_token("a b"));
}
