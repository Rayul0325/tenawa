//! Setting words that several crates share.

use serde::{Deserialize, Serialize};

/// Whether tenawa starts an agent with its own "do not ask for permission"
/// option. What the agent then does is its own: its settings are not read.
/// There is no built-in default: the person chooses during setup, and a call
/// may override it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartMode {
    /// tenawa adds no such option.
    Ask,
    /// tenawa adds the agent's "do not ask for permission" option, if its
    /// definition has one.
    Bypass,
}

impl StartMode {
    /// The word used in settings.
    pub fn as_str(self) -> &'static str {
        match self {
            StartMode::Ask => "ask",
            StartMode::Bypass => "bypass",
        }
    }

    /// The mode for a settings word.
    pub fn parse(word: &str) -> Option<StartMode> {
        match word {
            "ask" => Some(StartMode::Ask),
            "bypass" => Some(StartMode::Bypass),
            _ => None,
        }
    }

    /// The mode for a per-call `bypass` value.
    pub fn from_bypass(bypass: bool) -> StartMode {
        if bypass { StartMode::Bypass } else { StartMode::Ask }
    }

    pub fn is_bypass(self) -> bool {
        self == StartMode::Bypass
    }
}

/// Who starts the engine when it is not running (the `engine_start` setting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EngineStart {
    /// The tenawa service starts it (`self`).
    #[serde(rename = "self")]
    Own,
    /// Something else, such as the Herdr app, starts it; tenawa only waits.
    #[serde(rename = "external")]
    External,
}

impl EngineStart {
    /// The word used in settings.
    pub fn as_str(self) -> &'static str {
        match self {
            EngineStart::Own => "self",
            EngineStart::External => "external",
        }
    }

    /// The value for a settings word.
    pub fn parse(word: &str) -> Option<EngineStart> {
        match word {
            "self" => Some(EngineStart::Own),
            "external" => Some(EngineStart::External),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_mode_words() {
        for mode in [StartMode::Ask, StartMode::Bypass] {
            assert_eq!(StartMode::parse(mode.as_str()), Some(mode));
            assert_eq!(serde_json::to_value(mode).unwrap(), mode.as_str());
        }
        assert_eq!(StartMode::parse("yolo"), None);
        assert_eq!(StartMode::from_bypass(true), StartMode::Bypass);
        assert_eq!(StartMode::from_bypass(false), StartMode::Ask);
        assert!(StartMode::Bypass.is_bypass());
        assert!(!StartMode::Ask.is_bypass());
    }

    #[test]
    fn engine_start_words() {
        for value in [EngineStart::Own, EngineStart::External] {
            assert_eq!(EngineStart::parse(value.as_str()), Some(value));
            assert_eq!(serde_json::to_value(value).unwrap(), value.as_str());
        }
        assert_eq!(EngineStart::Own.as_str(), "self");
        assert_eq!(EngineStart::parse("own"), None);
    }
}
