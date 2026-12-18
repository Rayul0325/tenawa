//! `engine_functions`: what the engine of a computer offers.

use super::{MAX_HOST_CHARS, MAX_QUERY_CHARS};
use crate::engine_api::{changes, exclusion};
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Place, Tool};
use serde_json::{Map, Value, json};
use tenawa_core::ToolResult;
use tenawa_engine::{EngineExt, EngineFunction};

pub(crate) struct EngineFunctions;

impl Tool for EngineFunctions {
    fn name(&self) -> &'static str {
        "engine_functions"
    }

    fn about(&self) -> &'static str {
        "List the functions of the engine with their arguments, whether each changes something, and which ones cannot be called through engine_call."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional(
                "query",
                Kind::text(MAX_QUERY_CHARS),
                "Only functions whose name or description contains this text (case is ignored).",
            )
            .optional(
                "host",
                Kind::text(MAX_HOST_CHARS),
                "The computer whose engine to ask. Left out: the one that received the request.",
            )
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if let Place::Elsewhere(host) = call.place(input.text("host"))? {
                let mut handed = Map::new();
                if let Some(query) = input.text("query") {
                    handed.insert("query".to_string(), json!(query));
                }
                return call.forward(&host, Value::Object(handed)).await;
            }
            let query = input.text("query").map(str::to_lowercase);
            let wanted = |function: &EngineFunction| {
                query.as_deref().is_none_or(|query| {
                    function.function.to_lowercase().contains(query)
                        || function.about.to_lowercase().contains(query)
                })
            };
            let functions: Vec<Value> = call
                .engine()
                .functions()
                .await?
                .iter()
                .filter(|function| wanted(function))
                .map(shown)
                .collect();
            Ok(json!({"host": call.host(), "functions": functions}))
        })
    }
}

/// One function as the result shows it. `excluded` is there only for a
/// function `engine_call` refuses, and says why.
fn shown(function: &EngineFunction) -> Value {
    let args: Vec<Value> =
        function.args.iter().map(|arg| json!({"name": arg.name, "required": arg.required})).collect();
    let mut line = Map::new();
    line.insert("function".to_string(), json!(function.function));
    line.insert("about".to_string(), json!(function.about));
    line.insert("args".to_string(), json!(args));
    line.insert("changes".to_string(), json!(changes(&function.function)));
    if let Some(why) = exclusion(&function.function) {
        line.insert("excluded".to_string(), json!(why.reason()));
    }
    Value::Object(line)
}
