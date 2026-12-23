//! The engine as the rest of tenawa sees it: a small trait ([`Engine`]) that
//! the socket client and the in-memory fake both implement, and the typed
//! calls built on it ([`EngineExt`]).

use crate::attach::{AttachRequest, Attachment};
use crate::changes::{ChangeStream, SubscribeOptions, listed_terminals};
use crate::error::EngineError;
use crate::types::{
    Hello, Interrupted, Pressed, Removed, Screen, Sent, Terminal, Typed, Waited, is_local_address,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use tenawa_core::System;

/// A boxed future, so that [`Engine`] can be used as `dyn Engine`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The engine's default for `terminal.wait` when no timeout is given.
const ENGINE_WAIT_DEFAULT: Duration = Duration::from_secs(180);
/// The engine's default for `terminal.interrupt` when no timeout is given.
const ENGINE_INTERRUPT_DEFAULT: Duration = Duration::from_secs(10);
/// Added to an engine-side wait so that the engine answers before we give up.
const WAIT_MARGIN: Duration = Duration::from_secs(5);

/// The engine functions tenawa never calls, whoever asks: they stop or
/// restart the engine, which would end or disturb every terminal on this
/// computer. [`Engine::call`] refuses them without contacting the engine.
pub const NEVER_CALLED: [&str; 2] = ["server.stop", "server.restart"];

/// Refuse a function from [`NEVER_CALLED`].
pub(crate) fn callable(method: &str) -> Result<(), EngineError> {
    if NEVER_CALLED.contains(&method) {
        return Err(EngineError::Excluded { method: method.to_string() });
    }
    Ok(())
}

/// This computer's engine.
///
/// Three operations carry everything: a raw call, the change subscription and
/// the attach stream. The typed calls live in [`EngineExt`], which every
/// `Engine` gets for free.
pub trait Engine: Send + Sync {
    /// Call any engine function by name with raw arguments. The engine's raw
    /// `result` comes back unchanged. `timeout`: how long to wait for the
    /// answer (`None`: the implementation's bounded default).
    ///
    /// This is the only way to reach terminals on other computers the engine
    /// knows (`machine/t7`). The functions in [`NEVER_CALLED`] are refused
    /// with [`EngineError::Excluded`].
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>>;

    /// Follow the changes of this computer's terminals. Returns at once; the
    /// stream starts with a snapshot, or with `Disconnected` while the engine
    /// cannot be reached, and reconnects on its own.
    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream;

    /// Open the raw stream to one live terminal of this computer.
    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>>;
}

/// The launcher a program named without a folder is started through on macOS and Linux: it
/// does nothing but run the program it finds on the search path, with the
/// arguments unchanged. No shell is involved. It is on macOS and on Linux. Windows has none: there
/// tenawa finds the file itself ([`crate::find_program`]).
pub const LAUNCHER: &str = "/usr/bin/env";

/// How a program's name is read by the engine and by [`LAUNCHER`]: the one
/// place that knows it ([`program_kind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramKind {
    /// Named with a folder: started as it is.
    WithFolder,
    /// Named without a folder: started through [`LAUNCHER`].
    Bare,
    /// Named without a folder, and the launcher would read the name as an
    /// option or a setting instead of as the program: it starts with `-` or
    /// holds `=`. It cannot be started by its name.
    Misread,
}

/// How the first element of an argument vector is read on macOS and Linux ([`program_kind_by`] takes
/// the system's rules as a value).
///
/// The engine reads the first element as the name of one of its templates
/// when it has a template of that name, and then runs the template's own
/// command and types the rest in as a message: not the program asked for,
/// and the rest not as arguments. A template is a file in the engine's
/// templates folder, named by its file name, so it can have any name a file
/// can, but never one with a `/`. A program named with a folder is
/// therefore safe as it is ([`ProgramKind::WithFolder`], and whatever else
/// it holds does not matter, the launcher never reads it); any other name is
/// started through [`LAUNCHER`], whose full path comes first, unless the
/// launcher would read it as an option or a setting
/// ([`ProgramKind::Misread`]).
pub fn program_kind(program: &str) -> ProgramKind {
    program_kind_by(System::Unix, program)
}

/// [`program_kind`] by the rules of `system`.
///
/// On Windows a name has a folder when it holds `/` or `\`, and nothing is [`ProgramKind::Misread`]:
/// there is no launcher there that could read a name as an option. A bare name is looked for on the
/// search path by tenawa itself ([`crate::find_program`]) and the engine is handed the full path,
/// which no file of the engine's templates folder can be named by.
pub fn program_kind_by(system: System, program: &str) -> ProgramKind {
    let has_folder = match system {
        System::Unix => program.contains('/'),
        System::Windows => program.contains(['/', '\\']),
    };
    if has_folder {
        ProgramKind::WithFolder
    } else if system == System::Unix && (program.starts_with('-') || program.contains('=')) {
        ProgramKind::Misread
    } else {
        ProgramKind::Bare
    }
}

/// What to start with `terminal.run`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunRequest {
    /// Program and arguments. Empty: this computer's own shell.
    pub argv: Vec<String>,
    /// The folder to start in.
    pub cwd: Option<String>,
    /// Environment overrides for the program.
    pub env: BTreeMap<String, String>,
    pub labels: BTreeMap<String, String>,
    pub name: Option<String>,
    /// Replace a lost program with a shell.
    pub keep: bool,
    /// Initial size as `(cols, rows)`.
    pub size: Option<(u32, u32)>,
    /// No parent terminal, even when the caller runs inside one.
    pub no_parent: bool,
    /// Further `terminal.run` arguments, passed unchanged (they win over the
    /// fields above).
    pub extra: Map<String, Value>,
}

impl RunRequest {
    pub fn new<S: Into<String>>(argv: impl IntoIterator<Item = S>) -> RunRequest {
        RunRequest { argv: argv.into_iter().map(Into::into).collect(), ..RunRequest::default() }
    }

    /// The arguments of `terminal.run` for this request.
    pub fn to_params(&self) -> Value {
        let mut params = Map::new();
        if !self.argv.is_empty() {
            params.insert("argv".to_string(), json!(self.argv));
        }
        if let Some(cwd) = &self.cwd {
            params.insert("cwd".to_string(), json!(cwd));
        }
        if !self.env.is_empty() {
            params.insert("env".to_string(), json!(self.env));
        }
        if !self.labels.is_empty() {
            params.insert("labels".to_string(), json!(self.labels));
        }
        if let Some(name) = &self.name {
            params.insert("name".to_string(), json!(name));
        }
        if self.keep {
            params.insert("keep".to_string(), json!(true));
        }
        if let Some((cols, rows)) = self.size {
            params.insert("size".to_string(), json!({"cols": cols, "rows": rows}));
        }
        if self.no_parent {
            params.insert("no_parent".to_string(), json!(true));
        }
        params.extend(self.extra.clone());
        Value::Object(params)
    }
}

/// Which terminals to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListQuery {
    /// Include finished terminals.
    pub all: bool,
    /// Only terminals carrying all of these labels.
    pub labels: BTreeMap<String, String>,
}

/// How to send text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendOptions {
    /// Type even if the program is blocked (it may answer its dialog).
    pub force: bool,
    /// Only type if the status is exactly this word (the engine's `if`).
    pub only_if: Option<String>,
    /// How long to wait for the engine's answer (`None`: the default).
    pub timeout: Option<Duration>,
}

/// How to wait on a terminal.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WaitOptions {
    /// How long the engine waits before it checks in (`None`: the engine's
    /// own default, 180 s unless its settings say otherwise).
    pub limit: Option<Duration>,
    /// End when output printed after the wait started contains this text.
    pub output: Option<String>,
}

/// One engine function, as the engine describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineFunction {
    /// Its name (`terminal.send`).
    pub function: String,
    /// The engine's own description, unchanged.
    pub about: String,
    pub args: Vec<FunctionArg>,
    /// The engine's whole description of it (params, result, errors).
    pub raw: Value,
}

/// One argument of an engine function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionArg {
    pub name: String,
    pub required: bool,
}

/// The functions in the engine's API description (`rpc.discover`).
pub fn functions_from(description: &Value) -> Vec<EngineFunction> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or_default().to_string();
    let methods = description.get("methods").and_then(Value::as_array).cloned().unwrap_or_default();
    methods
        .into_iter()
        .filter(|method| method.get("name").is_some_and(Value::is_string))
        .map(|method| EngineFunction {
            function: text(method.get("name")),
            about: text(method.get("description")),
            args: method
                .get("params")
                .and_then(Value::as_array)
                .map(|params| {
                    params
                        .iter()
                        .map(|param| FunctionArg {
                            name: text(param.get("name")),
                            required: param.get("required").and_then(Value::as_bool).unwrap_or(false),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            raw: method,
        })
        .collect()
}

/// A typed call names one of this computer's terminals, never `machine/t7`.
fn local(terminal: &str) -> Result<(), EngineError> {
    if is_local_address(terminal) {
        Ok(())
    } else {
        Err(EngineError::NotLocal { terminal: terminal.to_string() })
    }
}

/// The typed calls. Each is one engine function; the engine's answer is kept
/// raw next to the typed view. They only ever name this computer's terminals.
pub trait EngineExt: Engine {
    /// `hello`: the engine's version, functions and features.
    fn hello(&self) -> impl Future<Output = Result<Hello, EngineError>> + Send {
        async move { Typed::from_raw(self.call("hello", json!({}), None).await?) }
    }

    /// `rpc.discover`: the engine's whole API description, unchanged.
    fn describe(&self) -> impl Future<Output = Result<Value, EngineError>> + Send {
        async move { self.call("rpc.discover", json!({}), None).await }
    }

    /// Every engine function with its description and arguments.
    fn functions(&self) -> impl Future<Output = Result<Vec<EngineFunction>, EngineError>> + Send {
        async move { Ok(functions_from(&self.describe().await?)) }
    }

    /// `terminal.list`: this computer's terminals (live ones unless
    /// `query.all`). Terminals of other computers the engine knows are left
    /// out; the raw call still returns them.
    fn list(&self, query: &ListQuery) -> impl Future<Output = Result<Vec<Terminal>, EngineError>> + Send {
        async move {
            let mut params = Map::new();
            if query.all {
                params.insert("all".to_string(), json!(true));
            }
            if !query.labels.is_empty() {
                params.insert("labels".to_string(), json!(query.labels));
            }
            let result = self.call("terminal.list", Value::Object(params), None).await?;
            listed_terminals(&result)
        }
    }

    /// `terminal.get`: one terminal's facts, live or finished.
    fn get(&self, terminal: &str) -> impl Future<Output = Result<Terminal, EngineError>> + Send {
        async move {
            local(terminal)?;
            Typed::from_raw(self.call("terminal.get", json!({"terminal": terminal}), None).await?)
        }
    }

    /// `terminal.read`: the screen plus `lines` of history as text.
    fn read(&self, terminal: &str, lines: u32) -> impl Future<Output = Result<Screen, EngineError>> + Send {
        async move {
            local(terminal)?;
            let params = json!({"terminal": terminal, "lines": lines});
            Typed::from_raw(self.call("terminal.read", params, None).await?)
        }
    }

    /// `terminal.send`: paste text and press Enter. The engine refuses a
    /// blocked program unless `force` (kind `blocked`), a status other than
    /// `only_if` (kind `status_mismatch`) and a finished terminal (kind
    /// `finished`).
    fn send(
        &self,
        terminal: &str,
        text: &str,
        options: &SendOptions,
    ) -> impl Future<Output = Result<Sent, EngineError>> + Send {
        async move {
            local(terminal)?;
            let mut params = Map::new();
            params.insert("terminal".to_string(), json!(terminal));
            params.insert("text".to_string(), json!(text));
            if options.force {
                params.insert("force".to_string(), json!(true));
            }
            if let Some(word) = &options.only_if {
                params.insert("if".to_string(), json!(word));
            }
            Typed::from_raw(self.call("terminal.send", Value::Object(params), options.timeout).await?)
        }
    }

    /// `terminal.keys`: press named keys (`enter`, `esc`, `ctrl+c`, ...).
    fn keys(
        &self,
        terminal: &str,
        keys: &[String],
    ) -> impl Future<Output = Result<Pressed, EngineError>> + Send {
        async move {
            local(terminal)?;
            let params = json!({"terminal": terminal, "keys": keys});
            Typed::from_raw(self.call("terminal.keys", params, None).await?)
        }
    }

    /// `terminal.interrupt`: press the stop key and report what was observed
    /// within `watch` (`None`: the engine's 10 s).
    fn interrupt(
        &self,
        terminal: &str,
        watch: Option<Duration>,
    ) -> impl Future<Output = Result<Interrupted, EngineError>> + Send {
        async move {
            local(terminal)?;
            let mut params = Map::new();
            params.insert("terminal".to_string(), json!(terminal));
            if let Some(watch) = watch {
                params.insert("timeout".to_string(), json!(watch.as_secs_f64()));
            }
            let limit = watch.unwrap_or(ENGINE_INTERRUPT_DEFAULT) + WAIT_MARGIN;
            Typed::from_raw(self.call("terminal.interrupt", Value::Object(params), Some(limit)).await?)
        }
    }

    /// `terminal.run`: start a program in a new terminal.
    fn run(&self, request: &RunRequest) -> impl Future<Output = Result<Terminal, EngineError>> + Send {
        async move { Typed::from_raw(self.call("terminal.run", request.to_params(), None).await?) }
    }

    /// `terminal.kill`: end the program. Returns the terminal as observed.
    fn kill(&self, terminal: &str) -> impl Future<Output = Result<Terminal, EngineError>> + Send {
        async move {
            local(terminal)?;
            Typed::from_raw(self.call("terminal.kill", json!({"terminal": terminal}), None).await?)
        }
    }

    /// `terminal.rm`: remove a finished terminal (a live one is refused with
    /// kind `live`).
    fn remove(&self, terminal: &str) -> impl Future<Output = Result<Removed, EngineError>> + Send {
        async move {
            local(terminal)?;
            Typed::from_raw(self.call("terminal.rm", json!({"terminal": terminal}), None).await?)
        }
    }

    /// `terminal.label`: set labels; an empty value removes that label.
    fn label(
        &self,
        terminal: &str,
        labels: &BTreeMap<String, String>,
    ) -> impl Future<Output = Result<Terminal, EngineError>> + Send {
        async move {
            local(terminal)?;
            let params = json!({"terminal": terminal, "labels": labels});
            Typed::from_raw(self.call("terminal.label", params, None).await?)
        }
    }

    /// `terminal.keep`: whether a lost program is replaced with a shell.
    fn keep(&self, terminal: &str, keep: bool) -> impl Future<Output = Result<Terminal, EngineError>> + Send {
        async move {
            local(terminal)?;
            let params = json!({"terminal": terminal, "keep": keep});
            Typed::from_raw(self.call("terminal.keep", params, None).await?)
        }
    }

    /// `terminal.wait`: wait until the program is not working. A timeout of
    /// the engine's own wait is an answer (`ended: false`), not an error.
    fn wait(
        &self,
        terminal: &str,
        options: &WaitOptions,
    ) -> impl Future<Output = Result<Waited, EngineError>> + Send {
        async move {
            local(terminal)?;
            let mut params = Map::new();
            params.insert("terminal".to_string(), json!(terminal));
            if let Some(limit) = options.limit {
                params.insert("timeout".to_string(), json!(limit.as_secs_f64()));
            }
            if let Some(output) = &options.output {
                params.insert("output".to_string(), json!(output));
            }
            let limit = options.limit.unwrap_or(ENGINE_WAIT_DEFAULT) + WAIT_MARGIN;
            Typed::from_raw(self.call("terminal.wait", Value::Object(params), Some(limit)).await?)
        }
    }
}

impl<E: Engine + ?Sized> EngineExt for E {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_program_named_without_a_folder_needs_the_launcher() {
        for program in ["claude", "codex", "cat", "a=b", "-x", "UPPER", "my agent", "."] {
            assert_ne!(program_kind(program), ProgramKind::WithFolder, "{program}");
        }
        // The launcher never reads what a name with a folder holds (`./-x`,
        // `/opt/a=b/claude`), so that is no reason to refuse it.
        for program in
            ["/usr/local/bin/claude", "./claude", "bin/claude", "/bin/sh", "./-x", "/opt/a=b/claude"]
        {
            assert_eq!(program_kind(program), ProgramKind::WithFolder, "{program}");
        }
    }

    #[test]
    fn by_the_rules_of_windows_a_program_with_a_folder_of_either_separator_is_started_as_it_is() {
        for program in [r"C:\Tools\claude.exe", "C:/Tools/claude.exe", r"\\server\share\x.exe", r".\claude"] {
            assert_eq!(program_kind_by(System::Windows, program), ProgramKind::WithFolder, "{program}");
        }
        // No launcher reads the name, so nothing is refused for what it holds.
        for program in ["claude", "claude.cmd", "a=b", "-x", "C:claude"] {
            assert_eq!(program_kind_by(System::Windows, program), ProgramKind::Bare, "{program}");
        }
        // The rule of the other systems does not know the separator of Windows.
        assert_eq!(program_kind_by(System::Unix, r"C:\Tools\claude.exe"), ProgramKind::Bare);
    }

    #[test]
    fn run_arguments() {
        assert_eq!(RunRequest::default().to_params(), json!({}));
        let mut request = RunRequest::new(["claude", "--resume"]);
        request.cwd = Some("/w".to_string());
        request.env.insert("HOME".to_string(), "/h".to_string());
        request.labels.insert("tenawa.origin".to_string(), "opened".to_string());
        request.name = Some("review".to_string());
        request.keep = true;
        request.size = Some((120, 40));
        request.no_parent = true;
        request.extra.insert("no_notify".to_string(), json!(true));
        request.extra.insert("keep".to_string(), json!(false));
        assert_eq!(
            request.to_params(),
            json!({
                "argv": ["claude", "--resume"], "cwd": "/w", "env": {"HOME": "/h"},
                "labels": {"tenawa.origin": "opened"}, "name": "review",
                "size": {"cols": 120, "rows": 40}, "no_parent": true,
                "no_notify": true, "keep": false
            })
        );
    }

    #[test]
    fn functions_come_from_the_engine_description() {
        let description = json!({"openrpc": "1.3.2", "methods": [
            {"name": "terminal.get", "description": "One terminal's facts, live or finished.",
             "params": [{"name": "caller", "required": false}, {"name": "terminal", "required": true}],
             "errors": [{"code": -32000, "data": {"kind": "not_found"}}]},
            {"name": "server.status", "description": "This core's identity.", "params": []},
            {"description": "nameless entries are skipped"}
        ]});
        let functions = functions_from(&description);
        assert_eq!(functions.len(), 2);
        assert_eq!(functions[0].function, "terminal.get");
        assert_eq!(functions[0].about, "One terminal's facts, live or finished.");
        assert_eq!(
            functions[0].args,
            [
                FunctionArg { name: "caller".to_string(), required: false },
                FunctionArg { name: "terminal".to_string(), required: true }
            ]
        );
        assert_eq!(functions[0].raw, description["methods"][0]);
        assert!(functions[1].args.is_empty());
        assert!(functions_from(&json!({})).is_empty());
    }
}
