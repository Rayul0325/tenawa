//! `press`: keys into a session whose screen is still the one the caller saw.
//!
//! # Which keys
//!
//! A key the caller asks for is pressed as that key or not at all; it is
//! never pressed as another one. The engine reads a key name without regard
//! to the case of its letters (`B` is its key `b`) and has no key for a
//! character that a keyboard types with shift and another key (`?`, `:`,
//! `!`), nor for letters outside a-z. So, of the one-character keys:
//!
//! - a small letter, a digit and the characters of [`PLAIN_KEYS`] are passed
//!   on as they are: the engine types exactly them;
//! - a capital letter is asked for as shift and its small letter
//!   (`shift+b`), which the program receives as the capital;
//! - every other character is refused with `invalid_input` before anything
//!   is asked of the engine. Text is what `say` sends.
//!
//! This is what the engine tenawa is tested against does; a test presses
//! every one of these keys into a real program and compares what arrives.

use super::line::Lines;
use super::say::MAX_TOKEN_CHARS;
use super::{Entered, LINE_TIME_LIMIT, enter, refusal, screen_must_be, sent, session_input};
use crate::input::invalid;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Tool};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ToolError, ToolResult};
use tenawa_engine::EngineExt;

/// The key names `press` knows, besides one-character keys. The engine
/// spells them the same way.
const NAMED_KEYS: [&str; 12] = [
    "enter",
    "esc",
    "up",
    "down",
    "left",
    "right",
    "tab",
    "shift+tab",
    "space",
    "backspace",
    "ctrl+c",
    "ctrl+u",
];
/// The characters, besides small letters and digits, that the engine has a
/// key for and types as they are.
const PLAIN_KEYS: &str = "`-=[]\\;',./";
/// The most keys one call may press.
const MAX_KEYS: usize = 20;
/// The most characters a key name may have.
const MAX_KEY_CHARS: usize = 16;

pub(super) struct Press {
    pub(super) lines: Arc<Lines>,
}

/// Why a key name is refused.
enum NoKey {
    /// One character that no single key types.
    NoSingleKey,
    /// Any other name outside the list.
    Unknown,
}

/// The engine's name for the key the caller asked for.
fn engine_key(name: &str) -> Result<String, NoKey> {
    if NAMED_KEYS.contains(&name) {
        return Ok(name.to_string());
    }
    let mut characters = name.chars();
    let (Some(character), None) = (characters.next(), characters.next()) else {
        return Err(NoKey::Unknown);
    };
    if character.is_ascii_lowercase() || character.is_ascii_digit() || PLAIN_KEYS.contains(character) {
        Ok(name.to_string())
    } else if character.is_ascii_uppercase() {
        // The engine would press the small letter for the bare capital.
        Ok(format!("shift+{}", character.to_ascii_lowercase()))
    } else if character.is_whitespace() || character.is_control() {
        // These have names: space, tab, enter, esc.
        Err(NoKey::Unknown)
    } else {
        Err(NoKey::NoSingleKey)
    }
}

/// `invalid_input` for a key name `press` does not take.
fn no_such_key(name: &str, why: &NoKey) -> ToolError {
    let named = NAMED_KEYS.join(", ");
    invalid(match why {
        NoKey::NoSingleKey => format!(
            "`keys`: no single key types \"{name}\", so `press` cannot press it. Its keys are {named}, a letter, a digit, or one of {PLAIN_KEYS}. Text is sent with `say`."
        ),
        NoKey::Unknown => format!(
            "`keys`: \"{}\" is not a key `press` knows. Its keys are {named}, a letter, a digit, or one of {PLAIN_KEYS}.",
            name.escape_default()
        ),
    })
}

impl Tool for Press {
    fn name(&self) -> &'static str {
        "press"
    }

    fn about(&self) -> &'static str {
        "Press keys in a session, in the given order: enter, esc, up, down, left, right, tab, shift+tab, space, backspace, ctrl+c, ctrl+u, or a one-character key (a letter, a digit, or one of ` - = [ ] \\ ; ' , . /). A capital letter is pressed as that capital. A character no single key types (such as ? or :) is refused: send text with `say`. `screen_token` is required: when the screen is no longer the one you saw, no key is pressed (screen_changed brings the screen as it is now)."
    }

    fn input(&self) -> InputSpec {
        session_input()
            .required(
                "keys",
                Kind::Texts { min: 1, max: MAX_KEYS, max_chars: MAX_KEY_CHARS },
                "The keys, pressed in this order: enter, esc, up, down, left, right, tab, shift+tab, space, backspace, ctrl+c, ctrl+u, or one character (a letter, a digit, or one of ` - = [ ] \\ ; ' , . /).",
            )
            .required(
                "screen_token",
                Kind::text(MAX_TOKEN_CHARS),
                "The token of the screen you saw (from `look` or `my_turn`).",
            )
    }

    fn time_limit(&self) -> Duration {
        LINE_TIME_LIMIT
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            // A name outside the list is refused before anything is asked.
            let mut keys = Vec::new();
            for name in input.texts("keys").unwrap_or_default() {
                keys.push(engine_key(name).map_err(|why| no_such_key(name, &why))?);
            }
            let seen = input.required_text("screen_token")?;

            let own = match enter(&self.lines, call, &input).await? {
                Entered::Elsewhere(answer) => return Ok(answer),
                Entered::Here(own) => own,
            };
            // The screen is read right before pressing; on another screen no key is pressed.
            screen_must_be(call, &own.id, seen).await?;
            call.engine().keys(&own.id, &keys).await.map_err(|error| refusal(&error, &own.id))?;
            Ok(Value::Object(sent(call, &own.id, own.turn).await))
        })
    }
}
