//! Reading a session's screen, the same way everywhere.
//!
//! The screen token always names the whole visible screen, however many
//! lines were asked for, so a token from `look` or `my_turn` can be compared
//! with the screen later (`press`, `say`).
//!
//! The token names the screen as it is, also what an outside caller gets
//! redacted. It is keyed with this computer's screen key
//! ([`Call::screen_key`]), which no caller is given, so that a caller cannot
//! try guesses of the redacted text against it. Whoever makes or compares a
//! token here uses that one key.

use crate::context::Call;
use crate::redact::Redactor;
use tenawa_engine::{Engine, EngineError, EngineExt};
use tenawa_session::{normalize_screen, screen_token};
use tenawa_store::Secret;

/// The bottom lines of a screen and the token of the visible screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenView {
    /// The bottom lines that were asked for. Trailing blank lines and the
    /// trailing whitespace of every line are dropped.
    pub text: String,
    /// The token of the visible screen (16 hex characters).
    pub token: String,
}

/// The last `lines` lines of `text` after dropping trailing blank lines and
/// trailing whitespace.
pub fn bottom_lines(text: &str, lines: usize) -> String {
    let normalized = normalize_screen(text);
    let all: Vec<&str> = normalized.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// [`read_screen`] for a tool call on this computer: for an outside caller
/// the text is redacted before it is cut to its bottom lines, so that a
/// secret that starts above the cut (a private key block) is seen whole.
/// The token is still the one of the screen as it is. `key`: this
/// computer's screen key ([`Call::screen_key`]).
pub async fn read_screen_for(
    call: &Call,
    key: &Secret,
    address: &str,
    lines: u32,
) -> Result<ScreenView, EngineError> {
    read(call.engine(), key, address, lines, call.redactor()).await
}

/// The token of the screen the terminal at `address` shows now, under
/// this computer's screen key.
pub async fn visible_token(engine: &dyn Engine, key: &Secret, address: &str) -> Result<String, EngineError> {
    Ok(token_of(key, &engine.read(address, 0).await?.text))
}

/// The bottom `lines` lines of the terminal at `address`, reaching into its
/// history when the visible screen holds fewer, plus the token of the
/// visible screen under this computer's screen key.
pub async fn read_screen(
    engine: &dyn Engine,
    key: &Secret,
    address: &str,
    lines: u32,
) -> Result<ScreenView, EngineError> {
    read(engine, key, address, lines, None).await
}

/// The token of a screen's text under `key`. The one place the key is
/// taken out of its wrapping.
fn token_of(key: &Secret, screen: &str) -> String {
    screen_token(key.expose().as_bytes(), screen)
}

async fn read(
    engine: &dyn Engine,
    key: &Secret,
    address: &str,
    lines: u32,
    redactor: Option<&Redactor>,
) -> Result<ScreenView, EngineError> {
    let visible = engine.read(address, 0).await?;
    let token = token_of(key, &visible.text);
    let wanted = usize::try_from(lines).unwrap_or(usize::MAX);
    let held = normalize_screen(&visible.text).lines().count();
    let text = if held >= wanted {
        visible.text.clone()
    } else {
        // The engine reads "the screen plus so many lines of history above it".
        let missing = u32::try_from(wanted - held).unwrap_or(u32::MAX);
        engine.read(address, missing).await?.text.clone()
    };
    let text = match redactor {
        Some(redactor) => redactor.redact_str(&text).into_owned(),
        None => text,
    };
    Ok(ScreenView { text: bottom_lines(&text, wanted), token })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tenawa_engine::fake::FakeEngine;

    fn key() -> Secret {
        Secret::new(format!("tnw_{}", "5c".repeat(32)))
    }

    /// The token of a text under [`key`].
    fn screen_token(screen: &str) -> String {
        token_of(&key(), screen)
    }

    #[test]
    fn the_bottom_lines_of_a_text() {
        assert_eq!(bottom_lines("a\nb\nc\nd", 2), "c\nd");
        assert_eq!(bottom_lines("a\nb", 5), "a\nb");
        assert_eq!(bottom_lines("a  \nb\t\n\n  \n", 1), "b", "blank lines at the end are not lines");
        assert_eq!(bottom_lines("a  \nb", 2), "a\nb", "trailing whitespace is dropped");
        assert_eq!(bottom_lines("", 3), "");
    }

    #[tokio::test]
    async fn fewer_lines_than_the_screen_holds_need_one_read_and_keep_the_whole_screens_token() {
        let engine = FakeEngine::new();
        let address = engine.add_terminal(json!({}));
        engine.set_screen(&address, "one\ntwo\nthree\nfour  \n\n");
        let view = read_screen(&engine, &key(), &address, 2).await.unwrap();
        assert_eq!(view.text, "three\nfour");
        assert_eq!(view.token, screen_token("one\ntwo\nthree\nfour"));
        assert_eq!(view.token, visible_token(&engine, &key(), &address).await.unwrap());
        assert_eq!(engine.calls_of("terminal.read")[0], json!({"terminal": address, "lines": 0}));
        assert_eq!(engine.calls_of("terminal.read").len(), 2, "one for the view, one for the token above");
    }

    #[tokio::test]
    async fn more_lines_than_the_screen_holds_are_read_from_the_history() {
        let engine = FakeEngine::new();
        let address = engine.add_terminal(json!({}));
        engine.set_screen(&address, "nine\nten");
        // The engine answers a history read with the history above the screen plus the screen.
        engine.answer_next("terminal.read", json!({"text": "nine\nten", "complete": true, "how": "screen"}));
        engine.answer_next(
            "terminal.read",
            json!({"text": "six\nseven\neight\nnine\nten\n", "complete": true, "how": "history"}),
        );
        let view = read_screen(&engine, &key(), &address, 4).await.unwrap();
        assert_eq!(view.text, "seven\neight\nnine\nten");
        assert_eq!(view.token, screen_token("nine\nten"), "the token is the visible screen's");
        let reads = engine.calls_of("terminal.read");
        assert_eq!(reads.len(), 2);
        assert_eq!(
            reads[1],
            json!({"terminal": address, "lines": 2}),
            "only the missing lines are asked for"
        );
    }

    #[tokio::test]
    async fn an_engine_refusal_is_handed_up() {
        let engine = FakeEngine::new();
        assert!(read_screen(&engine, &key(), "t404", 10).await.unwrap_err().is_not_found());
    }

    /// Two screens that differ only in what an outside caller gets
    /// redacted: the redacted texts are equal, the tokens are not, and no
    /// token is what anybody could compute from a guess without the key.
    #[tokio::test]
    async fn the_token_tells_two_secrets_apart_and_gives_neither_away() {
        let engine = FakeEngine::new();
        let redactor = Redactor::new(&[]).unwrap();
        let mut seen = Vec::new();
        for pin in ["sk-test-1111aaaa2222", "sk-test-3333bbbb4444"] {
            let address = engine.add_terminal(json!({}));
            let screen = format!("deploy key {pin}\nAllow? (y/n)");
            engine.set_screen(&address, &screen);
            let view = read(&engine, &key(), &address, 10, Some(&redactor)).await.unwrap();
            assert_eq!(view.text, "deploy key [redacted]\nAllow? (y/n)");
            // Guessing the secret right is of no use without this computer's key.
            assert_ne!(view.token, tenawa_session::screen_token(b"", &screen));
            let another = Secret::new(format!("tnw_{}", "a7".repeat(32)));
            assert_ne!(view.token, token_of(&another, &screen), "under another key it is another token");
            assert_eq!(view.token, token_of(&key(), &screen), "under this computer's key it is this one");
            seen.push(view.token);
        }
        assert_ne!(seen[0], seen[1]);
    }
}
