//! The tool trait and the set of registered tools.

use crate::context::Call;
use crate::input::{Input, InputSpec};
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{Effect, Hints, Level, ToolResult, ToolSpec};

/// A boxed future, so that [`Tool`] can be used as `dyn Tool`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How long a call may run unless its tool says otherwise.
pub const DEFAULT_TIME_LIMIT: Duration = Duration::from_secs(30);

/// One tool.
///
/// The name must be one of the 21 in `tenawa_core::TOOLS`. The level a
/// connection needs and the effect the runaway guard counts come from that
/// table, never from the tool.
pub trait Tool: Send + Sync {
    /// The tool's name in `tenawa_core::TOOLS`.
    fn name(&self) -> &'static str;

    /// One or two sentences for the tool list.
    fn about(&self) -> &'static str;

    /// The input keys this tool accepts. The dispatcher refuses everything
    /// else with `invalid_input` before the tool runs.
    fn input(&self) -> InputSpec;

    /// How long one call may take before the caller gets `timeout`.
    fn time_limit(&self) -> Duration {
        DEFAULT_TIME_LIMIT
    }

    /// Do the work. `input` has passed the check against [`Tool::input`].
    /// The result is a JSON object; a failure is one of the 27 codes.
    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult>;
}

/// A tool as it is registered and shared.
pub type SharedTool = Arc<dyn Tool>;

/// One line of a tool list.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    pub name: &'static str,
    pub about: &'static str,
    /// The JSON Schema of the input object.
    pub input_schema: Value,
    /// The lowest level that sees this tool in its list.
    pub level: Level,
    /// What a call does, for tools without per-action rows.
    pub effect: Effect,
    /// The three hints an MCP client gets: what the caller this line was made
    /// for may do with the tool, not what any caller may.
    pub hints: Hints,
}

impl ToolInfo {
    /// The line of a tool list for `tool`, made for a caller who may do as
    /// much as `may` (`Level::Full` for an inside caller). Every tool list
    /// of the program is made here, so no list can leave the hints out or
    /// compute them for another caller.
    pub fn of(spec: &ToolSpec, tool: &dyn Tool, may: Level) -> ToolInfo {
        ToolInfo {
            name: spec.name,
            about: tool.about(),
            input_schema: tool.input().json_schema(),
            level: spec.level,
            effect: spec.effect,
            hints: spec.hints_for(may),
        }
    }
}

/// Why a set of tools cannot be assembled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolSetError {
    /// A tool whose name is not one of the 21 in the tool table.
    #[error("`{0}` is not in the tool table")]
    NotInTable(String),
    /// Two tools with one name.
    #[error("the tool `{0}` is registered twice")]
    Duplicate(String),
}

/// The registered tools, by name.
#[derive(Clone, Default)]
pub struct ToolSet {
    tools: BTreeMap<&'static str, SharedTool>,
}

impl std::fmt::Debug for ToolSet {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ToolSet").field("tools", &self.tools.keys().collect::<Vec<_>>()).finish()
    }
}

impl ToolSet {
    /// A set of these tools. Every name must be in the tool table, once.
    pub fn new(tools: impl IntoIterator<Item = SharedTool>) -> Result<ToolSet, ToolSetError> {
        let mut set = ToolSet::default();
        for tool in tools {
            let name = tool.name();
            if tenawa_core::tools::tool(name).is_none() {
                return Err(ToolSetError::NotInTable(name.to_string()));
            }
            if set.tools.insert(name, tool).is_some() {
                return Err(ToolSetError::Duplicate(name.to_string()));
            }
        }
        Ok(set)
    }

    /// The tool registered under `name`.
    pub fn get(&self, name: &str) -> Option<&SharedTool> {
        self.tools.get(name)
    }

    /// The names of the registered tools, in the order of the tool table.
    pub fn names(&self) -> Vec<&'static str> {
        tenawa_core::TOOLS.iter().map(|spec| spec.name).filter(|name| self.tools.contains_key(name)).collect()
    }
}

/// The built-in tools ([`crate::read`], [`crate::deliver`], [`crate::create`]
/// and [`crate::search`]) plus `extra` tools another crate brings (the alert
/// crate brings `alert_targets`).
pub fn builtin_tools(extra: impl IntoIterator<Item = SharedTool>) -> Result<ToolSet, ToolSetError> {
    let modules =
        [crate::read::tools(), crate::deliver::tools(), crate::create::tools(), crate::search::tools()];
    ToolSet::new(modules.into_iter().flatten().chain(extra))
}

/// [`builtin_tools`] for a computer that starts programs as `programs` says
/// (the service of each system passes its own; the two functions beside this one
/// follow the rules of macOS and Linux), knowing its home folder when there is one.
pub fn builtin_tools_for(
    programs: &crate::create::Programs,
    home: Option<&std::path::Path>,
    extra: impl IntoIterator<Item = SharedTool>,
) -> Result<ToolSet, ToolSetError> {
    let home = home.map(std::path::Path::to_path_buf);
    let search = match &home {
        Some(home) => crate::search::tools_with(crate::search::Setup::new().home(home.clone())),
        None => crate::search::tools(),
    };
    let modules =
        [crate::read::tools(), crate::deliver::tools(), crate::create::tools_for(programs, home), search];
    ToolSet::new(modules.into_iter().flatten().chain(extra))
}

/// [`builtin_tools`] for a computer whose owner's home folder is `home`:
/// `~/…` in a folder input stands for a folder inside it, and the logs and
/// limits of agents that keep them under `~` (both built-in ones) are found
/// there. The entry point passes the home folder it read once.
pub fn builtin_tools_with_home(
    home: impl Into<std::path::PathBuf>,
    extra: impl IntoIterator<Item = SharedTool>,
) -> Result<ToolSet, ToolSetError> {
    let home = home.into();
    let modules = [
        crate::read::tools(),
        crate::deliver::tools(),
        crate::create::tools_with_home(home.clone()),
        crate::search::tools_with(crate::search::Setup::new().home(home)),
    ];
    ToolSet::new(modules.into_iter().flatten().chain(extra))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Named(&'static str);

    impl Tool for Named {
        fn name(&self) -> &'static str {
            self.0
        }
        fn about(&self) -> &'static str {
            "A test tool."
        }
        fn input(&self) -> InputSpec {
            InputSpec::new()
        }
        fn run<'a>(&'a self, _call: &'a Call, _input: Input) -> BoxFuture<'a, ToolResult> {
            Box::pin(async { Ok(json!({})) })
        }
    }

    fn named(name: &'static str) -> SharedTool {
        Arc::new(Named(name))
    }

    #[test]
    fn a_set_holds_its_tools_by_name_in_table_order() {
        let set = ToolSet::new([named("say"), named("overview"), named("look")]).unwrap();
        assert_eq!(set.names(), ["overview", "look", "say"]);
        assert_eq!(set.get("say").unwrap().name(), "say");
        assert!(set.get("press").is_none());
    }

    #[test]
    fn a_name_outside_the_tool_table_is_refused() {
        assert_eq!(ToolSet::new([named("fly")]).unwrap_err(), ToolSetError::NotInTable("fly".to_string()));
    }

    #[test]
    fn a_name_registered_twice_is_refused() {
        assert_eq!(
            ToolSet::new([named("say"), named("say")]).unwrap_err(),
            ToolSetError::Duplicate("say".to_string())
        );
    }

    #[test]
    fn the_built_in_set_is_the_four_modules_plus_what_is_passed_in() {
        let set = builtin_tools([named("alert_targets")]).unwrap();
        let mut expected: Vec<&str> =
            [crate::read::tools(), crate::deliver::tools(), crate::create::tools(), crate::search::tools()]
                .iter()
                .flatten()
                .map(|tool| tool.name())
                .collect();
        expected.push("alert_targets");
        for name in &expected {
            assert!(set.get(name).is_some(), "{name}");
        }
        assert_eq!(set.names().len(), expected.len());
        for name in ["overview", "my_turn", "look", "whats_new", "history", "engine_functions"] {
            assert!(set.get(name).is_some(), "{name}");
        }
        // A tool passed in under a name a module already fills is refused.
        assert_eq!(builtin_tools([named("look")]).unwrap_err(), ToolSetError::Duplicate("look".to_string()));
    }

    #[test]
    fn the_set_with_a_home_folder_holds_the_same_tools() {
        let plain = builtin_tools([named("alert_targets")]).unwrap();
        let with_home = builtin_tools_with_home("/home/someone", [named("alert_targets")]).unwrap();
        assert_eq!(with_home.names(), plain.names());
        assert_eq!(
            builtin_tools_with_home("/home/someone", [named("look")]).unwrap_err(),
            ToolSetError::Duplicate("look".to_string())
        );
    }

    #[test]
    fn the_default_time_limit_applies_unless_a_tool_says_otherwise() {
        assert_eq!(Named("say").time_limit(), DEFAULT_TIME_LIMIT);
    }
}
