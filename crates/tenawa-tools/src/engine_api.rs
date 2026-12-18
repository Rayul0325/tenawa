//! What tenawa knows about the engine's functions beyond what the engine
//! says itself: which ones a raw engine call refuses, and whether a function
//! changes something.
//!
//! This is the one place for both. `engine_functions` shows them
//! (`excluded`, `changes`); `engine_call` refuses the excluded ones.
//!
//! # Excluded functions
//!
//! | Function | Why |
//! |---|---|
//! | `server.stop`, `server.restart` | They stop or restart the engine, and with it every terminal of this computer. |
//! | `terminal.attach` | A stream, not one question and one answer. |
//! | `events.subscribe` | A stream, not one question and one answer. |
//!
//! # `changes`
//!
//! `false` for a function that only reads: `hello`, `server.status`,
//! `templates.list`, `terminal.list`, `terminal.get`, `terminal.read`,
//! `terminal.wait`, `file.read`, `doc.get`, `events.subscribe`,
//! `machine.list`, `rpc.discover`. `true` for every other function,
//! including one this table does not know (a newer engine): a function is
//! taken to change something until it is known not to.
//!
//! (`terminal.read` with history may scroll a full-screen program and put
//! its view back, as the engine documents; it still only reads.)

use tenawa_engine::NEVER_CALLED;

/// Why a raw engine call refuses a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exclusion {
    /// It stops or restarts the engine.
    StopsEngine,
    /// It cannot work as one question and one answer.
    NotOneAnswer,
}

impl Exclusion {
    /// One sentence for the caller.
    pub fn reason(self) -> &'static str {
        match self {
            Exclusion::StopsEngine => {
                "It stops or restarts the engine; do that on the computer itself, not through tenawa."
            }
            Exclusion::NotOneAnswer => "It is a stream; it cannot be used as one question and one answer.",
        }
    }
}

/// The functions that cannot work as one question and one answer.
pub const NOT_ONE_ANSWER: [&str; 2] = ["terminal.attach", "events.subscribe"];

/// The functions known to only read.
pub const READ_ONLY: [&str; 12] = [
    "hello",
    "server.status",
    "templates.list",
    "terminal.list",
    "terminal.get",
    "terminal.read",
    "terminal.wait",
    "file.read",
    "doc.get",
    "events.subscribe",
    "machine.list",
    "rpc.discover",
];

/// Whether (and why) a raw engine call refuses `function`.
pub fn exclusion(function: &str) -> Option<Exclusion> {
    excluded_functions().into_iter().find(|(name, _)| *name == function).map(|(_, why)| why)
}

/// Every excluded function with its reason.
pub fn excluded_functions() -> Vec<(&'static str, Exclusion)> {
    let stops = NEVER_CALLED.into_iter().map(|function| (function, Exclusion::StopsEngine));
    let streams = NOT_ONE_ANSWER.into_iter().map(|function| (function, Exclusion::NotOneAnswer));
    stops.chain(streams).collect()
}

/// Whether `function` changes something (the `changes` flag of
/// `engine_functions`).
pub fn changes(function: &str) -> bool {
    !READ_ONLY.contains(&function)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_functions_that_stop_or_restart_the_engine_are_excluded() {
        assert_eq!(exclusion("server.stop"), Some(Exclusion::StopsEngine));
        assert_eq!(exclusion("server.restart"), Some(Exclusion::StopsEngine));
        for function in NEVER_CALLED {
            assert_eq!(exclusion(function), Some(Exclusion::StopsEngine), "{function}");
        }
    }

    #[test]
    fn the_streams_are_excluded() {
        assert_eq!(exclusion("terminal.attach"), Some(Exclusion::NotOneAnswer));
        assert_eq!(exclusion("events.subscribe"), Some(Exclusion::NotOneAnswer));
    }

    #[test]
    fn everything_else_can_be_called() {
        for function in ["terminal.send", "terminal.list", "server.status", "machine.exec", "brand.new"] {
            assert_eq!(exclusion(function), None, "{function}");
        }
    }

    #[test]
    fn the_list_of_excluded_functions_is_complete() {
        let listed = excluded_functions();
        let names: Vec<&str> = listed.iter().map(|(function, _)| *function).collect();
        assert_eq!(names, ["server.stop", "server.restart", "terminal.attach", "events.subscribe"]);
        for (function, why) in listed {
            assert_eq!(exclusion(function), Some(why));
            assert!(why.reason().ends_with('.'));
        }
    }

    #[test]
    fn reading_functions_do_not_change_anything() {
        for function in [
            "hello",
            "server.status",
            "templates.list",
            "terminal.list",
            "terminal.get",
            "terminal.read",
            "terminal.wait",
            "file.read",
            "doc.get",
            "events.subscribe",
            "machine.list",
            "rpc.discover",
        ] {
            assert!(!changes(function), "{function}");
        }
        assert_eq!(READ_ONLY.len(), 12);
    }

    #[test]
    fn every_other_function_changes_something_also_one_nobody_knows() {
        for function in [
            "server.stop",
            "server.restart",
            "terminal.run",
            "terminal.kill",
            "terminal.rm",
            "terminal.keep",
            "terminal.label",
            "terminal.attach",
            "terminal.send",
            "terminal.keys",
            "terminal.interrupt",
            "terminal.put",
            "machine.exec",
            "file.write",
            "file.edit",
            "doc.set",
            "machine.add",
            "machine.connect",
            "machine.rename",
            "machine.rm",
            "brand.new",
        ] {
            assert!(changes(function), "{function}");
        }
    }
}
