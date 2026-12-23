//! Running a short program on this computer through the engine
//! (`machine.exec`): an argument vector in, the exit code and the output
//! back. No shell is involved.

use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::Engine;

/// Added to the program's own time so that the engine answers before tenawa
/// stops waiting.
const ANSWER_MARGIN: Duration = Duration::from_secs(5);

/// What a program that ran left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ran {
    /// Its exit code; `None` when a signal ended it.
    pub(crate) code: Option<i64>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Ran {
    /// It ended with exit code 0.
    pub(crate) fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// The last thing it said: the last line of its error output, or of its
    /// output when it wrote no errors.
    pub(crate) fn said(&self) -> &str {
        last_line(&self.stderr).or_else(|| last_line(&self.stdout)).unwrap_or("it said nothing")
    }
}

/// The last line of `text` that holds anything.
fn last_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).rfind(|line| !line.is_empty())
}

/// Run `argv` in `folder` and wait for it, at most `limit`.
///
/// Errors: what the engine refuses (a program or a folder that is not
/// there) as the engine says it; `timeout` when the program was ended for
/// taking longer than `limit`.
pub(crate) async fn ran(
    engine: &dyn Engine,
    argv: &[&str],
    folder: &Path,
    limit: Duration,
) -> ToolResult<Ran> {
    let params = json!({
        "argv": argv,
        "cwd": folder.display().to_string(),
        "timeout": limit.as_secs_f64(),
    });
    let answer = engine.call("machine.exec", params, Some(limit + ANSWER_MARGIN)).await?;
    // The program's file name: a full path may name a folder of the account.
    let program = argv.first().copied().unwrap_or_default();
    let program = program.rsplit(['/', '\\']).next().unwrap_or(program);
    if answer.get("timed_out").and_then(Value::as_bool) == Some(true) {
        return Err(ToolError::new(
            ErrorCode::Timeout,
            format!("`{program}` did not finish within {} s and was ended.", limit.as_secs_f64()),
        ));
    }
    let text = |key: &str| {
        answer
            .get(key)
            .and_then(Value::as_str)
            .and_then(decoded)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    };
    match (text("stdout"), text("stderr")) {
        (Some(stdout), Some(stderr)) => {
            Ok(Ran { code: answer.get("code").and_then(Value::as_i64), stdout, stderr })
        }
        _ => Err(ToolError::new(
            ErrorCode::EngineError,
            format!("The engine's answer about running `{program}` could not be read."),
        )
        .with_engine_kind(Some(super::words::ENGINE_ANSWER_UNREADABLE))),
    }
}

/// The bytes of standard base64 text (with or without padding).
fn decoded(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim_end_matches('=').as_bytes();
    if digits.len() % 4 == 1 {
        return None;
    }
    let mut bytes = Vec::with_capacity(digits.len() / 4 * 3 + 2);
    for group in digits.chunks(4) {
        let mut bits: u32 = 0;
        for digit in group {
            let value = match digit {
                b'A'..=b'Z' => digit - b'A',
                b'a'..=b'z' => digit - b'a' + 26,
                b'0'..=b'9' => digit - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            bits = (bits << 6) | u32::from(value);
        }
        // 2, 3 or 4 digits carry 1, 2 or 3 bytes.
        bits <<= 6 * (4 - group.len());
        let whole = bits.to_be_bytes();
        bytes.extend_from_slice(&whole[1..group.len()]);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_engine::fake::FakeEngine;

    #[test]
    fn base64_text_is_read_back() {
        let cases = [
            ("", ""),
            ("Zg==", "f"),
            ("Zm8=", "fo"),
            ("Zm9v", "foo"),
            ("Zm9vYg==", "foob"),
            ("Zm9vYmE=", "fooba"),
            ("Zm9vYmFy", "foobar"),
            ("Zm9vYg", "foob"),
            ("b3V0Ci90bXAvaG9tZQo=", "out\n/tmp/home\n"),
        ];
        for (encoded, plain) in cases {
            assert_eq!(decoded(encoded).as_deref(), Some(plain.as_bytes()), "{encoded}");
        }
        assert_eq!(decoded("/+8="), Some(vec![0xff, 0xef]));
        for broken in ["Z", "Zm9vY", "Zm9v!A==", "한글"] {
            assert_eq!(decoded(broken), None, "{broken}");
        }
    }

    #[test]
    fn the_last_thing_a_program_said() {
        let ran =
            |stdout: &str, stderr: &str| Ran { code: Some(1), stdout: stdout.into(), stderr: stderr.into() };
        assert_eq!(ran("out\n", "warning: a\nfatal: b\n\n").said(), "fatal: b");
        assert_eq!(ran("one\ntwo\n", "").said(), "two");
        assert_eq!(ran("", " \n").said(), "it said nothing");
        assert!(!ran("", "").ok());
        assert!(Ran { code: Some(0), stdout: String::new(), stderr: String::new() }.ok());
        assert!(!Ran { code: None, stdout: String::new(), stderr: String::new() }.ok());
    }

    #[tokio::test]
    async fn the_program_goes_to_the_engine_as_an_argument_vector() {
        let engine = FakeEngine::new();
        engine.answer_next(
            "machine.exec",
            json!({"code": 3, "ms": 4, "signal": null, "stdout": "b3V0Cg==", "stderr": "ZXJyCg==",
                "timed_out": false, "truncated": false}),
        );
        let ran_ = ran(&engine, &["git", "status", "a b;c"], Path::new("/w/repo"), Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(ran_, Ran { code: Some(3), stdout: "out\n".into(), stderr: "err\n".into() });
        assert_eq!(
            engine.calls_of("machine.exec"),
            [json!({"argv": ["git", "status", "a b;c"], "cwd": "/w/repo", "timeout": 10.0})]
        );
    }

    #[tokio::test]
    async fn a_program_that_ran_out_of_time_or_an_unreadable_answer_is_an_error() {
        let engine = FakeEngine::new();
        engine.answer_next(
            "machine.exec",
            json!({"code": null, "signal": 15, "stdout": "", "stderr": "", "timed_out": true}),
        );
        let error = ran(&engine, &["git", "x"], Path::new("/w"), Duration::from_secs(10)).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Timeout);
        assert!(error.message.contains("`git`"), "{error}");

        engine.answer_next("machine.exec", json!({"code": 0, "stdout": "!!", "stderr": ""}));
        let error = ran(&engine, &["git", "x"], Path::new("/w"), Duration::from_secs(10)).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::EngineError);
        assert_eq!(error.engine_kind(), Some("engine_answer_unreadable"));

        // What the engine refuses is passed on in its words.
        let error = ran(&engine, &["git", "x"], Path::new("/w"), Duration::from_secs(10)).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::EngineError);
        assert!(error.message.contains("machine.exec"), "{error}");
    }
}
