//! tenawa shared vocabulary: names, paths, error codes, levels, tool table,
//! engine labels and versions.
//!
//! Everything here is fixed by the product rules and shared by every other
//! crate. It holds no I/O and no behavior beyond lookups.

pub mod descriptor;
pub mod engine;
pub mod error;
pub mod level;
pub mod modes;
pub mod names;
pub mod service_pipe;
pub mod system;
pub mod tools;

pub use error::{ErrorCode, ToolError, ToolResult};
pub use level::{CallerKind, Level};
pub use modes::{EngineStart, StartMode};
pub use system::System;
pub use tools::{ActionSpec, Effect, Hints, Reach, TOOLS, ToolSpec};
