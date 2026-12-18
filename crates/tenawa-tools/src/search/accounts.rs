//! `accounts`: the account limits of the agents.

use super::fetch::LimitsFetch;
use super::home_for;
use super::work::{all, bounded};
use crate::read::MAX_HOST_CHARS;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Place, Tool, rfc3339};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tenawa_agents::{AgentDefinition, LimitsReading, read_limits};
use tenawa_core::{ErrorCode, ToolError, ToolResult};

const TOOL: &str = "accounts";
const SOURCE_URL: &str = "url";
const SOURCE_DIRECT: &str = "direct";
const STATUS_OK: &str = "ok";
const STATUS_UNKNOWN: &str = "unknown";

pub(crate) struct Accounts {
    /// What `~` in an agent definition stands for, when known.
    pub(crate) home: Option<PathBuf>,
    /// How the limits address of the settings is fetched.
    pub(crate) fetch: Arc<dyn LimitsFetch>,
    /// How long this computer's files are read, and how long another
    /// computer is waited for.
    pub(crate) time: Duration,
}

impl Tool for Accounts {
    fn name(&self) -> &'static str {
        TOOL
    }

    fn about(&self) -> &'static str {
        "Show the account limits of the agents. With a limits address in the settings: the JSON that address returns, unchanged (source: url), whatever `host` says. Without one: one row per computer and agent, read directly (source: direct); status is ok when limits could be read and unknown when not."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new().optional(
            "host",
            Kind::text(MAX_HOST_CHARS),
            "Only this computer. Left out: every computer.",
        )
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let host = input.text("host");
            let place = call.place(host)?;

            // The owner's own address knows the accounts: its answer is the answer.
            if let Some(url) = &call.settings().limits_url {
                let accounts = self.fetch.fetch(url).await.map_err(|error| {
                    ToolError::new(
                        ErrorCode::LimitsUnavailable,
                        format!("The limits address in the settings gave no limits: {error}."),
                    )
                })?;
                return Ok(answer(accounts, call, SOURCE_URL));
            }

            if let Place::Elsewhere(other) = place {
                return call.forward(&other, json!({"host": other})).await;
            }
            let with_method: Vec<AgentDefinition> = call
                .agents()
                .agents()
                .iter()
                .map(|agent| &agent.definition)
                .filter(|definition| definition.limits.is_some())
                .cloned()
                .collect();
            let mut rows = self.here(call, with_method.clone()).await;
            if host.is_none() {
                let others: Vec<String> = call
                    .context()
                    .computers()
                    .hosts()
                    .into_iter()
                    .filter(|host| host != call.host())
                    .collect();
                let asked: Vec<BoxFuture<'_, Option<Vec<Value>>>> = others
                    .iter()
                    .map(|other| -> BoxFuture<'_, Option<Vec<Value>>> {
                        Box::pin(elsewhere(call, other, self.time))
                    })
                    .collect();
                for (other, answered) in others.iter().zip(all(asked).await) {
                    // A computer that could not be asked: its agents' limits are not known.
                    rows.extend(answered.unwrap_or_else(|| {
                        with_method.iter().map(|definition| row(other, &definition.name, None)).collect()
                    }));
                }
            }
            Ok(answer(Value::Array(rows), call, SOURCE_DIRECT))
        })
    }
}

impl Accounts {
    /// This computer's rows: one per definition that names a method, read
    /// off the async threads.
    async fn here(&self, call: &Call, definitions: Vec<AgentDefinition>) -> Vec<Value> {
        let (home, now, host) = (self.home.clone(), call.now(), call.host().to_string());
        let names: Vec<String> = definitions.iter().map(|definition| definition.name.clone()).collect();
        let readings = bounded(self.time, move |stop| {
            let read = |definition: &AgentDefinition| {
                let home = home_for(definition, home.as_deref())?;
                read_limits(definition, &home, now, stop)
            };
            definitions.iter().map(read).collect::<Vec<Option<LimitsReading>>>()
        })
        .await;
        // Reading that broke: nothing is known.
        let readings = readings.unwrap_or_else(|| names.iter().map(|_| None).collect());
        names.iter().zip(readings).map(|(name, reading)| row(&host, name, reading)).collect()
    }
}

/// `{accounts, as_of, source}`; `as_of` is the time of this answer.
fn answer(accounts: Value, call: &Call, source: &str) -> Value {
    json!({"accounts": accounts, "as_of": rfc3339(call.now()), "source": source})
}

/// One row of a direct reading: `{host, agent, account?, limits?, status}`.
fn row(host: &str, agent: &str, reading: Option<LimitsReading>) -> Value {
    let mut row = Map::new();
    row.insert("host".to_string(), json!(host));
    row.insert("agent".to_string(), json!(agent));
    let status = match reading {
        Some(reading) => {
            if let Some(account) = reading.account {
                row.insert("account".to_string(), json!(account));
            }
            row.insert("limits".to_string(), reading.limits);
            STATUS_OK
        }
        None => STATUS_UNKNOWN,
    };
    row.insert("status".to_string(), json!(status));
    Value::Object(row)
}

/// Another computer's rows of a direct reading. `None` when it does not
/// answer within `time`, fails, or answers with anything else (it has a
/// limits address of its own, whose JSON has no place among rows).
async fn elsewhere(call: &Call, host: &str, time: Duration) -> Option<Vec<Value>> {
    let asking = call.run_elsewhere(host, TOOL, json!({"host": host}));
    let answer = tokio::time::timeout(time, asking).await.ok()?.ok()?;
    if answer.get("source").and_then(Value::as_str) != Some(SOURCE_DIRECT) {
        return None;
    }
    let rows = answer.get("accounts")?.as_array()?;
    rows.iter().all(Value::is_object).then(|| rows.clone())
}
