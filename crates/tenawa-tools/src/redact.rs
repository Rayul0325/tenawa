//! Redaction: text that looks like a secret is replaced by `[redacted]` in
//! everything that leaves the computer (results of outside callers, webhook
//! bodies). Inside callers get their results unredacted.
//!
//! This module is pure: no I/O, no clock, no state beyond the compiled
//! patterns.
//!
//! The patterns look at the shape of text only. They can miss a secret that
//! has none of these shapes, and they can replace text that merely looks like
//! one (`tokens: 1200` loses its number). The built-in list is
//! [`BUILTIN_PATTERNS`], in one place; the setting `redaction.extra_patterns`
//! adds to it and never replaces it.
//!
//! # The built-in patterns
//!
//! - a word that starts with a widely used key prefix ([`KEY_PREFIXES`]);
//!   the prefix must start the word and its case matters;
//! - a key or token tenawa itself issued: a word that starts with the
//!   store's own prefix ([`OWN_KEY_PREFIX`]);
//! - the word after `Bearer ` and the value of an `Authorization:` line;
//! - the value of `name=value` or `name: value` when the name holds one of
//!   [`SECRET_NAME_WORDS`] (`API_KEY=...`, `password: ...`); a name is made
//!   of letters, digits and `_`. A quoted value is replaced between its
//!   quotes; a value with only an opening quote to the end of its line; an
//!   unquoted value to the next whitespace or the end of its line;
//! - a private key block from `-----BEGIN ... PRIVATE KEY-----` to its END
//!   line. When the END line is not in the text: to the end of the text.
//!   When the BEGIN line is not in the text (it scrolled away, or the text
//!   was cut): from the first of the key lines that stand directly above
//!   the END line;
//! - the password of `user:password@` inside an address.
//!
//! Except for the key prefixes, case is ignored.
//!
//! # Pattern syntax
//!
//! A pattern is a regular expression in the syntax of the `regex` crate. The
//! whole match is replaced, unless the pattern has a group named `secret`:
//! then only that group is (`user:(?P<secret>\w+)@`).
//!
//! # What is looked at
//!
//! Text, and in a JSON value every string inside it, at any depth. A string
//! that stands directly under an object key whose name holds one of
//! [`SECRET_NAME_WORDS`] (`{"env": {"GITHUB_TOKEN": "..."}}`) is replaced
//! whole, whatever it looks like. The only exceptions are the fields of
//! tenawa's own results listed in [`OWN_FIELDS`]. Numbers, flags and `null`
//! are left alone, and so are the keys themselves.
//!
//! Always redact the JSON value, never its serialized text: in serialized
//! text a key such as `screen_token` would itself look like a secret's name.
//! Where a text is cut to its last lines, redact it before cutting: a block
//! that starts above the cut is then still seen whole.
//!
//! # Known misses
//!
//! The shapes above are all that is found. Among what gets through:
//!
//! - a secret that stands alone, with no name, prefix or address around it
//!   (a password typed on its own line, a bare hex or base64 string, a JWT);
//! - a key with a prefix that is not in [`KEY_PREFIXES`];
//! - a name without one of the words (`pwd=`, `passphrase:`, `auth=`), and a
//!   value that does not follow `=` or `:` directly (`--password hunter2`,
//!   `password is hunter2`, a value on the next line);
//! - the rest of an unquoted value that holds spaces (`password: correct
//!   horse` loses only `correct`), and the rest of a quoted value that runs
//!   over several lines;
//! - the lines of a private key when neither its BEGIN line nor its END line
//!   is in the text, and key lines above a cut-off BEGIN that are separated
//!   from the END line by anything that is not a key line;
//! - an END line that does not start its line;
//! - a password in an address that itself holds `/` or `@`;
//! - anything encoded or transformed (base64 output of a program, a secret
//!   split by the terminal's line wrapping);
//! - a list or an object under a secret-looking JSON key (only a string
//!   directly under it is replaced), and a secret inside a JSON key.
//!
//! And it replaces text that is no secret: `tokens: 1200`, the `key=value`
//! in a sentence, a word that happens to start with `sk-`, the single-word
//! lines directly above the END line of a key, a string under a JSON key
//! such as `key` or `tokens` in what another program returned.

use regex::{Captures, Regex};
use serde_json::{Map, Value};
use std::borrow::Cow;
use tenawa_core::ToolError;

/// What a secret is replaced with.
pub const REDACTED: &str = "[redacted]";

/// The name of the group that marks the secret inside a pattern.
pub const SECRET_GROUP: &str = "secret";

/// The fields of tenawa's own results whose name looks like a secret's name
/// and whose value is none. They are the only exceptions to the rule that a
/// string under such a key is redacted.
pub const OWN_FIELDS: [&str; 1] = ["screen_token"];

/// Whether a string stored under the object key `key` is taken for a secret.
pub fn names_a_secret(key: &str) -> bool {
    let name = key.to_lowercase();
    !OWN_FIELDS.contains(&key) && SECRET_NAME_WORDS.iter().any(|word| name.contains(&word.to_lowercase()))
}

/// One built-in pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pattern {
    /// What it finds, for people.
    pub about: &'static str,
    /// The regular expression (see the module documentation).
    pub regex: &'static str,
}

/// The key prefixes of the first built-in pattern.
pub const KEY_PREFIXES: [&str; 11] =
    ["sk-", "ghp_", "gho_", "ghs_", "github_pat_", "xoxb-", "xoxp-", "xoxa-", "AKIA", "crsr_", "glpat-"];

/// The prefix of every key and token tenawa itself issues (connection keys,
/// access and refresh tokens, authorization codes). It is the store's own
/// constant: what the store mints, this list knows.
pub const OWN_KEY_PREFIX: &str = tenawa_store::KEY_PREFIX;

/// The words that make a name a secret's name (compared without case).
pub const SECRET_NAME_WORDS: [&str; 5] = ["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD"];

/// The built-in patterns, in the order they are applied. This is the one
/// place that lists them; the key prefixes and the name words they are built
/// from are [`KEY_PREFIXES`], [`OWN_KEY_PREFIX`] and [`SECRET_NAME_WORDS`].
pub const BUILTIN_PATTERNS: [Pattern; 12] = [
    Pattern {
        about: "a private key block, from its BEGIN line to its END line (or to the end of the text when the END line is cut off)",
        regex: r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY[A-Z0-9 ]*-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY[A-Z0-9 ]*-----|\z)",
    },
    Pattern {
        about: "the end of a private key block whose BEGIN line is not in the text: the key lines directly above the END line, and the END line",
        regex: r"(?m)(?:^[ \t]*[A-Za-z0-9+/=]+[ \t]*\r?\n)*^[ \t]*-----END [A-Z0-9 ]*PRIVATE KEY[A-Z0-9 ]*-----",
    },
    Pattern {
        about: "the value of an `Authorization:` line",
        regex: r#"(?i)authorization["']?[ \t]*:[ \t]*(?P<secret>[^\r\n]+)"#,
    },
    Pattern {
        about: "the word after `Bearer `",
        regex: r#"(?i)(?-u:\b)bearer[ \t]+(?P<secret>[^\s"'<>,;]+)"#,
    },
    Pattern {
        about: "a word that starts with a widely used key prefix",
        regex: r"(?-u:\b)(?:{KEY_PREFIXES})[A-Za-z0-9_\-]+",
    },
    Pattern {
        about: "a key or token tenawa itself issued",
        regex: r"(?-u:\b){OWN_KEY_PREFIX}[A-Za-z0-9_\-]+",
    },
    Pattern {
        about: "the double-quoted value of `name=value` or `name: value` when the name holds a secret word",
        regex: r#"(?i)[A-Za-z0-9_]*(?:{SECRET_NAME_WORDS})[A-Za-z0-9_]*["']?[ \t]*[=:][ \t]*"(?P<secret>[^"\r\n]+)""#,
    },
    Pattern {
        about: "the single-quoted value of `name=value` or `name: value` when the name holds a secret word",
        regex: r#"(?i)[A-Za-z0-9_]*(?:{SECRET_NAME_WORDS})[A-Za-z0-9_]*["']?[ \t]*[=:][ \t]*'(?P<secret>[^'\r\n]+)'"#,
    },
    Pattern {
        about: "the value of `name=value` or `name: value` that has only an opening double quote, to the end of its line",
        regex: r#"(?im)[A-Za-z0-9_]*(?:{SECRET_NAME_WORDS})[A-Za-z0-9_]*["']?[ \t]*[=:][ \t]*"(?P<secret>[^"\r\n]+)\r?$"#,
    },
    Pattern {
        about: "the value of `name=value` or `name: value` that has only an opening single quote, to the end of its line",
        regex: r#"(?im)[A-Za-z0-9_]*(?:{SECRET_NAME_WORDS})[A-Za-z0-9_]*["']?[ \t]*[=:][ \t]*'(?P<secret>[^'\r\n]+)\r?$"#,
    },
    Pattern {
        about: "the unquoted value of `name=value` or `name: value` when the name holds a secret word, to the next whitespace",
        regex: r#"(?i)[A-Za-z0-9_]*(?:{SECRET_NAME_WORDS})[A-Za-z0-9_]*["']?[ \t]*[=:][ \t]*(?P<secret>[^\s"'=:]\S*)"#,
    },
    Pattern {
        about: "the password in `user:password@` inside an address",
        regex: r"://[^\s/:@]*:(?P<secret>[^\s/@]+)@",
    },
];

/// Why a set of patterns cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RedactionError {
    /// One of `redaction.extra_patterns` is not a valid pattern.
    #[error("redaction pattern {number} of the settings is not a valid pattern: {problem}")]
    BadExtraPattern {
        /// Its position in the setting, counted from 1.
        number: usize,
        problem: String,
    },
    /// A built-in pattern does not compile. Cannot happen in a released
    /// build: a test compiles them all.
    #[error("built-in redaction pattern {number} is broken: {problem}")]
    BadBuiltinPattern { number: usize, problem: String },
}

/// The compiled patterns: the built-in ones plus the extra ones.
#[derive(Debug, Clone)]
pub struct Redactor {
    patterns: Vec<Regex>,
}

impl Redactor {
    /// The built-in patterns only.
    pub fn builtin() -> Result<Redactor, RedactionError> {
        Redactor::new(&[])
    }

    /// The built-in patterns plus `extra` (the setting
    /// `redaction.extra_patterns`).
    pub fn new(extra: &[String]) -> Result<Redactor, RedactionError> {
        let mut patterns = Vec::with_capacity(BUILTIN_PATTERNS.len() + extra.len());
        for (index, pattern) in BUILTIN_PATTERNS.iter().enumerate() {
            let compiled = Regex::new(&expand(pattern.regex)).map_err(|error| {
                RedactionError::BadBuiltinPattern { number: index + 1, problem: problem_of(&error) }
            })?;
            patterns.push(compiled);
        }
        for (index, pattern) in extra.iter().enumerate() {
            let compiled = Regex::new(pattern).map_err(|error| RedactionError::BadExtraPattern {
                number: index + 1,
                problem: problem_of(&error),
            })?;
            patterns.push(compiled);
        }
        Ok(Redactor { patterns })
    }

    /// `text` with everything that matches a pattern replaced by
    /// [`REDACTED`]. Borrowed when nothing matched.
    pub fn redact_str<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut text = Cow::Borrowed(text);
        for pattern in &self.patterns {
            if let Cow::Owned(changed) = pattern.replace_all(&text, replace_secret) {
                text = Cow::Owned(changed);
            }
        }
        text
    }

    /// Redact every string inside `value`, at any depth, and replace whole a
    /// string that stands under a secret-looking key ([`names_a_secret`]).
    /// Keys, numbers and flags are left alone.
    pub fn redact_json(&self, value: &mut Value) {
        match value {
            Value::String(text) => {
                if let Cow::Owned(changed) = self.redact_str(text) {
                    *text = changed;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.redact_json(item)),
            Value::Object(fields) => self.redact_fields(fields),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    /// A tool error with its message and every string of its extra fields
    /// redacted. The code is kept.
    pub fn redact_error(&self, error: &ToolError) -> ToolError {
        let mut redacted = error.clone();
        redacted.message = self.redact_str(&error.message).into_owned();
        self.redact_fields(&mut redacted.extra);
        redacted
    }

    /// The fields of one JSON object.
    fn redact_fields(&self, fields: &mut Map<String, Value>) {
        for (key, field) in fields.iter_mut() {
            match field {
                Value::String(text) if names_a_secret(key) => *text = REDACTED.to_string(),
                _ => self.redact_json(field),
            }
        }
    }
}

/// A built-in pattern with its lists filled in.
fn expand(pattern: &str) -> String {
    let alternatives =
        |words: &[&str]| words.iter().map(|word| regex::escape(word)).collect::<Vec<_>>().join("|");
    pattern
        .replace("{KEY_PREFIXES}", &alternatives(&KEY_PREFIXES))
        .replace("{OWN_KEY_PREFIX}", &regex::escape(OWN_KEY_PREFIX))
        .replace("{SECRET_NAME_WORDS}", &alternatives(&SECRET_NAME_WORDS))
}

/// The one line of a pattern error that says what is wrong.
fn problem_of(error: &regex::Error) -> String {
    let text = error.to_string();
    text.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default().to_string()
}

/// What one match becomes: the group named `secret` is replaced when the
/// pattern has one that took part, else the whole match. A match of nothing
/// stays nothing.
fn replace_secret(captures: &Captures<'_>) -> String {
    let Some(whole) = captures.get(0) else { return String::new() };
    if whole.is_empty() {
        return String::new();
    }
    match captures.name(SECRET_GROUP) {
        Some(secret) => {
            let text = whole.as_str();
            let (start, end) = (secret.start() - whole.start(), secret.end() - whole.start());
            format!("{}{REDACTED}{}", &text[..start], &text[end..])
        }
        None => REDACTED.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tenawa_core::ErrorCode;

    fn redact(text: &str) -> String {
        Redactor::builtin().unwrap().redact_str(text).into_owned()
    }

    #[test]
    fn every_built_in_pattern_compiles() {
        let redactor = Redactor::builtin().unwrap();
        assert_eq!(redactor.patterns.len(), BUILTIN_PATTERNS.len());
    }

    #[test]
    fn a_word_starting_with_a_key_prefix_is_replaced() {
        // The prefixes as the product rule lists them.
        let prefixes = [
            "sk-",
            "ghp_",
            "gho_",
            "ghs_",
            "github_pat_",
            "xoxb-",
            "xoxp-",
            "xoxa-",
            "AKIA",
            "crsr_",
            "glpat-",
        ];
        assert_eq!(KEY_PREFIXES, prefixes);
        for prefix in prefixes {
            let secret = format!("{prefix}Ab3dEf6hIj9kLmNo");
            assert_eq!(redact(&secret), REDACTED, "{prefix}");
            assert_eq!(
                redact(&format!("export X={secret} # set")),
                format!("export X={REDACTED} # set"),
                "{prefix}"
            );
        }
        assert_eq!(redact("sk-proj-a1_B2-c3"), REDACTED, "dashes and underscores belong to the word");
        assert_eq!(redact("키는 sk-abc123 입니다"), format!("키는 {REDACTED} 입니다"));
        assert_eq!(redact("키sk-abc123"), format!("키{REDACTED}"), "a Korean letter does not join the word");
    }

    #[test]
    fn every_key_and_token_tenawa_issues_is_replaced() {
        // The prefix is the store's own, not a second copy of it.
        assert_eq!(OWN_KEY_PREFIX, tenawa_store::KEY_PREFIX);
        let random = "0123456789abcdef".repeat(4);
        // A key, an access token, a refresh token, an authorization code.
        for kind in ["", "at_", "rt_", "ac_"] {
            let secret = format!("{OWN_KEY_PREFIX}{kind}{random}");
            assert_eq!(redact(&secret), REDACTED, "{kind}");
            assert_eq!(
                redact(&format!("issued {secret} today")),
                format!("issued {REDACTED} today"),
                "{kind}"
            );
            assert_eq!(
                redact(&format!("code={secret}&state=x")),
                format!("code={REDACTED}&state=x"),
                "{kind}"
            );
            assert!(!redact(&format!("키{secret}")).contains(&random), "{kind}");
        }
        // The prefix must start the word.
        for plain in ["xtnw_abc", "my_tnw_file", "tnw", "/tmp/tnw-1a2b3c4d/home"] {
            assert_eq!(redact(plain), plain);
        }
    }

    #[test]
    fn a_prefix_in_the_middle_of_a_word_is_not_a_key() {
        for plain in ["task-list", "desk-top 3", "risk-free", "makia42", "my_ghp_token is long"] {
            assert_eq!(redact(plain), plain);
        }
    }

    #[test]
    fn the_word_after_bearer_is_replaced() {
        assert_eq!(redact("Bearer abc.def-ghi_123"), format!("Bearer {REDACTED}"));
        assert_eq!(
            redact("curl -H 'X-Auth: Bearer abc123' https://x"),
            format!("curl -H 'X-Auth: Bearer {REDACTED}' https://x")
        );
        assert_eq!(redact("bearer   abc123 next"), format!("bearer   {REDACTED} next"));
        assert_eq!(redact("the standard-bearer"), "the standard-bearer");
    }

    #[test]
    fn the_value_of_an_authorization_line_is_replaced() {
        assert_eq!(redact("Authorization: Basic dXNlcjpwYXNz"), format!("Authorization: {REDACTED}"));
        assert_eq!(
            redact("GET / HTTP/1.1\nauthorization:Digest abc def\nHost: x"),
            format!("GET / HTTP/1.1\nauthorization:{REDACTED}\nHost: x")
        );
        assert_eq!(redact("Authorization: Bearer abc123"), format!("Authorization: {REDACTED}"));
    }

    #[test]
    fn the_value_of_a_secret_name_is_replaced() {
        // The words as the product rule lists them.
        for word in ["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD"] {
            for name in [
                word.to_string(),
                format!("MY_{word}_2"),
                word.to_lowercase(),
                format!("api{}", word.to_lowercase()),
            ] {
                assert_eq!(redact(&format!("{name}=hunter2")), format!("{name}={REDACTED}"), "{name}=");
                assert_eq!(redact(&format!("{name}: hunter2")), format!("{name}: {REDACTED}"), "{name}:");
                assert_eq!(
                    redact(&format!("export {name}=hunter2 && echo ok")),
                    format!("export {name}={REDACTED} && echo ok"),
                    "{name} in a line"
                );
            }
        }
    }

    #[test]
    fn an_unquoted_value_runs_to_the_next_whitespace_or_the_end_of_the_line() {
        // A password may hold `,` `;` `&` and quotes.
        assert_eq!(redact("PASSWORD=ab,cd;ef&gh"), format!("PASSWORD={REDACTED}"));
        assert_eq!(redact("PASSWORD=ab,cd;ef&gh next"), format!("PASSWORD={REDACTED} next"));
        assert_eq!(redact("secret: p@ss\"w'ord\tx\nline 2"), format!("secret: {REDACTED}\tx\nline 2"));
        assert_eq!(redact("x?access_token=abc&page=2 ok"), format!("x?access_token={REDACTED} ok"));
    }

    #[test]
    fn a_value_with_only_an_opening_quote_is_replaced_to_the_end_of_the_line() {
        assert_eq!(
            redact("export API_KEY='abc\nnext line"),
            format!("export API_KEY='{REDACTED}\nnext line")
        );
        assert_eq!(redact("DB_PASSWORD=\"abc def"), format!("DB_PASSWORD=\"{REDACTED}"));
        assert_eq!(redact("token: \"it's long, a;b\r\nnext"), format!("token: \"{REDACTED}\r\nnext"));
        assert_eq!(redact("{\"client_secret\": \"abc def"), format!("{{\"client_secret\": \"{REDACTED}"));
        // A value whose quote is closed keeps what follows it on the line.
        assert_eq!(redact("PASSWORD='two words' next"), format!("PASSWORD='{REDACTED}' next"));
        assert_eq!(redact("PASSWORD=\"two words\" # \"note"), format!("PASSWORD=\"{REDACTED}\" # \"note"));
    }

    #[test]
    fn a_quoted_secret_value_is_replaced_whole() {
        assert_eq!(redact(r#"password: "my secret pass""#), format!(r#"password: "{REDACTED}""#));
        assert_eq!(redact("PASSWORD='two words' next"), format!("PASSWORD='{REDACTED}' next"));
        assert_eq!(
            redact(r#"{"api_key": "abc def", "n": 1}"#),
            format!(r#"{{"api_key": "{REDACTED}", "n": 1}}"#)
        );
    }

    #[test]
    fn names_without_a_secret_word_and_comparisons_are_left_alone() {
        for plain in [
            "name=value",
            "port: 8080",
            "if token == null {",
            "Token::new(1)",
            "https://my.keystore.example.com:8443/x",
            "the key is under the mat",
        ] {
            assert_eq!(redact(plain), plain);
        }
    }

    #[test]
    fn a_private_key_block_is_replaced_from_begin_to_end() {
        let block = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\nAAAAB3NzaC1yc2E\n-----END OPENSSH PRIVATE KEY-----";
        assert_eq!(redact(&format!("before\n{block}\nafter")), format!("before\n{REDACTED}\nafter"));
        let two = format!("{block}\nmiddle\n{}", block.replace("OPENSSH", "RSA"));
        assert_eq!(redact(&two), format!("{REDACTED}\nmiddle\n{REDACTED}"), "each block on its own");
        assert_eq!(
            redact("-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg\n-----END PRIVATE KEY-----"),
            REDACTED
        );
        assert_eq!(
            redact("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----"),
            "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----",
            "a certificate is not a private key"
        );
    }

    #[test]
    fn a_private_key_block_cut_off_before_its_end_is_replaced_to_the_end_of_the_text() {
        assert_eq!(
            redact("cat id_rsa\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\nq8mXh3"),
            format!("cat id_rsa\n{REDACTED}")
        );
    }

    #[test]
    fn a_private_key_block_whose_begin_line_was_cut_off_is_replaced_through_its_end_line() {
        let tail = "AAAAB3NzaC1yc2EAAAADAQABAAABAQC7\nq8mXh3+/Zk9=\n-----END OPENSSH PRIVATE KEY-----";
        assert_eq!(redact(&format!("{tail}\n$ echo done")), format!("{REDACTED}\n$ echo done"));
        // What stands above the run of key lines stays.
        assert_eq!(
            redact(&format!("$ cat id_rsa   (page 2)\n{tail}")),
            format!("$ cat id_rsa   (page 2)\n{REDACTED}")
        );
        assert_eq!(redact(&format!("not a key line!\n\n{tail}")), format!("not a key line!\n\n{REDACTED}"));
        // Windows line ends, an indented block, an END line alone.
        assert_eq!(
            redact("  MIIEvQIBADAN  \r\n  Bgkqhki=\r\n  -----END PRIVATE KEY-----\r\nok"),
            format!("{REDACTED}\r\nok")
        );
        assert_eq!(redact("-----END RSA PRIVATE KEY-----\nok"), format!("{REDACTED}\nok"));
        // A whole block and, further down, the tail of another one.
        let whole = "-----BEGIN PRIVATE KEY-----\nMIIEvQ\n-----END PRIVATE KEY-----";
        assert_eq!(
            redact(&format!("{whole}\nbetween the two\n{tail}")),
            format!("{REDACTED}\nbetween the two\n{REDACTED}")
        );
        // The end of something that is no private key stays.
        assert_eq!(redact("MIIB\n-----END CERTIFICATE-----"), "MIIB\n-----END CERTIFICATE-----");
    }

    #[test]
    fn the_password_in_an_address_is_replaced() {
        assert_eq!(
            redact("postgres://admin:s3cr3t@db.example.com:5432/app"),
            format!("postgres://admin:{REDACTED}@db.example.com:5432/app")
        );
        assert_eq!(redact("https://:pa:ss@host/x"), format!("https://:{REDACTED}@host/x"));
        for plain in ["https://example.com:8443/path", "ssh://git@github.com/x/y.git", "mail me: a@b.co"] {
            assert_eq!(redact(plain), plain);
        }
    }

    #[test]
    fn extra_patterns_add_to_the_built_in_ones() {
        let redactor =
            Redactor::new(&["corp_[a-z0-9]+".to_string(), r"id=(?P<secret>\d+)".to_string()]).unwrap();
        assert_eq!(redactor.redact_str("use corp_ab12 now"), format!("use {REDACTED} now"));
        assert_eq!(redactor.redact_str("id=4711;"), format!("id={REDACTED};"), "only the group named secret");
        assert_eq!(redactor.redact_str("ghp_abcdef"), REDACTED, "the built-in ones still apply");
        assert_eq!(redact("use corp_ab12 now"), "use corp_ab12 now", "not without the setting");
    }

    #[test]
    fn an_extra_pattern_that_is_not_valid_is_an_error_naming_it() {
        let error = Redactor::new(&["fine".to_string(), "broken(".to_string()]).unwrap_err();
        assert!(matches!(error, RedactionError::BadExtraPattern { number: 2, .. }), "{error:?}");
    }

    #[test]
    fn an_extra_pattern_that_matches_nothing_at_all_changes_nothing() {
        let redactor = Redactor::new(&["x*".to_string()]).unwrap();
        assert_eq!(redactor.redact_str("abc"), "abc");
        assert_eq!(redactor.redact_str("axxb"), format!("a{REDACTED}b"));
    }

    #[test]
    fn redacting_twice_changes_nothing_more() {
        let text = "API_KEY=sk-abc123 Authorization: Bearer xyz\npassword: \"a b\" https://u:p@h/ ghp_zzz";
        let once = redact(text);
        assert!(!once.contains("abc123") && !once.contains("xyz") && !once.contains("a b"));
        assert_eq!(redact(&once), once);
    }

    #[test]
    fn text_without_a_secret_is_returned_as_it_is() {
        let redactor = Redactor::builtin().unwrap();
        assert!(matches!(redactor.redact_str("nothing to see"), Cow::Borrowed("nothing to see")));
    }

    #[test]
    fn every_string_inside_a_json_value_is_redacted_and_nothing_else() {
        let mut value = json!({
            "screen": "TOKEN=abc\nok",
            "screen_token": "0123456789abcdef",
            "rows": [{"msg": "Bearer zzz", "turn": 3, "muted": false, "name": null}],
            "nested": {"deep": ["ghp_abcdef", 7]},
            "note": "plain words"
        });
        Redactor::builtin().unwrap().redact_json(&mut value);
        assert_eq!(
            value,
            json!({
                "screen": format!("TOKEN={REDACTED}\nok"),
                "screen_token": "0123456789abcdef",
                "rows": [{"msg": format!("Bearer {REDACTED}"), "turn": 3, "muted": false, "name": null}],
                "nested": {"deep": [REDACTED, 7]},
                "note": "plain words"
            })
        );
    }

    #[test]
    fn a_string_under_a_key_that_looks_like_a_secrets_name_is_replaced() {
        let mut value = json!({
            "env": {"GITHUB_TOKEN": "plain-looking", "PATH": "/usr/bin", "apiKey": "abc", "Passwd": ""},
            "labels": {"password": "hunter2", "client_secret": "y", "tenawa.origin": "opened"},
            "rows": [{"password": "in a list", "name": "api"}],
            "token": {"inner": "stays", "inner_key": "goes"},
            "keys": ["enter", "esc"],
            "TOKEN_COUNT": 12,
            "has_key": true,
            "secret": null
        });
        Redactor::builtin().unwrap().redact_json(&mut value);
        assert_eq!(
            value,
            json!({
                "env": {"GITHUB_TOKEN": REDACTED, "PATH": "/usr/bin", "apiKey": REDACTED, "Passwd": REDACTED},
                "labels": {"password": REDACTED, "client_secret": REDACTED, "tenawa.origin": "opened"},
                "rows": [{"password": REDACTED, "name": "api"}],
                "token": {"inner": "stays", "inner_key": REDACTED},
                "keys": ["enter", "esc"],
                "TOKEN_COUNT": 12,
                "has_key": true,
                "secret": null
            }),
            "only a string directly under such a key; numbers, flags, null, lists and objects are left alone"
        );
    }

    #[test]
    fn the_fields_of_tenawas_own_results_are_not_taken_for_secrets() {
        assert_eq!(OWN_FIELDS, ["screen_token"]);
        let mut value =
            json!({"screen_token": "0123456789abcdef", "rows": [{"screen_token": "fedcba9876543210"}]});
        let before = value.clone();
        Redactor::builtin().unwrap().redact_json(&mut value);
        assert_eq!(value, before);
        assert!(!names_a_secret("screen_token"));
        assert!(names_a_secret("screen_tokens") && names_a_secret("my_screen_token"), "only the exact field");
    }

    #[test]
    fn an_error_object_is_redacted_too() {
        let error = ToolError::new(ErrorCode::EngineError, "refused: TOKEN=abc")
            .with("candidates", json!([{"title": "ssh://u:pw@h"}]))
            .with("api_key", "plain-looking")
            .with("screen_token", "0123456789abcdef")
            .with("retry_after_s", 3);
        let redacted = Redactor::builtin().unwrap().redact_error(&error);
        assert_eq!(redacted.code, ErrorCode::EngineError);
        assert_eq!(redacted.message, format!("refused: TOKEN={REDACTED}"));
        assert_eq!(redacted.extra["candidates"], json!([{"title": format!("ssh://u:{REDACTED}@h")}]));
        assert_eq!(redacted.extra["retry_after_s"], json!(3));
        assert_eq!(redacted.extra["api_key"], json!(REDACTED), "a field of the error named like a secret");
        assert_eq!(redacted.extra["screen_token"], json!("0123456789abcdef"));
    }
}
