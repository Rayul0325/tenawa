//! `new_branch`: a work folder (git worktree) on a branch next to the
//! repository, and an agent started in it.
//!
//! The steps, in this order, so that a refusal comes before anything is made:
//!
//! 1. the agent and the start mode are settled;
//! 2. `repo` must be a folder (`folder_missing`) inside a git repository
//!    (`not_git`); the main folder of that repository is found, also when
//!    `repo` is one of its other work folders or a folder inside one;
//! 3. `branch` must be a name git takes (`invalid_input`);
//! 4. the new folder is `<main folder>-<branch, / as ->` beside the main
//!    folder, and nothing may be there yet (`folder_exists`);
//! 5. a branch of that name that already exists is used as it is; otherwise
//!    a new one starts at the commit `repo` is on;
//! 6. git makes the work folder (what git refuses is `invalid_input` in
//!    git's words, for example a branch that is open in another folder);
//!    when it refuses, what it left is taken back;
//! 7. the agent is started in it. When that fails the work folder is
//!    removed again, and so is the branch if this call made it and it still
//!    points at the commit it was made from (so nothing can be lost).
//!
//! Steps 4 to 6, and the taking back at the end of 7, run one call at a
//! time (see [`NewBranch`]), so that a call that lost undoes nothing of the
//! call that won.

use super::exec::{Ran, ran};
use super::folders::{Home, MAX_FOLDER_CHARS, already_there, must_be_there, shown, taken};
use super::programs::Programs;
use super::session::{
    AGENT, PROMPT, agent_started, handed_over, left_in_place, noted, planned, sentence, session_json,
    the_command_prompt_reads, without_the_folder,
};
use super::words;
use crate::input::invalid;
use crate::read::MAX_HOST_CHARS;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Place, Tool};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tenawa_core::{ErrorCode, System, ToolError, ToolResult};
use tenawa_engine::{Engine, ProgramFile};

/// The longest branch name an input may carry, in characters.
const MAX_BRANCH_CHARS: usize = 200;
/// How long a git command that only looks may take.
const LOOK_LIMIT: Duration = Duration::from_secs(10);
/// How long making or removing a work folder may take (a large repository
/// is checked out into it).
const MAKE_LIMIT: Duration = Duration::from_secs(120);
/// Every step at its limit still fits (each with the few seconds the
/// engine gets to answer): four looks, the making, the start with its
/// look at the launcher, and undoing (the terminal, a removal and two short
/// commands about the branch). The time a call waits for other calls of the
/// tool to let go of the lock is not in it: a call that waits behind slow
/// ones can end in this limit, as a `timeout`.
const TIME_LIMIT: Duration = Duration::from_secs(400);

/// The tool holds the lock of its calls: a service has one tool of this name
/// (`create::tools_with_home` builds it once), and the command line and the
/// stdio entrance reach the tool through the service.
///
/// A call holds `one_at_a_time` from before it looks whether the work
/// folder is taken until git has answered the making and, when git refused,
/// until the refusal has been taken back; the taking back after an agent
/// that could not be started holds it again for its own duration. It does
/// not hold it while the agent is started. So a second call for the same
/// branch, or for another branch whose folder has the same name (`a/b` and
/// `a-b`), sees the folder the first one made and answers `folder_exists`;
/// it never undoes what the first one made.
///
/// The git commands keep their own time limits, so the lock is always let
/// go; a call that waits behind slow ones may end in the tool's own
/// `timeout`. Only calls of this tool in this service wait for each other,
/// whatever repository they are about.
pub(crate) struct NewBranch {
    pub(crate) home: Home,
    pub(crate) programs: Programs,
    pub(crate) one_at_a_time: tokio::sync::Mutex<()>,
}

impl Tool for NewBranch {
    fn name(&self) -> &'static str {
        "new_branch"
    }

    fn about(&self) -> &'static str {
        "Make a work folder (git worktree) for a branch next to a repository, named `<repository folder>-<branch>`, and start an agent in it. A branch that does not exist yet is made from the repository's current commit. A prompt is handed to the agent at its start only when the agent can take it there: `session.prompt_sent` in the result says whether it was. If it is false although you gave a prompt, the agent runs without it: send the prompt with `say`."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional(
                "host",
                Kind::text(MAX_HOST_CHARS),
                "The computer to make it on. Left out: the one that received the request.",
            )
            .required(
                "repo",
                Kind::text(MAX_FOLDER_CHARS),
                "A folder of the git repository: a full path, or `~/…` for the home folder of that computer.",
            )
            .required(
                "branch",
                Kind::text(MAX_BRANCH_CHARS),
                "The branch. In the folder's name every `/` becomes `-`.",
            )
            .optional(
                "agent",
                AGENT,
                "The agent definition's name. Left out: the default agent of the settings.",
            )
            .optional(
                "prompt",
                PROMPT,
                "The first instruction for the agent. It is handed over unchanged at the start only when the agent's definition takes it there: `session.prompt_sent` in the result says whether it was. When that is false, send the prompt with `say` once the session is ready.",
            )
    }

    fn time_limit(&self) -> Duration {
        TIME_LIMIT
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if let Place::Elsewhere(host) = call.place(input.text("host"))? {
                return handed_over(call, &host, &input).await;
            }
            call.aim_at(Some(call.host()), None);
            let planned = planned(call, &input, false, &self.programs)?;
            let repo = self.home.resolve("repo", input.required_text("repo")?)?;
            // The work folder is made beside the repository, and git gets its path as an argument.
            if self.programs.system() == System::Windows && the_command_prompt_reads(&shown(&repo)) {
                return Err(unreadable_path());
            }
            must_be_there(&repo)?;
            let branch = input.required_text("branch")?;
            // Before git is run with it: the name is an argument on git's command line.
            if self.programs.system() == System::Windows && the_command_prompt_reads(branch) {
                return Err(invalid(
                    "On Windows a `branch` that holds `&`, `|`, `<`, `>`, `^`, `%`, `!`, a double quote or a line break is refused: the name is an argument on git's command line, and what stands in front of git may hand it to the command prompt, which would read it as a command. Nothing was started.",
                ));
            }
            let program = git_program(&self.programs)?;
            let git = Git { engine: call.engine(), folder: &repo, program: &program };

            let main = git.main_folder().await?;
            git.takes_branch_name(branch).await?;
            let folder = beside(&main, branch)?;
            // The main folder is as git named it, which need not be what `repo` said.
            if self.programs.system() == System::Windows && the_command_prompt_reads(&shown(&folder)) {
                return Err(unreadable_path());
            }

            let one_at_a_time = self.one_at_a_time.lock().await;
            if taken(&folder) {
                return Err(already_there(&folder));
            }
            // The commit a new branch starts at; `None` for a branch that is there.
            let start = if git.has_branch(branch).await? { None } else { Some(git.commit().await?) };

            let made = git.add_work_folder(&folder, branch, start.as_deref()).await;
            let new_branch = start.as_deref().map(|commit| (branch, commit));
            match made {
                Ok(made) if made.ok() => {}
                refused => {
                    // git removes what it half made; this covers what it left.
                    git.undo(&folder, new_branch).await;
                    return Err(match refused {
                        Ok(made) => invalid(format!(
                            "git could not make a work folder for `branch` \"{branch}\": {}",
                            sentence(made.said())
                        )),
                        Err(error) => error,
                    });
                }
            }
            drop(one_at_a_time);

            match agent_started(call, &planned, &folder, None).await {
                Ok(terminal) => Ok(json!({
                    "folder": shown(&folder),
                    "branch": branch,
                    "session": session_json(call, &terminal, &planned.launch, &folder),
                })),
                Err(not_started) if not_started.may_run => {
                    Err(left_in_place(not_started.error, &format!("The work folder {}", shown(&folder))))
                }
                Err(not_started) => {
                    let mut error = not_started.error;
                    let left = {
                        let _undoing = self.one_at_a_time.lock().await;
                        git.undo(&folder, new_branch).await
                    };
                    if !left.is_empty() {
                        error = noted(error, &format!("Not undone: {}.", left.join(", ")));
                    }
                    Err(error)
                }
            }
        })
    }
}

/// The refusal of Windows for a repository whose path, or whose work folder beside it, holds a
/// character the command prompt reads. The path is not said.
fn unreadable_path() -> ToolError {
    invalid(
        "On Windows no work folder is made when the path of the repository (or of the folder it would get beside it) holds `&`, `|`, `<`, `>`, `^`, `%`, `!`, a double quote or a line break: git gets that path as an argument, and what stands in front of git may hand it to the command prompt, which would read it as a command. Nothing was made.",
    )
}

/// The git this computer runs. On Windows the full path of the `git.exe` of the
/// service's search path, so that a file of that name in the repository is never
/// what runs, and never a batch file, which would read the branch name as the
/// command prompt does.
fn git_program(programs: &Programs) -> ToolResult<String> {
    match programs.file_of("git.exe") {
        None => Ok("git".to_string()),
        Some(Ok(ProgramFile::Native(path))) => Ok(path.display().to_string()),
        Some(_) => Err(ToolError::new(
            ErrorCode::EngineError,
            "cannot make a branch: `git.exe` is not on the service's search path.",
        )
        .with_engine_kind(Some(words::PROGRAM_NOT_FOUND))),
    }
}

/// git, run in one folder through the engine, always from an argument vector.
struct Git<'a> {
    engine: &'a dyn Engine,
    folder: &'a Path,
    program: &'a str,
}

impl Git<'_> {
    async fn git(&self, args: &[&str], limit: Duration) -> ToolResult<Ran> {
        let mut argv = vec![self.program];
        argv.extend_from_slice(args);
        ran(self.engine, &argv, self.folder, limit)
            .await
            .map_err(|error| without_the_folder(error, self.program, "git.exe"))
    }

    /// The main folder of the repository this folder belongs to: `not_git`
    /// when it belongs to none.
    async fn main_folder(&self) -> ToolResult<PathBuf> {
        let listed = self.git(&["worktree", "list", "--porcelain"], LOOK_LIMIT).await?;
        // The first work folder git lists is the main one.
        let main = listed.stdout.lines().find_map(|line| line.strip_prefix("worktree ")).map(PathBuf::from);
        match main {
            Some(main) if listed.ok() => Ok(spelled_like(self.folder, main)),
            _ => Err(ToolError::new(
                ErrorCode::NotGit,
                format!("{} is not in a git repository (git: {}).", shown(self.folder), listed.said()),
            )),
        }
    }

    /// `invalid_input` unless git takes `branch` as a branch name.
    async fn takes_branch_name(&self, branch: &str) -> ToolResult<()> {
        // A leading `-` would be read as an option by git's commands.
        let plain = !branch.starts_with('-') && !branch.contains('\0');
        if plain && self.git(&["check-ref-format", &reference(branch)], LOOK_LIMIT).await?.ok() {
            return Ok(());
        }
        Err(invalid(format!("`branch` is not a branch name git takes: \"{}\".", branch.replace('\0', "\\0"))))
    }

    async fn has_branch(&self, branch: &str) -> ToolResult<bool> {
        Ok(self.git(&["show-ref", "--verify", "--quiet", &reference(branch)], LOOK_LIMIT).await?.ok())
    }

    /// The commit this folder is on: `invalid_input` when the repository
    /// has none yet.
    async fn commit(&self) -> ToolResult<String> {
        let head = self.git(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], LOOK_LIMIT).await?;
        let commit = head.stdout.trim();
        if head.ok() && !commit.is_empty() {
            return Ok(commit.to_string());
        }
        Err(invalid(format!(
            "The repository at `repo` {} has no commit yet, so a new branch has nothing to start from.",
            shown(self.folder)
        )))
    }

    /// `git worktree add`: on a new branch starting at `start`, or on the
    /// branch that is there.
    async fn add_work_folder(&self, folder: &Path, branch: &str, start: Option<&str>) -> ToolResult<Ran> {
        let folder = shown(folder);
        match start {
            Some(commit) => self.git(&["worktree", "add", "-b", branch, &folder, commit], MAKE_LIMIT).await,
            None => self.git(&["worktree", "add", &folder, branch], MAKE_LIMIT).await,
        }
    }

    /// Take back what this call made: the work folder, and the branch
    /// `(name, commit it was made from)`. Returns what could not be undone.
    ///
    /// Only git removes the folder, and git refuses one that is not a work
    /// folder of this repository: a folder somebody else put there is never
    /// deleted. The branch is deleted only while it still points at the
    /// commit it was made from: deleting it then loses nothing, whoever
    /// made it.
    async fn undo(&self, folder: &Path, new_branch: Option<(&str, &str)>) -> Vec<String> {
        let mut left = Vec::new();
        let _ = self.git(&["worktree", "remove", "--force", &shown(folder)], MAKE_LIMIT).await;
        if taken(folder) {
            left.push(format!("the work folder {}", shown(folder)));
        }
        if let Some((branch, commit)) = new_branch {
            let now = self.git(&["rev-parse", "--verify", "--quiet", &reference(branch)], LOOK_LIMIT).await;
            let untouched = now.as_ref().is_ok_and(|now| now.ok() && now.stdout.trim() == commit);
            let deleted = if untouched {
                self.git(&["branch", "-D", branch], LOOK_LIMIT).await.is_ok_and(|deleted| deleted.ok())
            } else {
                // Not there, or moved on since: nothing of this call's to take back.
                now.is_ok()
            };
            if !deleted {
                left.push(format!("the branch {branch}"));
            }
        }
        left
    }
}

/// The full name of a local branch.
fn reference(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

/// The main folder as the caller spelled it when `given` is that folder
/// (git prints the path with every link resolved), else as git printed it.
fn spelled_like(given: &Path, main: PathBuf) -> PathBuf {
    match (std::fs::canonicalize(given), std::fs::canonicalize(&main)) {
        (Ok(given_real), Ok(main_real)) if given_real == main_real => given.to_path_buf(),
        _ => main,
    }
}

/// The work folder for `branch`: beside the main folder, named
/// `<main folder>-<branch>` with every `/` of the branch as `-`.
fn beside(main: &Path, branch: &str) -> ToolResult<PathBuf> {
    match (main.parent(), main.file_name()) {
        (Some(parent), Some(name)) => {
            Ok(parent.join(format!("{}-{}", name.to_string_lossy(), branch.replace('/', "-"))))
        }
        _ => Err(invalid(format!(
            "The repository at `repo` {} has no folder beside it to make a work folder in.",
            shown(main)
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_work_folder_is_beside_the_main_folder_and_named_after_it_and_the_branch() {
        let beside_ = |main: &str, branch: &str| beside(Path::new(main), branch).map(|path| shown(&path));
        // The name joined to the folder with the separator of this system.
        let in_w = |name: &str| shown(&Path::new("/w").join(name));
        assert_eq!(beside_("/w/repo", "fix").unwrap(), in_w("repo-fix"));
        assert_eq!(beside_("/w/repo", "feature/login/v2").unwrap(), in_w("repo-feature-login-v2"));
        assert_eq!(beside_("/w/my repo/", "x").unwrap(), in_w("my repo-x"));
        // Whatever the branch holds, the folder is a single name beside the repository.
        let odd = beside(Path::new("/w/repo"), "a/../../b").unwrap();
        assert_eq!(odd.parent(), Some(Path::new("/w")));
        assert_eq!(beside_("/", "x").unwrap_err().code, ErrorCode::InvalidInput);
    }

    #[test]
    fn a_branch_has_a_full_name() {
        assert_eq!(reference("feature/x"), "refs/heads/feature/x");
    }

    #[cfg(unix)]
    #[test]
    fn the_main_folder_keeps_the_callers_spelling_only_when_it_is_the_same_folder() {
        let scratch = std::env::temp_dir().join(format!("tenawa-new-branch-test-{}", std::process::id()));
        let (real, link) = (scratch.join("real"), scratch.join("link"));
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let printed = std::fs::canonicalize(&real).unwrap();
        assert_eq!(spelled_like(&link, printed.clone()), link, "the same folder under another spelling");
        assert_eq!(spelled_like(&scratch, printed.clone()), printed, "another folder: what git printed");
        assert_eq!(spelled_like(&scratch.join("gone"), printed.clone()), printed);
        std::fs::remove_dir_all(&scratch).unwrap();
    }
}
