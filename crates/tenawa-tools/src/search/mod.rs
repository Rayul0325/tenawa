//! The tools that look things up outside the engine: `find_conversations`
//! and `accounts`.
//!
//! - `find_conversations` finds words in the conversation logs the agents of
//!   every computer keep (`tenawa_agents::search_across` reads them).
//!   A result names the conversation and the folder it ran in, never the
//!   account folder or the file the log is in. Hiding does not apply: it is
//!   about running terminals only.
//! - `accounts` gives the account limits: what the address in the setting
//!   `limits_url` returns, unchanged, or else what can be read directly
//!   (`tenawa_agents::read_limits`), or else `unknown`.
//!
//! # Setting the tools up
//!
//! The tools need two things no [`crate::Call`] carries: the home folder
//! (agent definitions name their logs as `~/...`) and the way to fetch the
//! limits address. [`tools_with`] takes both in a [`Setup`]; the entry point
//! passes the home folder it read from its environment.
//!
//! [`tools`] is the same with nothing passed in: limits are fetched over
//! HTTP ([`HttpFetch`]), and no home folder is known, so a definition whose
//! logs are under `~` (both built-in ones) cannot be read. On such a setup
//! `find_conversations` lists this computer with `ok: false` and `accounts`
//! says `unknown`.
//!
//! # What these tools contact
//!
//! Only the address in `limits_url`, with one GET, because the owner put it
//! there. Redirects are not followed and no proxy setting is read, so no
//! other address is ever contacted. A direct reading opens files the agents
//! left on this computer and nothing else: no sign-in data, no provider, no
//! agent is started.

mod accounts;
mod fetch;
mod find;
mod since;
mod work;

pub use fetch::{FetchError, HttpFetch, LIMITS_TIME_LIMIT, LimitsFetch, MAX_LIMITS_BYTES};

use crate::SharedTool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tenawa_agents::AgentDefinition;

/// How long the search of one computer's logs may take, and how long
/// another computer is waited for, unless [`Setup::search_time`] says
/// otherwise. Shorter than the time limit of a call, so that a slow
/// computer costs its own part of the answer and not the whole answer.
pub const DEFAULT_SEARCH_TIME: Duration = Duration::from_secs(20);

/// What the tools of this module are given when they are made.
#[derive(Clone)]
pub struct Setup {
    home: Option<PathBuf>,
    fetch: Arc<dyn LimitsFetch>,
    search_time: Duration,
}

impl Setup {
    /// No home folder, limits fetched over HTTP, [`DEFAULT_SEARCH_TIME`].
    pub fn new() -> Setup {
        Setup { home: None, fetch: Arc::new(HttpFetch::new()), search_time: DEFAULT_SEARCH_TIME }
    }

    /// The home folder of this computer's owner: what `~` in an agent
    /// definition stands for.
    #[must_use]
    pub fn home(mut self, home: impl Into<PathBuf>) -> Setup {
        self.home = Some(home.into());
        self
    }

    /// How the limits address is fetched (tests pass a fake).
    #[must_use]
    pub fn fetch(mut self, fetch: Arc<dyn LimitsFetch>) -> Setup {
        self.fetch = fetch;
        self
    }

    /// How long reading this computer's files may take, and how long
    /// another computer is waited for. Keep it below the time limit of a
    /// call ([`crate::DEFAULT_TIME_LIMIT`]).
    #[must_use]
    pub fn search_time(mut self, time: Duration) -> Setup {
        self.search_time = time;
        self
    }
}

impl Default for Setup {
    fn default() -> Self {
        Setup::new()
    }
}

impl std::fmt::Debug for Setup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Setup")
            .field("home", &self.home.is_some())
            .field("search_time", &self.search_time)
            .finish_non_exhaustive()
    }
}

/// The tools of this module as they come without a setup (see the module
/// documentation for what that leaves out).
pub fn tools() -> Vec<SharedTool> {
    tools_with(Setup::new())
}

/// The tools of this module, set up with `setup`.
pub fn tools_with(setup: Setup) -> Vec<SharedTool> {
    vec![
        Arc::new(find::FindConversations { home: setup.home.clone(), time: setup.search_time }),
        Arc::new(accounts::Accounts { home: setup.home, fetch: setup.fetch, time: setup.search_time }),
    ]
}

/// The home folder to resolve `definition`'s log folder against: the one
/// that was passed in, or, for a definition that names a full path, any
/// (it is not used). `None` when the logs are under `~` and no home folder
/// is known.
fn home_for(definition: &AgentDefinition, home: Option<&Path>) -> Option<PathBuf> {
    let under_home = definition.history.as_ref().is_some_and(|history| history.path.starts_with('~'));
    match home {
        Some(home) => Some(home.to_path_buf()),
        None => (!under_home).then(|| PathBuf::from("/")),
    }
}
