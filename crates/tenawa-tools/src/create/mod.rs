//! The tools that create: `start_session`, `open_terminal`, `new_project`,
//! `new_branch`, and the raw engine call `engine_call`.
//!
//! # What the four creating tools share
//!
//! - **A session they start is `opened`, has no parent and is therefore
//!   watched**: the engine terminal gets the label `tenawa.origin = opened`
//!   and is started with `no_parent`. Where the settings say that the Herdr
//!   app shows what tenawa opens (`Settings::shows_opened_in_herdr`: the key
//!   `herdr_show_opened`, else `engine_start = external`) it gets one more
//!   label, `herdr.space = tenawa`, which makes the app list it as a tab.
//! - **The prompt is data.** An agent is started from the argument vector
//!   `tenawa_agents::AgentSet::launch` builds, handed to the engine as an
//!   argument vector: the prompt is one element of it, with every character
//!   unchanged, and no shell ever reads it. It is in the vector only when
//!   the agent's definition takes this prompt at its start (the built-ins
//!   `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` take only one of several words, and `goose`, `amp`, `aider` and `crush` none): `prompt_sent` in the result
//!   says whether it was, and a caller sends a prompt that was not handed
//!   over with `say`. The texts of the three tools that start an agent say
//!   so too. The same holds for git: it is only ever run from an argument
//!   vector.
//! - **The agent's program is what starts.** The engine reads the first
//!   element of an argument vector as a template name when it has a template
//!   of that name, and would then run the template's command and type the
//!   prompt in as a message. A template cannot be named with a `/`, so a
//!   program named without a folder (`claude`, `codex`) is started on macOS
//!   and Linux as `/usr/bin/env <program> <arguments>`: the launcher runs the program it
//!   finds on the search path with the arguments unchanged, no shell is
//!   involved, and once it runs the program itself is what the engine sees
//!   in the foreground. A program named with a folder is started as it is.
//!   On Windows there is no launcher: tenawa finds the file in the service's
//!   search path and hands the engine its full path, and a `.cmd` or `.bat`
//!   file is never given the caller's words ([`Programs`], decision 0117).
//!   (`open_terminal` starts no program by name: it opens the engine's own
//!   shell and types the command into it.)
//! - **Nothing is guessed.** Without a `bypass` in the call the start mode
//!   of the settings is used, and when none was chosen the call is
//!   `invalid_input`; the same for the agent and the default agent, and for
//!   `new_project` without a `root` and without a projects folder.
//! - **A call that fails has made nothing.** Everything that can be checked
//!   is checked before anything is made (the agent, the start mode, the
//!   folders, the branch name). When a later step fails, what this call made
//!   is undone: the folder of `new_project` is removed, the work folder and
//!   the new branch of `new_branch` are removed, the terminal of
//!   `open_terminal` whose command could not be typed is ended and removed.
//!   The one case that cannot be made clean: the engine did not answer the
//!   start in time (`timeout`). A session may then be running, so nothing is
//!   pulled away under it; the message names what was left. And when the
//!   undoing itself fails, the message names what could not be undone.
//! - **`host`** naming another computer hands the whole call over to it;
//!   without one the work is done on the computer that received the call.
//!
//! # The home folder
//!
//! A folder input may start with `~/`: the home folder of the computer that
//! does the work. Libraries never read the environment, so the entry point
//! passes the home folder in: [`tools_with_home`]. The set made by [`tools`]
//! does not know it: there `~/…` is `invalid_input` (a full path works), and
//! `open_terminal` without a `folder` opens where the engine opens it.
//!
//! # Folders and git
//!
//! Folders are looked at and made directly (this computer's own disk). git
//! is run through the engine's `machine.exec`, which runs a short program on
//! this computer with the login environment and gives back its exit code and
//! output: tenawa starts no program itself and needs no search path of its
//! own.
//!
//! # `engine_call`
//!
//! The function and its arguments go to the engine as given and its answer
//! comes back as given. Refused are the functions [`crate::engine_api`]
//! excludes (`excluded`) and functions the engine does not list
//! (`unknown_function`). For an outside caller a hidden session does not
//! exist: an argument that names one (`terminal`, `parent`, `caller`; by
//! address, `<host>/<address>` or name) is answered `not_found` in the
//! engine's own words without the engine being called, records of hidden
//! sessions are dropped from every list in the answer, a record's `parent`
//! or `from` naming one is blanked, and an answer that is itself the record
//! of one is `not_found`.
//!
//! The limit of hiding, as the product rules state it: a `full` connection
//! can open a terminal and run commands, so it can get around hiding if it
//! sets out to.

mod engine_call;
mod exec;
mod folders;
mod new_branch;
mod new_project;
mod open_terminal;
mod programs;
mod session;
mod start_session;
pub mod words;

use crate::SharedTool;
use folders::Home;
pub use programs::Programs;
use std::path::PathBuf;
use std::sync::Arc;

/// The tools of this module, not knowing the home folder of this computer
/// (see the module documentation).
pub fn tools() -> Vec<SharedTool> {
    built(&Home::unknown(), &Programs::unix())
}

/// The tools of this module for a computer whose home folder is `home`
/// (what `~/…` in a folder input stands for).
pub fn tools_with_home(home: impl Into<PathBuf>) -> Vec<SharedTool> {
    built(&Home::known(home.into()), &Programs::unix())
}

/// The tools of this module for a computer that starts programs as `programs`
/// says, with its home folder when it is known.
pub fn tools_for(programs: &Programs, home: Option<PathBuf>) -> Vec<SharedTool> {
    let home = home.map_or_else(Home::unknown, Home::known);
    built(&home, programs)
}

fn built(home: &Home, programs: &Programs) -> Vec<SharedTool> {
    let home = home.clone().by(programs.system());
    vec![
        Arc::new(start_session::StartSession { home: home.clone(), programs: programs.clone() }),
        Arc::new(open_terminal::OpenTerminal { home: home.clone() }),
        Arc::new(new_project::NewProject { home: home.clone(), programs: programs.clone() }),
        Arc::new(new_branch::NewBranch {
            home,
            programs: programs.clone(),
            one_at_a_time: tokio::sync::Mutex::new(()),
        }),
        Arc::new(engine_call::EngineCall),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The description of `start_session` names every built-in agent whose
    /// definition holds a prompt back at the start: the ones that take none
    /// (`prompt_args` empty) and the ones that take only a prompt of several
    /// words (`prompt_at_start = "several_words"`). The lists are read from the
    /// built-in definitions, so a new built-in with either property fails here
    /// until the text names it.
    #[test]
    fn the_start_session_text_names_every_builtin_that_holds_a_prompt_back() {
        let tools = tools();
        let about = tools.iter().find(|tool| tool.name() == "start_session").unwrap().about();
        let agents = tenawa_agents::AgentSet::builtin();
        let mut named = 0;
        for agent in agents.agents() {
            let definition = &agent.definition;
            let holds_back = definition.prompt_args.is_empty()
                || definition.prompt_at_start == tenawa_agents::PromptAtStart::SeveralWords;
            if holds_back {
                named += 1;
                assert!(
                    about.contains(&format!("`{}`", definition.name)),
                    "the text of `start_session` does not name `{}`, which holds a prompt back: {about}",
                    definition.name
                );
            } else {
                assert!(
                    !about.contains(&format!("`{}`", definition.name)),
                    "the text of `start_session` names `{}`, which takes every prompt: {about}",
                    definition.name
                );
            }
        }
        assert!(named >= 13, "{named}");
    }

    /// An agent whose definition does not take the prompt at its start (the
    /// built-ins `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` take only one of several words, and `goose`, `amp`, `aider` and `crush` none) runs without it,
    /// and only `prompt_sent` says so. A caller
    /// reads these texts on every call. What is checked is words, not
    /// meaning: each of the six texts has a sentence with "only when" and
    /// "start" in it, names where the result says it and `say`, and does not
    /// have the sentence these texts once had.
    #[test]
    fn each_text_about_the_prompt_has_only_when_beside_the_start_and_names_prompt_sent_and_say() {
        let tools = tools();
        for (name, where_it_says) in [
            ("start_session", "`prompt_sent`"),
            ("new_project", "`session.prompt_sent`"),
            ("new_branch", "`session.prompt_sent`"),
        ] {
            let tool = tools.iter().find(|tool| tool.name() == name).unwrap();
            let input = tool.input();
            let prompt = input.params().iter().find(|param| param.name == "prompt").unwrap().about;
            let about = tool.about();
            for (what, text) in [("the `prompt` input", prompt), ("the description", about)] {
                assert!(
                    !text.contains("passed on unchanged"),
                    "{what} of `{name}` promises the prompt: {text}"
                );
                let conditional = text.split(". ").find(|sentence| sentence.contains("only when"));
                assert!(
                    conditional.is_some_and(|sentence| sentence.contains("start")),
                    "{what} of `{name}` has no sentence with \"only when\" and the start: {text}"
                );
                assert!(
                    text.contains(where_it_says),
                    "{what} of `{name}` does not name {where_it_says}: {text}"
                );
                assert!(text.contains("`say`"), "{what} of `{name}` does not say how to send it: {text}");
            }
        }
    }
}
