//! The one question the session rules ask the agent definitions.

/// Finds the agent definition a foreground program belongs to.
///
/// Implemented for closures and functions of the same shape, so a caller can
/// pass `&|program: &str, argv: &[String]| defs.agent_for(program, argv)`.
pub trait AgentLookup {
    /// The name of the agent definition matching `program` (the program's file
    /// name as the OS has it) started with `argv`, or `None` when no
    /// definition matches.
    fn agent_for(&self, program: &str, argv: &[String]) -> Option<String>;
}

impl<F> AgentLookup for F
where
    F: Fn(&str, &[String]) -> Option<String>,
{
    fn agent_for(&self, program: &str, argv: &[String]) -> Option<String> {
        self(program, argv)
    }
}
