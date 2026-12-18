//! `find_conversations`: words in the conversation logs of every computer's
//! agents.

use super::work::{all, bounded};
use super::{home_for, since};
use crate::read::{MAX_HOST_CHARS, MAX_QUERY_CHARS};
use crate::redact::Redactor;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Place, Tool, rfc3339};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::path::PathBuf;
use std::time::Duration;
use tenawa_agents::{ConversationHit, HistoryError, HistoryFormat, LogSource, Search, search_across};
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_store::chrono::{DateTime, Utc};

const TOOL: &str = "find_conversations";
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: i64 = 100;
/// The longest agent name an input may carry, in characters.
const MAX_AGENT_CHARS: usize = 64;
/// The longest `since` an input may carry, in characters.
const MAX_SINCE_CHARS: usize = 40;

pub(crate) struct FindConversations {
    /// What `~` in an agent definition stands for, when known.
    pub(crate) home: Option<PathBuf>,
    /// How long this computer's logs are read, and how long another
    /// computer is waited for.
    pub(crate) time: Duration,
}

impl Tool for FindConversations {
    fn name(&self) -> &'static str {
        TOOL
    }

    fn about(&self) -> &'static str {
        "Find past conversations of the agents (Claude Code, Codex) in which a text was said by the user or by the agent, newest first: the computer, the agent, the conversation's id, the folder it ran in, when it started and was last updated, its first prompt and a snippet around the match. A computer that could not be searched is listed with ok: false; one whose search is not complete (it ran out of time, or the logs of one of its agents could not be read) has partial: true."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .required(
                "query",
                Kind::text(MAX_QUERY_CHARS),
                "The text to find (case, Unicode form and the kind of whitespace are ignored).",
            )
            .optional("host", Kind::text(MAX_HOST_CHARS), "Only this computer. Left out: every computer.")
            .optional(
                "agent",
                Kind::text(MAX_AGENT_CHARS),
                "Only conversations of this agent (`claude`, `codex`, or a user-defined one). Left out: every agent that keeps logs.",
            )
            .optional(
                "since",
                Kind::text(MAX_SINCE_CHARS),
                "Only conversations that went on after this: a span back from now like 7d (m, h, d, w), a date like 2026-03-01 (UTC), or a time like 2026-03-01T10:00:00Z.",
            )
            .optional("limit", Kind::integer(1, MAX_LIMIT), "At most this many conversations (default 20).")
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let asked = Asked {
                query: input.required_text("query")?.to_string(),
                agent: input.text("agent").map(str::to_string),
                since: input.text("since").map(|text| since::parse(text, call.now())).transpose()?,
                limit: input
                    .integer("limit")
                    .and_then(|limit| usize::try_from(limit).ok())
                    .unwrap_or(DEFAULT_LIMIT),
            };
            let host = input.text("host");
            if let Place::Elsewhere(other) = call.place(host)? {
                return call.forward(&other, asked.for_host(&other)).await;
            }
            // What is wrong with `agent` is said before anybody is asked.
            let sources = self.sources(call, asked.agent.as_deref())?;

            // (A `host` that got this far names this computer, however it was typed.)
            let hosts = match host {
                Some(_) => vec![call.host().to_string()],
                None => call.context().computers().hosts(),
            };
            let mut sources = Some(sources);
            let searches: Vec<BoxFuture<'_, Outcome>> = hosts
                .iter()
                .map(|host| -> BoxFuture<'_, Outcome> {
                    if host == call.host() {
                        Box::pin(self.here(call, sources.take().flatten(), &asked))
                    } else {
                        Box::pin(elsewhere(call, host, &asked, self.time))
                    }
                })
                .collect();
            let outcomes = all(searches).await;
            answer(&hosts, outcomes, asked.limit)
        })
    }
}

/// What was asked for, with `since` already a moment and `limit` a number.
struct Asked {
    query: String,
    agent: Option<String>,
    since: Option<DateTime<Utc>>,
    limit: usize,
}

impl Asked {
    /// The input that asks `host` for its own part of the same search.
    /// `since` goes as a moment, so that every computer means the same one.
    fn for_host(&self, host: &str) -> Value {
        let mut input = Map::new();
        input.insert("query".to_string(), json!(self.query));
        input.insert("host".to_string(), json!(host));
        if let Some(agent) = &self.agent {
            input.insert("agent".to_string(), json!(agent));
        }
        if let Some(since) = self.since {
            input.insert("since".to_string(), json!(rfc3339(since)));
        }
        input.insert("limit".to_string(), json!(self.limit));
        Value::Object(input)
    }
}

/// The logs of one agent definition.
struct Source {
    agent: String,
    dir: PathBuf,
    format: HistoryFormat,
}

/// What one computer's part of the search came to.
enum Outcome {
    /// Its result rows, and whether its search is not complete: it was cut
    /// short for time, or the log folder of one of its agents could not be
    /// read.
    Found {
        rows: Vec<Value>,
        partial: bool,
    },
    Failed,
}

impl FindConversations {
    /// The logs to search on this computer: of `agent`, or of every
    /// definition that has logs. `unknown_agent` for a name no definition
    /// has, `unsupported` for a definition without a log format. `None`
    /// when a log folder cannot be told (it is under `~` and no home folder
    /// is known): this computer then cannot search.
    fn sources(&self, call: &Call, agent: Option<&str>) -> ToolResult<Option<Vec<Source>>> {
        let agents = call.agents();
        let definitions = match agent {
            Some(name) => {
                let definition = agents.get(name).ok_or_else(|| {
                    let known: Vec<&str> = agents.names().collect();
                    ToolError::new(
                        ErrorCode::UnknownAgent,
                        format!("No agent definition is named that; known agents: {}.", known.join(", ")),
                    )
                })?;
                if definition.history_format().is_none() {
                    return Err(ToolError::new(
                        ErrorCode::Unsupported,
                        format!(
                            "The definition of `{}` names no conversation logs in a format tenawa reads.",
                            definition.name
                        ),
                    ));
                }
                vec![definition]
            }
            None => agents.agents().iter().map(|agent| &agent.definition).collect(),
        };
        let mut sources = Vec::new();
        for definition in definitions {
            let Some(format) = definition.history_format() else { continue };
            let Some(home) = home_for(definition, self.home.as_deref()) else { return Ok(None) };
            let Some(dir) = definition.history_dir(&home) else { continue };
            sources.push(Source { agent: definition.name.clone(), dir, format });
        }
        Ok(Some(sources))
    }

    /// This computer's part: its own logs, read off the async threads.
    async fn here(&self, call: &Call, sources: Option<Vec<Source>>, asked: &Asked) -> Outcome {
        let Some(sources) = sources else { return Outcome::Failed };
        let (query, since, limit) = (asked.query.clone(), asked.since, asked.limit);
        // What leaves the computer is redacted before it is cut and matched.
        let redactor = call.redactor().cloned();
        let host = call.host().to_string();
        let found =
            bounded(self.time, move |stop| search(&sources, &query, since, limit, redactor.as_ref(), stop))
                .await;
        match found {
            Some(Ok(searched)) => Outcome::Found {
                rows: searched.hits.iter().map(|(agent, hit)| row(&host, agent, hit)).collect(),
                partial: !searched.complete || searched.some_unreadable,
            },
            // Every log folder of this computer is unreadable, or the search broke.
            Some(Err(_)) | None => Outcome::Failed,
        }
    }
}

/// A closure as the cleaning function the search takes.
fn cleaner<F: for<'t> Fn(&'t str) -> Cow<'t, str>>(clean: F) -> F {
    clean
}

/// What the search of this computer's sources came to.
struct Searched {
    /// The hits, newest first, at most `limit`, each with the name of its agent.
    hits: Vec<(String, ConversationHit)>,
    /// `false` when the search was told to stop.
    complete: bool,
    /// Whether the log folder of some source could not be read and was passed over.
    some_unreadable: bool,
}

/// Search every source as one line of log files, last written first, and
/// give the hits newest first, at most `limit` of them in all, each with the
/// name of its agent. A source whose log folder cannot be read is passed
/// over and said; the error comes only when no source could be read.
fn search(
    sources: &[Source],
    query: &str,
    since: Option<DateTime<Utc>>,
    limit: usize,
    redactor: Option<&Redactor>,
    stop: &dyn Fn() -> bool,
) -> Result<Searched, HistoryError> {
    let clean = redactor.map(|redactor| cleaner(move |text| redactor.redact_str(text)));
    let mut search = Search::new(query, limit).stop(stop);
    if let Some(since) = since {
        search = search.since(since);
    }
    if let Some(clean) = &clean {
        search = search.clean(clean);
    }
    let logs: Vec<LogSource<'_>> = sources
        .iter()
        .map(|source| LogSource { label: &source.agent, dir: &source.dir, format: source.format })
        .collect();
    let found = search_across(&logs, &search)?;
    let hits = found.hits.into_iter().map(|found| (found.label, found.hit)).collect();
    Ok(Searched { hits, complete: found.complete, some_unreadable: !found.unreadable.is_empty() })
}

/// One result row. It holds what the log says about the conversation and
/// nothing about where the log is.
fn row(host: &str, agent: &str, hit: &ConversationHit) -> Value {
    let conversation = &hit.conversation;
    json!({
        "host": host,
        "agent": agent,
        "session_id": conversation.session_id,
        "folder": conversation.folder,
        "started_at": rfc3339(conversation.started_at),
        "updated_at": rfc3339(conversation.updated_at),
        "first_prompt": conversation.first_prompt,
        "snippet": hit.snippet,
    })
}

/// Another computer's part: ask it for its own logs and read its answer.
/// No answer within `time`, an error, or an answer that is no search
/// result all count as that computer failing.
async fn elsewhere(call: &Call, host: &str, asked: &Asked, time: Duration) -> Outcome {
    let asking = call.run_elsewhere(host, TOOL, asked.for_host(host));
    let Ok(Ok(answer)) = tokio::time::timeout(time, asking).await else { return Outcome::Failed };
    let Some(results) = answer.get("results").and_then(Value::as_array) else { return Outcome::Failed };
    let line = answer
        .get("hosts")
        .and_then(Value::as_array)
        .and_then(|lines| lines.iter().find(|line| line.get("host").and_then(Value::as_str) == Some(host)));
    let says = |key: &str, flag: bool| line.is_some_and(|line| line.get(key) == Some(&json!(flag)));
    if says("ok", false) {
        return Outcome::Failed;
    }
    let mut rows = Vec::with_capacity(results.len());
    for result in results {
        let Value::Object(fields) = result else { return Outcome::Failed };
        let mut fields = fields.clone();
        // The name this computer knows it by.
        fields.insert("host".to_string(), json!(host));
        rows.push(Value::Object(fields));
    }
    Outcome::Found { rows, partial: says("partial", true) }
}

/// The answer: every computer's rows merged newest first and cut to
/// `limit`, and one line per computer. `search_failed` only when every
/// computer failed.
fn answer(hosts: &[String], outcomes: Vec<Outcome>, limit: usize) -> ToolResult {
    let mut rows: Vec<(Option<DateTime<Utc>>, Value)> = Vec::new();
    let mut lines: Vec<(&str, Option<bool>)> = Vec::new();
    for (host, outcome) in hosts.iter().zip(outcomes) {
        match outcome {
            Outcome::Found { rows: found, partial } => {
                rows.extend(found.into_iter().map(|row| (updated_at(&row), row)));
                lines.push((host, Some(partial)));
            }
            Outcome::Failed => lines.push((host, None)),
        }
    }
    if lines.iter().all(|(_, searched)| searched.is_none()) {
        return Err(ToolError::new(
            ErrorCode::SearchFailed,
            "No computer could search its conversation logs.",
        ));
    }
    // Newest first; a row without a readable time goes last.
    rows.sort_by_key(|(updated, _)| Reverse(*updated));
    rows.truncate(limit);
    let results: Vec<Value> = rows.into_iter().map(|(_, row)| row).collect();
    let hosts: Vec<Value> = lines
        .into_iter()
        .map(|(host, searched)| {
            let mut line = Map::new();
            line.insert("host".to_string(), json!(host));
            line.insert("ok".to_string(), json!(searched.is_some()));
            if let Some(partial) = searched {
                let count = results.iter().filter(|row| row["host"] == host).count();
                line.insert("count".to_string(), json!(count));
                if partial {
                    line.insert("partial".to_string(), json!(true));
                }
            }
            Value::Object(line)
        })
        .collect();
    Ok(json!({"results": results, "hosts": hosts}))
}

fn updated_at(row: &Value) -> Option<DateTime<Utc>> {
    let text = row.get("updated_at")?.as_str()?;
    DateTime::parse_from_rfc3339(text).ok().map(|time| time.with_timezone(&Utc))
}
