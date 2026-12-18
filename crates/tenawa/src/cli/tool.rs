//! The tools on the command line: `tenawa <tool> --<key> <value> ...`.
//!
//! Nothing here is written per tool. The options of a tool are derived from
//! the input it declares ([`tenawa_tools::InputSpec`]), and `--help` is
//! printed from the same declaration.
//!
//! # How an input is given
//!
//! | The key holds | On the command line |
//! |---|---|
//! | text or a word | `--key value` (or `--key=value`) |
//! | a whole number | `--key 80` |
//! | a flag | `--key` for true, `--key=false` for false |
//! | a list of texts | the option once per item: `--keys enter --keys esc` |
//! | a JSON object | `--key '{"a": 1}'` |
//! | any JSON value | `--key '<json>'`; what is not JSON is taken as text |
//!
//! A key may be written with `-` instead of `_` (`--screen-token`). The
//! whole input can also be given at once as one JSON object with
//! `--json '{...}'`; single options win over what it holds.
//!
//! The call goes to the service over the inside channel, as the caller
//! `cli`. The answer is printed as one JSON object on standard output; the
//! exit code is `0` for a result and `1` for an error object
//! (`{error, message, ...}`). A command line that cannot be turned into an
//! input is itself answered with the error object `invalid_input`; when the
//! service cannot be reached the error object is `server_unreachable`.

use super::{App, EXIT_FAILED, EXIT_OK, Out, localized};
use crate::lang::Lang;
use crate::upkeep::UPGRADE_HINT;
use clap::error::ErrorKind;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Map, Value};
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_tools::{Caller, InputSpec, Kind, Param};

/// The option that gives the whole input as one JSON object.
const WHOLE_INPUT: &str = "json";

/// Run the tool `name` with the words of the command line.
pub fn run(app: &App<'_>, name: &str, out: &mut Out<'_>) -> u8 {
    let Some(tool) = app.tools.get(name) else { return EXIT_FAILED };
    let spec = tool.input();
    let command = command(name, tool.about(), &spec, app.lang);
    let input = match command.try_get_matches_from(&app.process.args) {
        Ok(matches) => input_from(&spec, &matches),
        Err(error) if matches!(error.kind(), ErrorKind::DisplayHelp) => {
            out.write(&error.render().to_string());
            return EXIT_OK;
        }
        Err(error) => Err(invalid(format!(
            "{}. See `tenawa {name} --help`.",
            first_line(&error.render().to_string()).trim_end_matches('.')
        ))),
    };
    let result = match input {
        Ok(input) => {
            let client = app.client();
            match app.block_on(async move { client.call(&Caller::cli(), name, input).await }) {
                Ok(result) => result,
                Err(problem) => Err(ToolError::new(ErrorCode::Internal, problem)),
            }
        }
        Err(error) => Err(error),
    };
    answer(result, out)
}

/// Print a tool's answer and say how it went.
pub fn answer(result: ToolResult, out: &mut Out<'_>) -> u8 {
    match result {
        Ok(value) => {
            out.json(&value);
            EXIT_OK
        }
        Err(error) => {
            out.json(&error.to_json());
            // The error's own message says how to upgrade. Only one that
            // came without it (from a computer with an older tenawa) is
            // given it here: it is said once.
            if error.code == ErrorCode::EngineTooOld && !error.message.contains(UPGRADE_HINT) {
                out.complain(UPGRADE_HINT);
            }
            EXIT_FAILED
        }
    }
}

/// The command line of one tool, derived from its declared input.
pub fn command(name: &str, about: &str, spec: &InputSpec, lang: Lang) -> clap::Command {
    let mut command = clap::Command::new(name.to_string());
    for param in spec.params() {
        command = command.arg(option(param, lang));
    }
    if !spec.keys().any(|key| key == WHOLE_INPUT) {
        command = command.arg(
            Arg::new(WHOLE_INPUT)
                .long(WHOLE_INPUT)
                .value_name("JSON")
                .action(ArgAction::Set)
                .allow_hyphen_values(true)
                .help(
                    lang.pick(
                        "The whole input as one JSON object; single options win over it",
                        "입력 전체를 JSON 객체 하나로 줍니다. 낱개 옵션이 있으면 그쪽이 우선합니다",
                    )
                    .to_string(),
                ),
        );
    }
    let about = format!(
        "{about}\n\n{}",
        lang.pick(
            "Prints one JSON object. Exit code 0 for a result, 1 for an error object.",
            "JSON 객체 하나를 출력합니다. 종료 코드는 결과면 0, 오류 객체면 1 입니다."
        )
    );
    localized(command, &about, lang)
}

/// The option of one input key.
fn option(param: &Param, lang: Lang) -> Arg {
    let (value_name, how) = match param.kind {
        Kind::Text { .. } => ("TEXT".to_string(), ""),
        Kind::Word(words) => (words.join("|"), ""),
        Kind::Integer { .. } => ("N".to_string(), ""),
        Kind::Flag => ("true|false".to_string(), ""),
        Kind::Texts { .. } => (
            "TEXT".to_string(),
            lang.pick(" Give the option once per item.", " 항목마다 옵션을 한 번씩 씁니다."),
        ),
        Kind::Object => ("JSON".to_string(), lang.pick(" A JSON object.", " JSON 객체입니다.")),
        Kind::Any => (
            "JSON".to_string(),
            lang.pick(
                " Any JSON value; anything else is taken as text.",
                " JSON 값. JSON 이 아니면 글로 봅니다.",
            ),
        ),
    };
    let required = if param.required { lang.pick(" (required)", " (필수)") } else { "" };
    let mut arg = Arg::new(param.name)
        .long(param.name)
        .value_name(value_name)
        .help(format!("{}{how}{required}", param.about))
        .allow_hyphen_values(true);
    let dashed = param.name.replace('_', "-");
    if dashed != param.name {
        arg = arg.alias(dashed);
    }
    match param.kind {
        Kind::Flag => {
            arg.action(ArgAction::Set).num_args(0..=1).require_equals(true).default_missing_value("true")
        }
        Kind::Texts { .. } => arg.action(ArgAction::Append),
        _ => arg.action(ArgAction::Set),
    }
}

/// The tool input the parsed command line stands for.
pub fn input_from(spec: &InputSpec, matches: &ArgMatches) -> ToolResult<Value> {
    let given = |key: &str| matches.try_get_one::<String>(key).ok().flatten();
    let mut input = Map::new();
    if !spec.keys().any(|key| key == WHOLE_INPUT)
        && let Some(whole) = given(WHOLE_INPUT)
    {
        match serde_json::from_str::<Value>(whole) {
            Ok(Value::Object(whole)) => input = whole,
            _ => return Err(invalid("`--json` must be one JSON object, like '{\"id\": \"t1\"}'.")),
        }
    }
    for param in spec.params() {
        let key = param.name;
        let value = match param.kind {
            Kind::Texts { .. } => matches
                .try_get_many::<String>(key)
                .ok()
                .flatten()
                .map(|items| Value::Array(items.map(|item| Value::String(item.clone())).collect())),
            _ => match given(key) {
                Some(text) => Some(value_of(key, param.kind, text)?),
                None => None,
            },
        };
        if let Some(value) = value {
            input.insert(key.to_string(), value);
        }
    }
    Ok(Value::Object(input))
}

/// What one option's text means for a key of this kind.
fn value_of(key: &str, kind: Kind, text: &str) -> ToolResult<Value> {
    match kind {
        Kind::Text { .. } | Kind::Word(_) | Kind::Texts { .. } => Ok(Value::String(text.to_string())),
        Kind::Integer { .. } => text
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| invalid(format!("`{key}` must be a whole number, not \"{}\".", shortened(text)))),
        Kind::Flag => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(invalid(format!("`{key}` is a flag: write `--{key}` or `--{key}=false`."))),
        },
        Kind::Object => match serde_json::from_str::<Value>(text) {
            Ok(value @ Value::Object(_)) => Ok(value),
            _ => Err(invalid(format!("`{key}` must be a JSON object, like '{{\"a\": 1}}'."))),
        },
        Kind::Any => Ok(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))),
    }
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

/// The first line of clap's complaint, without its `error:` label.
fn first_line(text: &str) -> &str {
    let line = text.lines().next().unwrap_or_default();
    line.strip_prefix("error: ").unwrap_or(line)
}

fn shortened(text: &str) -> String {
    text.chars().take(40).collect()
}

#[cfg(test)]
mod tests {
    use super::super::testing::{process, run_line};
    use super::*;
    use crate::assemble::tool_set;
    use serde_json::json;

    const WORDS: &[&str] = &["agents", "all"];

    fn spec() -> InputSpec {
        InputSpec::new()
            .required("id", Kind::text(200), "The session.")
            .optional("lines", Kind::integer(1, 400), "How many lines.")
            .optional("scope", Kind::Word(WORDS), "Which sessions.")
            .optional("force", Kind::Flag, "Send anyway.")
            .optional("keys", Kind::Texts { min: 1, max: 8, max_chars: 32 }, "The keys.")
            .optional("args", Kind::Object, "Passed on.")
            .optional("screen_token", Kind::Any, "Unchecked.")
    }

    fn parse(words: &[&str]) -> ToolResult<Value> {
        let line = std::iter::once("probe").chain(words.iter().copied());
        let matches = command("probe", "A probe.", &spec(), Lang::En)
            .try_get_matches_from(line)
            .map_err(|error| invalid(first_line(&error.render().to_string()).to_string()))?;
        input_from(&spec(), &matches)
    }

    fn refusal(words: &[&str]) -> String {
        let error = parse(words).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        error.message
    }

    #[test]
    fn every_kind_of_key_is_read_from_its_option() {
        let input = parse(&[
            "--id",
            "t1",
            "--lines",
            "80",
            "--scope=all",
            "--force",
            "--keys",
            "enter",
            "--keys",
            "esc",
            "--args",
            r#"{"a": [1]}"#,
            "--screen-token",
            "abc",
        ])
        .unwrap();
        assert_eq!(
            input,
            json!({"id": "t1", "lines": 80, "scope": "all", "force": true, "keys": ["enter", "esc"],
                "args": {"a": [1]}, "screen_token": "abc"})
        );
        // Nothing given: an empty object (the dispatcher says what is missing).
        assert_eq!(parse(&[]).unwrap(), json!({}));
    }

    #[test]
    fn a_flag_is_true_when_written_and_can_be_set_false() {
        assert_eq!(parse(&["--force"]).unwrap(), json!({"force": true}));
        assert_eq!(parse(&["--force=true"]).unwrap(), json!({"force": true}));
        assert_eq!(parse(&["--force=false"]).unwrap(), json!({"force": false}));
        assert!(refusal(&["--force=maybe"]).contains("`force`"));
        // The word after a flag is not its value.
        assert_eq!(parse(&["--force", "--id", "t1"]).unwrap(), json!({"force": true, "id": "t1"}));
    }

    #[test]
    fn text_is_passed_on_unchanged_whatever_it_looks_like() {
        for text in ["-rf /", "--force", "80", "true", "{\"a\":1}", "한글 문장", ""] {
            assert_eq!(parse(&["--id", text]).unwrap(), json!({"id": text}), "{text:?}");
        }
    }

    #[test]
    fn a_number_must_be_whole() {
        assert_eq!(parse(&["--lines", "-3"]).unwrap(), json!({"lines": -3}));
        for bad in ["many", "8.5", "", "80 "] {
            assert!(refusal(&["--lines", bad]).contains("`lines`"), "{bad:?}");
        }
    }

    #[test]
    fn an_object_must_be_a_json_object() {
        for bad in ["[1]", "\"text\"", "not json", "7"] {
            assert!(refusal(&["--args", bad]).contains("`args`"), "{bad:?}");
        }
    }

    #[test]
    fn any_value_is_json_when_it_parses_and_text_otherwise() {
        assert_eq!(parse(&["--screen_token", "7"]).unwrap(), json!({"screen_token": 7}));
        assert_eq!(parse(&["--screen_token", "[1, 2]"]).unwrap(), json!({"screen_token": [1, 2]}));
        assert_eq!(parse(&["--screen_token", "a1b2"]).unwrap(), json!({"screen_token": "a1b2"}));
    }

    #[test]
    fn the_whole_input_can_be_one_json_object_and_single_options_win() {
        let input =
            parse(&["--json", r#"{"id": "t1", "lines": 5, "colour": "red"}"#, "--lines", "9"]).unwrap();
        // A key the tool does not know is passed on: the dispatcher refuses it.
        assert_eq!(input, json!({"id": "t1", "lines": 9, "colour": "red"}));
        for bad in ["[1]", "nope", "\"x\""] {
            assert!(refusal(&["--json", bad]).contains("--json"), "{bad:?}");
        }
    }

    #[test]
    fn an_option_the_tool_does_not_declare_is_refused() {
        assert!(refusal(&["--colour", "red"]).contains("--colour"));
        assert!(refusal(&["stray"]).contains("stray"));
        // A key that holds one value cannot be given twice.
        assert!(refusal(&["--id", "a", "--id", "b"]).contains("--id"));
    }

    #[test]
    fn the_help_comes_from_the_declaration() {
        let help = command("probe", "A probe.", &spec(), Lang::En)
            .try_get_matches_from(["probe", "--help"])
            .unwrap_err()
            .render()
            .to_string();
        for expected in [
            "A probe.",
            "Usage: tenawa probe",
            "--id <TEXT>",
            "The session. (required)",
            "--lines <N>",
            "--scope <agents|all>",
            "--force[=<true|false>]",
            "Give the option once per item.",
            "--args <JSON>",
            "--json <JSON>",
        ] {
            assert!(help.contains(expected), "`{expected}` missing from:\n{help}");
        }
    }

    #[test]
    fn no_built_in_tool_declares_a_key_the_command_line_reserves() {
        let tools = tool_set().unwrap();
        for name in tools.names() {
            let spec = tools.get(name).unwrap().input();
            for key in spec.keys() {
                assert!(key != "help" && key != WHOLE_INPUT, "`{name}` declares `{key}`");
            }
            // Building the command checks the declaration (clap refuses a
            // key declared twice).
            command(name, "x", &spec, Lang::En).debug_assert();
        }
    }

    #[test]
    fn a_tool_explains_itself_without_the_service() {
        let (code, out, err) = run_line(&process(&["look", "--help"]));
        assert_eq!((code, err.as_str()), (EXIT_OK, ""));
        assert!(out.contains("Usage: tenawa look") && out.contains("--id <TEXT>"), "{out}");
        assert!(out.contains("--lines <N>"), "{out}");
    }

    #[test]
    fn a_command_line_that_is_no_input_is_answered_with_invalid_input() {
        let (code, out, _) = run_line(&process(&["look", "--colour", "red"]));
        assert_eq!(code, EXIT_FAILED);
        let answer: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(answer["error"], "invalid_input");
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains("--colour") && message.contains("tenawa look --help"), "{message}");
    }

    #[test]
    fn without_the_service_a_tool_answers_server_unreachable() {
        let (code, out, _) = run_line(&process(&["overview", "--scope", "all"]));
        assert_eq!(code, EXIT_FAILED);
        let answer: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(answer["error"], "server_unreachable");
    }

    #[test]
    fn an_engine_that_is_too_old_comes_with_the_way_to_upgrade() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let too_old = ToolError::new(ErrorCode::EngineTooOld, "The engine is version 0.1.2.");
        let code = answer(Err(too_old), &mut Out { out: &mut out, err: &mut err });
        assert_eq!(code, EXIT_FAILED);
        assert!(String::from_utf8(err).unwrap().contains("hc update"));
        let printed: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(printed["error"], "engine_too_old");

        // The error says it itself, as it does from this version on: it is
        // not said a second time.
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let says_it = format!("The engine is version 0.1.2. {UPGRADE_HINT}");
        let too_old = ToolError::new(ErrorCode::EngineTooOld, says_it.clone());
        assert_eq!(answer(Err(too_old), &mut Out { out: &mut out, err: &mut err }), EXIT_FAILED);
        assert_eq!(String::from_utf8(err).unwrap(), "", "said in the answer, and nowhere else");
        let printed: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(printed["message"], says_it);

        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(answer(Ok(json!({"a": 1})), &mut Out { out: &mut out, err: &mut err }), EXIT_OK);
        assert_eq!(serde_json::from_slice::<Value>(&out).unwrap(), json!({"a": 1}));
        assert!(err.is_empty());
    }
}
