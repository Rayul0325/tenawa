//! The table of the 21 tools: name, level, effect and reach.
//!
//! This is the registration table's fixed half. The implementing half (which
//! code runs for which name) is attached by the tool plumbing.

use crate::level::Level;

/// What a call does, for the runaway guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Reads only. Never counted.
    Read,
    /// Changes something. Counted per caller per minute.
    Change,
    /// Starts a session or terminal. Counted as a change and per hour as a launch.
    Launch,
}

impl Effect {
    pub fn is_change(self) -> bool {
        !matches!(self, Effect::Read)
    }

    pub fn is_launch(self) -> bool {
        matches!(self, Effect::Launch)
    }
}

/// What a call may do beyond what its [`Effect`] says: the two facts an MCP
/// client is told besides "reads only". Written out for every tool and every
/// action: there is no default, because a missing entry would read as the
/// milder answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach {
    /// May be hard to undo: sends text or keys into a shell or an agent,
    /// stops or ends something, or deletes something.
    pub hard_to_undo: bool,
    /// May touch something outside this computer's own sessions, engine and
    /// settings: an address that was configured, or a shell that can do
    /// anything.
    pub reaches_outside: bool,
}

/// The three hints of an MCP tool list line. They are hints for the client
/// and no gate: the level check of the dispatcher stays the only one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hints {
    /// Nothing the caller may do with the tool changes a session, the engine
    /// or a setting. (One history line, and the place `whats_new` keeps for
    /// each connection, are not counted: the same meaning as under "Hints in
    /// the tool list" in `guide/tools.md`.)
    pub read_only: bool,
    /// Some use the caller may make of the tool may be hard to undo.
    pub destructive: bool,
    /// Some use the caller may make of the tool may reach outside.
    pub open_world: bool,
}

/// A tool whose level and effect depend on its `action` input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionSpec {
    pub action: &'static str,
    pub level: Level,
    pub effect: Effect,
    pub reach: Reach,
}

/// One row of the tool table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: &'static str,
    /// The lowest level that sees this tool in a tool list.
    pub level: Level,
    /// The effect when the tool has no per-action rows.
    pub effect: Effect,
    /// The reach when the tool has no per-action rows.
    pub reach: Reach,
    /// Per-action level, effect and reach; empty for all tools but
    /// `alert_targets` and `file_link`.
    pub actions: &'static [ActionSpec],
}

impl ToolSpec {
    /// Level needed for this call. `action` is the call's `action` input, if any.
    /// An unknown action falls back to the strictest row so that it can never
    /// slip under a level check before input validation rejects it.
    pub fn level_for(&self, action: Option<&str>) -> Level {
        self.row(action).map_or(self.level, |row| row.level)
    }

    /// Effect of this call. Same fallback as [`ToolSpec::level_for`].
    pub fn effect_for(&self, action: Option<&str>) -> Effect {
        self.row(action).map_or(self.effect, |row| row.effect)
    }

    /// The three hints for a caller who may do as much as `may` (an inside
    /// caller may do everything: `Level::Full`). Read-only when every use
    /// that caller may make of the tool is a read; hard to undo or reaching
    /// outside when some use is. So `alert_targets` is read-only for a
    /// `view` connection, which may only list, and not for `full`.
    pub fn hints_for(&self, may: Level) -> Hints {
        let allowed: Vec<(Effect, Reach)> = if self.actions.is_empty() {
            vec![(self.effect, self.reach)]
        } else {
            self.actions
                .iter()
                .filter(|row| may.allows(row.level))
                .map(|row| (row.effect, row.reach))
                .collect()
        };
        Hints {
            read_only: allowed.iter().all(|(effect, _)| !effect.is_change()),
            destructive: allowed.iter().any(|(_, reach)| reach.hard_to_undo),
            open_world: allowed.iter().any(|(_, reach)| reach.reaches_outside),
        }
    }

    fn row(&self, action: Option<&str>) -> Option<ActionSpec> {
        if self.actions.is_empty() {
            return None;
        }
        action
            .and_then(|wanted| self.actions.iter().find(|row| row.action == wanted))
            .or_else(|| self.actions.iter().max_by_key(|row| row.level))
            .copied()
    }
}

const fn reach(hard_to_undo: bool, reaches_outside: bool) -> Reach {
    Reach { hard_to_undo, reaches_outside }
}

const fn read(name: &'static str, reach: Reach) -> ToolSpec {
    ToolSpec { name, level: Level::View, effect: Effect::Read, reach, actions: &[] }
}

const fn change(name: &'static str, reach: Reach) -> ToolSpec {
    ToolSpec { name, level: Level::Full, effect: Effect::Change, reach, actions: &[] }
}

const fn launch(name: &'static str, reach: Reach) -> ToolSpec {
    ToolSpec { name, level: Level::Full, effect: Effect::Launch, reach, actions: &[] }
}

// `list` reads. `add` and `test` may send to the outside address of a
// target. `remove` deletes a target and cannot bring it back.
const ALERT_TARGET_ACTIONS: &[ActionSpec] = &[
    ActionSpec { action: "list", level: Level::View, effect: Effect::Read, reach: reach(false, false) },
    ActionSpec { action: "add", level: Level::Full, effect: Effect::Change, reach: reach(false, true) },
    ActionSpec { action: "remove", level: Level::Full, effect: Effect::Change, reach: reach(true, false) },
    ActionSpec { action: "test", level: Level::Full, effect: Effect::Change, reach: reach(false, true) },
];

// `file_link` makes one-time addresses for the files of a session's folder.
// `status` asks what became of an upload: it reads what tenawa keeps in
// memory (and, for an upload into a session of a joined computer, asks that
// computer which sessions are hidden: a read too). `download` makes an address from which one file of the folder is
// fetched, and `upload` one by which a file is put into it: neither changes
// what a session, the engine or a setting holds, and what they hand out
// leaves this computer by that address (`upload` also writes a file where
// the address is used).
//
// The order of the rows matters: a call with a missing or unknown `action`
// is checked against the LAST row of the highest level
// ([`ToolSpec::level_for`]), and that row must be a change. All three rows
// are of `full`, so `status` (a read) comes BEFORE `download` and `upload`
// (changes) comes AFTER it: the last row of the highest level is a change,
// and the tool as a whole counts as a changing one.
const FILE_LINK_ACTIONS: &[ActionSpec] = &[
    ActionSpec { action: "status", level: Level::Full, effect: Effect::Read, reach: reach(false, false) },
    ActionSpec { action: "download", level: Level::Full, effect: Effect::Change, reach: reach(false, true) },
    ActionSpec { action: "upload", level: Level::Full, effect: Effect::Change, reach: reach(false, true) },
];

/// The 21 tools, in the order the product rules list them. Each `reach` is
/// `reach(hard_to_undo, reaches_outside)`.
pub const TOOLS: [ToolSpec; 21] = [
    read("overview", reach(false, false)),
    read("my_turn", reach(false, false)),
    read("look", reach(false, false)),
    read("whats_new", reach(false, false)),
    read("history", reach(false, false)),
    read("find_conversations", reach(false, false)),
    // Reads the address of `limits_url` when the settings name one.
    read("accounts", reach(false, true)),
    read("engine_functions", reach(false, false)),
    // Its own `reach` is not used: it has rows.
    ToolSpec {
        name: "alert_targets",
        level: Level::View,
        effect: Effect::Read,
        reach: reach(false, false),
        actions: ALERT_TARGET_ACTIONS,
    },
    // Text and keys go into a shell or an agent, which may do anything.
    change("say", reach(true, true)),
    change("press", reach(true, true)),
    // Cuts off what the agent was doing.
    change("stop_turn", reach(true, false)),
    // The one change that is easy to undo: `mute` again.
    change("mute", reach(false, false)),
    // Turned off, it lets a session whose window is gone end at the next tidy.
    change("keep_alive", reach(true, false)),
    // A new agent or shell can do anything, whatever it is told to start with.
    launch("start_session", reach(true, true)),
    launch("open_terminal", reach(true, true)),
    launch("new_project", reach(true, true)),
    launch("new_branch", reach(true, true)),
    change("end_session", reach(true, false)),
    // May call any function of the engine, which includes the ones that
    // change things; the table cannot tell which one a call names.
    change("engine_call", reach(true, true)),
    // One-time addresses for the files of a session's folder. Its own
    // `reach` is not used: it has rows, and no row is for a `view` caller.
    ToolSpec {
        name: "file_link",
        level: Level::Full,
        effect: Effect::Change,
        reach: reach(false, true),
        actions: FILE_LINK_ACTIONS,
    },
];

/// What may be done on Windows: one entry per tool, with the action for the
/// two tools that have per-action rows (`alert_targets`, `file_link`) and
/// `None` for every other tool. **Being in this table is the whole rule**: a
/// call passes when its tool (and action) is written here, whatever its effect.
///
/// Every call that is not listed is refused. `accounts` reads and is left out
/// on purpose: it sends a request to an address of the outside. `engine_call`
/// calls any function of the engine by name, so no entry here could say what it
/// does.
/// A tool added to [`TOOLS`] is refused on Windows until it is written here,
/// and a test fails until someone has decided.
///
/// `overview`, `look` and `whats_new` can forward a call to a joined computer
/// over the link. The service of Windows joins none (decision 0102), so that
/// has not had to be decided.
pub const WINDOWS_TOOLS: [(&str, Option<&str>); 22] = [
    ("overview", None),
    ("my_turn", None),
    ("look", None),
    ("whats_new", None),
    ("history", None),
    ("find_conversations", None),
    ("engine_functions", None),
    ("alert_targets", Some("list")),
    ("alert_targets", Some("add")),
    ("alert_targets", Some("remove")),
    ("alert_targets", Some("test")),
    ("mute", None),
    ("say", None),
    ("press", None),
    ("stop_turn", None),
    ("keep_alive", None),
    ("start_session", None),
    ("open_terminal", None),
    ("new_project", None),
    ("new_branch", None),
    ("end_session", None),
    ("file_link", Some("status")),
];

impl ToolSpec {
    /// Whether this call may run on Windows: it is in [`WINDOWS_TOOLS`].
    /// `action` is the call's `action` input, if any; for a tool without
    /// per-action rows it plays no part. A tool with rows passes only with an
    /// action that is written in the table: a missing or unknown one is not.
    pub fn allowed_on_windows(&self, action: Option<&str>) -> bool {
        let listed_as = if self.actions.is_empty() { None } else { action };
        WINDOWS_TOOLS.contains(&(self.name, listed_as))
    }

    /// Why a call that the table lets through is still refused on Windows for what
    /// it asks: an alert target of kind `channel` cannot be added there, because a
    /// channel is handed to a bridge that waits at the meeting of the service, and
    /// the service of Windows has none. `None`: nothing of that kind stands in the way.
    pub fn refused_input_on_windows(&self, action: Option<&str>, kind: Option<&str>) -> Option<&'static str> {
        (self.name == "alert_targets" && action == Some("add") && kind == Some("channel")).then_some(
            "A `channel` alert target is not supported on Windows: the service there has no meeting for a bridge to wait at.",
        )
    }

    /// Whether a list of tools for Windows (the one of stdio MCP and the one of
    /// an outside connection) holds this tool: the table [`WINDOWS_TOOLS`] allows
    /// the WHOLE tool, by one entry `(name, None)` or, for a tool with actions, by
    /// an entry for every one of them. A tool that is allowed for some action only
    /// (`file_link` with `status`) is not listed: file transfer is not offered on
    /// Windows, and over stdio nothing of `file_link` can work on any system. It
    /// is still answered when it is called by name, by the gate and only for
    /// that action ([`ToolSpec::allowed_on_windows`]). Nothing else decides what
    /// is listed there: this is the one reading of the table for the lists.
    pub fn listed_on_windows(&self) -> bool {
        WINDOWS_TOOLS.contains(&(self.name, None))
            || (!self.actions.is_empty()
                && self.actions.iter().all(|row| WINDOWS_TOOLS.contains(&(self.name, Some(row.action)))))
    }
}

/// The table row for a tool name.
pub fn tool(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.name == name)
}

/// The tools a connection at `level` sees in its tool list.
pub fn tools_for(level: Level) -> impl Iterator<Item = &'static ToolSpec> {
    TOOLS.iter().filter(move |spec| level.allows(spec.level))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn twenty_one_distinct_tools() {
        let names: HashSet<&str> = TOOLS.iter().map(|spec| spec.name).collect();
        assert_eq!(names.len(), 21);
    }

    #[test]
    fn view_sees_nine_tools_and_full_sees_all() {
        let view: Vec<&str> = tools_for(Level::View).map(|spec| spec.name).collect();
        assert_eq!(
            view,
            [
                "overview",
                "my_turn",
                "look",
                "whats_new",
                "history",
                "find_conversations",
                "accounts",
                "engine_functions",
                "alert_targets"
            ]
        );
        assert_eq!(tools_for(Level::Full).count(), 21);
    }

    #[test]
    fn alert_targets_depends_on_action() {
        let spec = tool("alert_targets").unwrap();
        assert_eq!(spec.level_for(Some("list")), Level::View);
        assert_eq!(spec.effect_for(Some("list")), Effect::Read);
        for action in ["add", "remove", "test"] {
            assert_eq!(spec.level_for(Some(action)), Level::Full);
            assert!(spec.effect_for(Some(action)).is_change());
        }
        // Unknown or missing action: strictest row, never the lenient one.
        assert_eq!(spec.level_for(Some("explode")), Level::Full);
        assert_eq!(spec.level_for(None), Level::Full);
    }

    /// `(read only, destructive, open world)`.
    type Triple = (bool, bool, bool);

    fn triple(hints: Hints) -> Triple {
        (hints.read_only, hints.destructive, hints.open_world)
    }

    #[test]
    fn the_hints_of_all_twenty_one_tools_at_both_levels_are_the_ones_the_owner_approved() {
        const READS: Triple = (true, false, false);
        const HARD_AND_OUTSIDE: Triple = (false, true, true);
        const HARD_AND_INSIDE: Triple = (false, true, false);
        // (name, for a caller who may do `view`, for one who may do `full`)
        let table: [(&str, Triple, Triple); 21] = [
            ("overview", READS, READS),
            ("my_turn", READS, READS),
            ("look", READS, READS),
            ("whats_new", READS, READS),
            ("history", READS, READS),
            ("find_conversations", READS, READS),
            ("accounts", (true, false, true), (true, false, true)),
            ("engine_functions", READS, READS),
            ("alert_targets", READS, HARD_AND_OUTSIDE),
            ("say", HARD_AND_OUTSIDE, HARD_AND_OUTSIDE),
            ("press", HARD_AND_OUTSIDE, HARD_AND_OUTSIDE),
            ("stop_turn", HARD_AND_INSIDE, HARD_AND_INSIDE),
            ("mute", (false, false, false), (false, false, false)),
            ("keep_alive", HARD_AND_INSIDE, HARD_AND_INSIDE),
            ("start_session", HARD_AND_OUTSIDE, HARD_AND_OUTSIDE),
            ("open_terminal", HARD_AND_OUTSIDE, HARD_AND_OUTSIDE),
            ("new_project", HARD_AND_OUTSIDE, HARD_AND_OUTSIDE),
            ("new_branch", HARD_AND_OUTSIDE, HARD_AND_OUTSIDE),
            ("end_session", HARD_AND_INSIDE, HARD_AND_INSIDE),
            ("engine_call", HARD_AND_OUTSIDE, HARD_AND_OUTSIDE),
            // A caller who may only view is not given a tool that has no row
            // for it: no use of it is allowed, so none of its hints is set
            // (and the tool is not in its tool list at all). `download` and
            // `upload` reach outside by the address they hand out.
            ("file_link", READS, (false, false, true)),
        ];
        let names: Vec<&str> = table.iter().map(|(name, ..)| *name).collect();
        let in_the_tool_table: Vec<&str> = TOOLS.iter().map(|spec| spec.name).collect();
        assert_eq!(names, in_the_tool_table, "every tool, once, in the order of the tool table");
        for (name, view, full) in table {
            let spec = tool(name).unwrap();
            assert_eq!(triple(spec.hints_for(Level::View)), view, "{name} for a caller who may view");
            assert_eq!(
                triple(spec.hints_for(Level::Full)),
                full,
                "{name} for a caller who may do everything"
            );
        }
    }

    #[test]
    fn each_action_of_file_link_has_its_level_effect_and_reach() {
        let spec = tool("file_link").unwrap();
        // (action, effect, reach): all three are of `full`; only `status` reads;
        // the two addresses reach outside, and none of them is hard to undo.
        let table = [
            ("status", Effect::Read, reach(false, false)),
            ("download", Effect::Change, reach(false, true)),
            ("upload", Effect::Change, reach(false, true)),
        ];
        assert_eq!(spec.actions.len(), table.len());
        for (action, effect, wanted) in table {
            let row = spec.actions.iter().find(|row| row.action == action).unwrap();
            assert_eq!(row.level, Level::Full, "{action}");
            assert_eq!(row.effect, effect, "{action}");
            assert_eq!(row.reach, wanted, "{action}");
            assert_eq!(spec.level_for(Some(action)), Level::Full, "{action}");
            assert_eq!(spec.effect_for(Some(action)), effect, "{action}");
        }
    }

    #[test]
    fn a_missing_or_unknown_action_of_file_link_is_checked_as_a_change() {
        // The last row of the highest level is the one such a call is checked
        // against, so that the order of the rows is a guard: a read last would
        // let a call without an action be counted as a read.
        let spec = tool("file_link").unwrap();
        for action in [None, Some("explode")] {
            assert_eq!(spec.level_for(action), Level::Full, "{action:?}");
            assert!(spec.effect_for(action).is_change(), "{action:?}");
        }
    }

    /// What a tool is on Windows: one answer for the whole tool, or one per
    /// action (a call without an action, or with an unknown one, is refused).
    enum OnWindows {
        Whole(bool),
        Actions(&'static [(&'static str, bool)]),
    }

    /// Decided by a person, tool by tool: nothing here is derived from
    /// [`TOOLS`] or from [`WINDOWS_TOOLS`], so that adding a tool or an
    /// action without a decision fails the test below.
    const DECIDED: [(&str, OnWindows); 21] = [
        ("overview", OnWindows::Whole(true)),
        ("my_turn", OnWindows::Whole(true)),
        ("look", OnWindows::Whole(true)),
        ("whats_new", OnWindows::Whole(true)),
        ("history", OnWindows::Whole(true)),
        ("find_conversations", OnWindows::Whole(true)),
        // Reads, but sends a request to an address of the outside.
        ("accounts", OnWindows::Whole(false)),
        ("engine_functions", OnWindows::Whole(true)),
        (
            "alert_targets",
            OnWindows::Actions(&[("list", true), ("add", true), ("remove", true), ("test", true)]),
        ),
        ("say", OnWindows::Whole(true)),
        ("press", OnWindows::Whole(true)),
        ("stop_turn", OnWindows::Whole(true)),
        ("mute", OnWindows::Whole(true)),
        ("keep_alive", OnWindows::Whole(true)),
        ("start_session", OnWindows::Whole(true)),
        ("open_terminal", OnWindows::Whole(true)),
        ("new_project", OnWindows::Whole(true)),
        ("new_branch", OnWindows::Whole(true)),
        ("end_session", OnWindows::Whole(true)),
        // Calls an engine function by name: the table cannot judge which.
        ("engine_call", OnWindows::Whole(false)),
        ("file_link", OnWindows::Actions(&[("status", true), ("download", false), ("upload", false)])),
    ];

    #[test]
    fn every_tool_and_action_is_either_allowed_on_windows_or_refused() {
        assert_eq!(TOOLS.len(), 21, "a tool was added or taken away: decide what it is on Windows");
        assert_eq!(DECIDED.len(), TOOLS.len());
        for spec in &TOOLS {
            let Some((_, decided)) = DECIDED.iter().find(|(name, _)| *name == spec.name) else {
                panic!("`{}` has no decision for Windows", spec.name);
            };
            match decided {
                OnWindows::Whole(allowed) => {
                    assert!(spec.actions.is_empty(), "`{}` has actions that nobody decided", spec.name);
                    assert_eq!(spec.allowed_on_windows(None), *allowed, "{}", spec.name);
                    // A tool without rows: the action of the call plays no part.
                    assert_eq!(spec.allowed_on_windows(Some("list")), *allowed, "{}", spec.name);
                }
                OnWindows::Actions(decisions) => {
                    let rows: Vec<&str> = spec.actions.iter().map(|row| row.action).collect();
                    let decided_rows: Vec<&str> = decisions.iter().map(|(action, _)| *action).collect();
                    assert_eq!(rows, decided_rows, "`{}`: every action needs a decision", spec.name);
                    for (action, allowed) in *decisions {
                        assert_eq!(spec.allowed_on_windows(Some(action)), *allowed, "{} {action}", spec.name);
                    }
                    // No action, or one nobody knows, is checked as the
                    // strictest row: a change.
                    for action in [None, Some("explode")] {
                        assert!(!spec.allowed_on_windows(action), "{} {action:?}", spec.name);
                    }
                }
            }
        }
    }

    #[test]
    fn a_tool_is_listed_on_windows_exactly_when_the_whole_tool_is_allowed_there() {
        for (name, decided) in &DECIDED {
            let spec = tool(name).unwrap();
            // A tool with actions is listed when every one of them is allowed.
            let whole = match decided {
                OnWindows::Whole(allowed) => *allowed,
                OnWindows::Actions(decisions) => decisions.iter().all(|(_, allowed)| *allowed),
            };
            assert_eq!(spec.listed_on_windows(), whole, "{name}");
        }
        let listed: Vec<&str> =
            TOOLS.iter().filter(|spec| spec.listed_on_windows()).map(|spec| spec.name).collect();
        assert_eq!(
            listed,
            [
                "overview",
                "my_turn",
                "look",
                "whats_new",
                "history",
                "find_conversations",
                "engine_functions",
                "alert_targets",
                "say",
                "press",
                "stop_turn",
                "mute",
                "keep_alive",
                "start_session",
                "open_terminal",
                "new_project",
                "new_branch",
                "end_session"
            ]
        );
    }

    #[test]
    fn what_passes_on_windows_is_exactly_these_rows() {
        // Every tool, and every action of the tools that have rows, asked of the gate's own question: what
        // passes is written out, so that a row added to the table by mistake fails here.
        let passing: Vec<(&str, Option<&str>)> = TOOLS
            .iter()
            .flat_map(|spec| {
                let actions: Vec<Option<&str>> = if spec.actions.is_empty() {
                    vec![None]
                } else {
                    spec.actions.iter().map(|row| Some(row.action)).collect()
                };
                actions
                    .into_iter()
                    .filter(|action| spec.allowed_on_windows(*action))
                    .map(|action| (spec.name, action))
            })
            .collect();
        assert_eq!(
            passing,
            [
                ("overview", None),
                ("my_turn", None),
                ("look", None),
                ("whats_new", None),
                ("history", None),
                ("find_conversations", None),
                ("engine_functions", None),
                ("alert_targets", Some("list")),
                ("alert_targets", Some("add")),
                ("alert_targets", Some("remove")),
                ("alert_targets", Some("test")),
                ("say", None),
                ("press", None),
                ("stop_turn", None),
                ("mute", None),
                ("keep_alive", None),
                ("start_session", None),
                ("open_terminal", None),
                ("new_project", None),
                ("new_branch", None),
                ("end_session", None),
                ("file_link", Some("status")),
            ]
        );
        // And every entry of the table is one of those: none names a tool or an action that is not there.
        assert_eq!(WINDOWS_TOOLS.len(), passing.len());
    }

    #[test]
    fn engine_call_and_accounts_are_refused_on_windows() {
        // `accounts` reads, and still sends a request to an address of the
        // outside. `engine_call` calls any function of the engine. Only that
        // neither is in the table keeps them out.
        let accounts = tool("accounts").unwrap();
        assert_eq!(
            accounts.effect_for(None),
            Effect::Read,
            "it reads: its effect is no reason to keep it out"
        );
        assert!(!accounts.allowed_on_windows(None));
        assert!(!tool("engine_call").unwrap().allowed_on_windows(None));
        // Whatever `action` a caller adds, a tool without rows stays refused.
        for name in ["accounts", "engine_call"] {
            assert!(!tool(name).unwrap().allowed_on_windows(Some("list")), "{name}");
        }
    }

    #[test]
    fn launches_are_the_four_creating_tools() {
        let launches: Vec<&str> =
            TOOLS.iter().filter(|spec| spec.effect.is_launch()).map(|spec| spec.name).collect();
        assert_eq!(launches, ["start_session", "open_terminal", "new_project", "new_branch"]);
        assert_eq!(tool("say").unwrap().level_for(None), Level::Full);
        assert_eq!(tool("look").unwrap().effect_for(None), Effect::Read);
        assert!(tool("nope").is_none());
    }
}
