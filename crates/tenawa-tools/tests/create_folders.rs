#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `new_project` and `new_branch` over the in-memory engine, with real
//! folders and real git in a scratch place (product rule 8): what is made,
//! and that a call which fails has made nothing.

mod common;
mod create_support;

use common::HOST;
use create_support::{
    Bench, LAUNCHER, Spoil, branches, entries, eventually, git, git_repository, refusal, refused, worktrees,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tenawa_core::{ErrorCode, StartMode};
use tenawa_engine::EngineError;

fn timeout() -> EngineError {
    EngineError::Timeout { method: "terminal.run".to_string(), limit: Duration::from_secs(20) }
}

/// The session object a tool must report for a session in `folder`.
fn session_in(bench_terminal: &Value, folder: &str, prompt_sent: bool) -> Value {
    json!({"id": bench_terminal["address"], "host": HOST, "folder": folder, "agent": "standin",
        "bypass": false, "prompt_sent": prompt_sent})
}

fn repository(bench: &Bench) -> PathBuf {
    let repo = bench.work.join("repo");
    git_repository(&bench.home, &repo);
    repo
}

fn head(bench: &Bench, folder: &std::path::Path) -> String {
    git(&bench.home, folder, &["rev-parse", "HEAD"])
}

// ------------------------------------------------------------------ new_project

#[tokio::test]
async fn new_project_makes_the_folder_and_starts_a_session_in_it() {
    let bench = Bench::ready();
    let folder = bench.folder("app");
    let result = bench
        .cli("new_project", json!({"name": "app", "root": bench.here(), "prompt": "set it up"}))
        .await
        .unwrap();

    assert!(bench.work.join("app").is_dir());
    assert!(entries(&bench.work.join("app")).is_empty(), "an empty folder, nothing put into it");
    let terminals = bench.terminals().await;
    assert_eq!(terminals.len(), 1);
    assert_eq!(result, json!({"folder": folder, "session": session_in(&terminals[0], &folder, true)}));

    let run = &bench.runs()[0];
    assert_eq!((&run["cwd"], &run["no_parent"]), (&json!(folder), &json!(true)));
    assert_eq!(run["labels"], json!({"tenawa.origin": "opened"}));
    assert_eq!(run["argv"].as_array().unwrap().last().unwrap(), "set it up");
    let line = bench.last_line();
    assert_eq!(
        (line.host.as_deref(), line.session.as_deref()),
        (Some(HOST), result["session"]["id"].as_str())
    );

    // A name is any single folder name; the agent can be named.
    let named = json!({"name": "새 프로젝트 2", "root": bench.here(), "agent": "plain"});
    let result = bench.cli("new_project", named).await.unwrap();
    assert!(bench.work.join("새 프로젝트 2").is_dir());
    assert_eq!(
        (&result["session"]["agent"], &result["session"]["prompt_sent"]),
        (&json!("plain"), &json!(false))
    );
}

#[tokio::test]
async fn new_project_uses_the_projects_folder_of_the_settings_when_no_root_is_given() {
    let bench = Bench::ready();
    let projects = bench.work.join("projects");
    std::fs::create_dir_all(&projects).unwrap();
    bench.store.update_settings(|settings| settings.projects_dir = Some(projects.clone())).unwrap();

    let result = bench.cli("new_project", json!({"name": "app"})).await.unwrap();
    assert_eq!(result["folder"], projects.join("app").display().to_string());
    assert!(projects.join("app").is_dir());

    // A `root` of the call wins over the setting.
    let result = bench.cli("new_project", json!({"name": "app", "root": bench.here()})).await.unwrap();
    assert_eq!(result["folder"], bench.folder("app"));

    // Both may start at the home folder.
    std::fs::create_dir_all(bench.home.join("code")).unwrap();
    bench.store.update_settings(|settings| settings.projects_dir = Some(PathBuf::from("~/code"))).unwrap();
    let result = bench.cli("new_project", json!({"name": "one"})).await.unwrap();
    assert_eq!(result["folder"], bench.home.join("code/one").display().to_string());
    let result = bench.cli("new_project", json!({"name": "two", "root": "~/code"})).await.unwrap();
    assert_eq!(result["folder"], bench.home.join("code/two").display().to_string());
}

#[tokio::test]
async fn new_project_without_a_root_and_without_a_projects_folder_is_invalid_input() {
    let bench = Bench::ready();
    let error = refused(bench.cli("new_project", json!({"name": "app"})).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("`root`") && error.message.contains("projects folder"), "{error}");
    // There is no personal default folder: nothing was made anywhere.
    assert!(entries(&bench.work).is_empty() && entries(&bench.home).is_empty());
    assert!(bench.called().is_empty());
}

#[tokio::test]
async fn new_project_refuses_what_is_already_there_and_makes_nothing() {
    let bench = Bench::ready();
    std::fs::create_dir_all(bench.work.join("taken")).unwrap();
    std::fs::write(bench.work.join("taken/notes"), "mine").unwrap();
    std::fs::write(bench.work.join("a-file"), "x").unwrap();
    std::os::unix::fs::symlink(bench.work.join("gone"), bench.work.join("a-link")).unwrap();

    for name in ["taken", "a-file", "a-link"] {
        let error = refused(
            bench.cli("new_project", json!({"name": name, "root": bench.here()})).await,
            ErrorCode::FolderExists,
        );
        assert!(error.message.contains(name), "{error}");
    }
    assert_eq!(entries(&bench.work), ["a-file", "a-link", "taken"]);
    assert_eq!(std::fs::read_to_string(bench.work.join("taken/notes")).unwrap(), "mine");
    assert!(bench.runs().is_empty(), "no session was started");
    let line = bench.last_line();
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), None));
}

#[tokio::test]
async fn new_project_takes_a_single_folder_name_only() {
    let bench = Bench::ready();
    std::fs::create_dir_all(bench.work.join("root")).unwrap();
    let root = bench.folder("root");
    for name in ["a/b", "..", ".", "../escaped", "x/", "/abs", "a\u{0}b"] {
        let error = refused(
            bench.cli("new_project", json!({"name": name, "root": root})).await,
            ErrorCode::InvalidInput,
        );
        assert!(error.message.contains("`name`"), "{name:?}: {error}");
    }
    assert!(entries(&bench.work.join("root")).is_empty());
    assert_eq!(entries(&bench.work), ["root"], "nothing appeared beside the root either");
    assert!(bench.called().is_empty());
}

#[tokio::test]
async fn new_project_in_a_root_that_is_not_there_is_folder_missing() {
    let bench = Bench::ready();
    let error = refused(
        bench.cli("new_project", json!({"name": "app", "root": bench.folder("no-root")})).await,
        ErrorCode::FolderMissing,
    );
    assert!(error.message.contains("no-root"), "{error}");
    assert!(entries(&bench.work).is_empty(), "the root is not made on the way");
}

#[tokio::test]
async fn new_project_makes_nothing_when_the_agent_or_the_start_mode_is_not_settled() {
    let bench = Bench::ready();
    let input = json!({"name": "app", "root": bench.here(), "agent": "nobody"});
    refused(bench.cli("new_project", input).await, ErrorCode::UnknownAgent);

    bench.choose(None, Some("standin"));
    let input = json!({"name": "app", "root": bench.here()});
    let error = refused(bench.cli("new_project", input.clone()).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("start mode"), "{error}");

    bench.choose(Some(StartMode::Ask), None);
    let error = refused(bench.cli("new_project", input).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("default agent"), "{error}");

    assert!(entries(&bench.work).is_empty());
    assert!(bench.called().is_empty());
}

#[tokio::test]
async fn new_project_removes_its_folder_when_the_session_cannot_start() {
    let bench = Bench::ready();
    let input = json!({"name": "app", "root": bench.here()});

    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start \"/bin/sh\""));
    let error = refused(bench.cli("new_project", input.clone()).await, ErrorCode::EngineError);
    assert_eq!(error.message, "cannot start \"/bin/sh\"");
    assert!(entries(&bench.work).is_empty(), "the folder this call made is gone");
    assert!(bench.terminals().await.is_empty());

    bench.fake.set_down(true);
    refused(bench.cli("new_project", input.clone()).await, ErrorCode::EngineDown);
    assert!(entries(&bench.work).is_empty());

    // After that the same call works: nothing was in its way.
    bench.fake.set_down(false);
    bench.cli("new_project", input).await.unwrap();
    assert_eq!(entries(&bench.work), ["app"]);
}

#[tokio::test]
async fn new_project_never_removes_a_folder_that_holds_something() {
    let bench = Bench::ready();
    // Somebody puts a file into the new folder before the start fails.
    let file = bench.work.join("app/notes");
    bench.engine.before("terminal.run", move || std::fs::write(&file, "mine").unwrap());
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start"));
    let error = refused(
        bench.cli("new_project", json!({"name": "app", "root": bench.here()})).await,
        ErrorCode::EngineError,
    );
    assert!(error.message.starts_with("cannot start. The new folder "), "{error}");
    assert!(error.message.contains("could not be removed again"), "{error}");
    assert_eq!(std::fs::read_to_string(bench.work.join("app/notes")).unwrap(), "mine");
}

#[tokio::test]
async fn new_project_keeps_its_folder_when_nobody_knows_whether_the_session_started() {
    let bench = Bench::ready();
    bench.fake.fail_next("terminal.run", timeout());
    let error = refused(
        bench.cli("new_project", json!({"name": "app", "root": bench.here()})).await,
        ErrorCode::Timeout,
    );
    // A session may be running in it: the folder is not pulled away, and the caller is told.
    assert!(error.message.contains(&bench.folder("app")), "{error}");
    assert!(bench.work.join("app").is_dir());
}

#[tokio::test]
async fn the_folder_tools_start_a_bare_program_through_the_launcher_too() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let input = json!({"name": "app", "root": bench.here(), "agent": "bare", "prompt": "go"});
    bench.cli("new_project", input).await.unwrap();
    assert_eq!(bench.runs()[0]["argv"], json!([LAUNCHER, "cat", "go"]));

    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x", "agent": "bare"});
    bench.cli("new_branch", input).await.unwrap();
    assert_eq!(bench.runs()[1]["argv"], json!([LAUNCHER, "cat"]));
}

/// The same way-out sentence through `new_branch`: the launcher's 127, a call that named an agent
/// and a computer whose default is another one. The message carries it, and what was made for the
/// start is taken back as before. (A call handed to a joined computer builds nothing here: the
/// joined computer's own tool answers from its own settings, which this bench cannot stand in for.)
#[tokio::test]
async fn a_not_found_start_through_new_branch_carries_the_way_out_and_the_branch_is_taken_back() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let before = branches(&bench.home, &repo);
    bench.fake.answer_next(
        "terminal.wait",
        json!({"terminal": "t1", "ended": true, "reason": "exit", "exit_code": 127, "turn": 0, "children": []}),
    );
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x", "agent": "bare"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::EngineError);
    assert_eq!(
        error.message,
        "cannot start `cat`: the program, or an interpreter it needs, was not found on the engine's search path. \
         This computer has a default agent: a call that leaves `agent` out asks for that one."
    );
    assert_eq!(branches(&bench.home, &repo), before, "the branch is taken back");
}

#[tokio::test]
async fn nothing_is_made_for_a_program_that_cannot_be_started_by_its_name() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let not_found = json!({"terminal": "t1", "ended": true, "reason": "exit", "exit_code": 127, "turn": 0,
        "children": []});

    // The launcher does not find the program: what was made for it is taken back.
    bench.fake.answer_next("terminal.wait", not_found.clone());
    let input = json!({"name": "app", "root": bench.here(), "agent": "bare"});
    refused(bench.cli("new_project", input).await, ErrorCode::EngineError);
    bench.fake.answer_next("terminal.wait", not_found);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x", "agent": "bare"});
    refused(bench.cli("new_branch", input).await, ErrorCode::EngineError);
    assert_eq!(bench.runs().len(), 2);

    // A name the launcher cannot carry: refused before anything is made.
    let input = json!({"name": "app", "root": bench.here(), "agent": "odd"});
    refused(bench.cli("new_project", input).await, ErrorCode::InvalidInput);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x", "agent": "dashed"});
    refused(bench.cli("new_branch", input).await, ErrorCode::InvalidInput);
    assert_eq!(bench.runs().len(), 2, "nothing more was started");

    assert_eq!(entries(&bench.work), ["repo"], "no project folder and no work folder");
    assert_eq!(worktrees(&bench.home, &repo), std::slice::from_ref(&repo));
    assert_eq!(branches(&bench.home, &repo), ["main"]);
    assert!(bench.terminals().await.is_empty());
}

#[tokio::test]
async fn with_the_herdr_label_switched_on_both_folder_tools_start_a_session_the_app_shows() {
    let bench = Bench::ready();
    // The key alone, with no `engine_start` chosen, is enough.
    bench.store.update_settings(|settings| settings.herdr_show_opened = Some(true)).unwrap();
    let both = json!({"tenawa.origin": "opened", "herdr.space": "tenawa"});

    bench.cli("new_project", json!({"name": "app", "root": bench.here()})).await.unwrap();
    let repo = repository(&bench);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    bench.cli("new_branch", input).await.unwrap();

    let runs = bench.runs();
    assert_eq!(runs.len(), 2);
    for run in &runs {
        assert_eq!(run["labels"], both);
    }
}

// ------------------------------------------------------------------- new_branch

#[tokio::test]
async fn new_branch_makes_a_work_folder_on_a_new_branch_next_to_the_repository() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let folder = bench.work.join("repo-feature-x");
    let text = folder.display().to_string();

    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x", "prompt": "start"});
    let result = bench.cli("new_branch", input).await.unwrap();

    let terminals = bench.terminals().await;
    assert_eq!(terminals.len(), 1);
    assert_eq!(
        result,
        json!({"folder": text, "branch": "feature/x", "session": session_in(&terminals[0], &text, true)})
    );
    assert_eq!(worktrees(&bench.home, &repo), [repo.clone(), folder.clone()]);
    assert_eq!(branches(&bench.home, &repo), ["feature/x", "main"]);
    assert_eq!(git(&bench.home, &folder, &["rev-parse", "--abbrev-ref", "HEAD"]), "feature/x");
    assert_eq!(head(&bench, &folder), head(&bench, &repo), "the new branch starts where the repository is");
    assert_eq!(
        git(&bench.home, &repo, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "main",
        "the repository stays put"
    );

    let run = &bench.runs()[0];
    assert_eq!((&run["cwd"], &run["labels"]), (&json!(text), &json!({"tenawa.origin": "opened"})));
    assert_eq!(run["no_parent"], true);
    let line = bench.last_line();
    assert_eq!(
        (line.host.as_deref(), line.session.as_deref()),
        (Some(HOST), result["session"]["id"].as_str())
    );
}

#[tokio::test]
async fn new_branch_stays_next_to_the_main_repository_and_starts_from_the_folder_it_was_given() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    // A second work folder of the same repository, one commit ahead.
    let side = bench.work.join("elsewhere");
    git(&bench.home, &repo, &["worktree", "add", "--quiet", "-b", "side", side.to_str().unwrap()]);
    std::fs::create_dir_all(side.join("deep/inside")).unwrap();
    std::fs::write(side.join("deep/inside/file"), "more\n").unwrap();
    git(&bench.home, &side, &["add", "."]);
    git(&bench.home, &side, &["commit", "--quiet", "-m", "second"]);

    let input = json!({"repo": side.join("deep/inside").display().to_string(), "branch": "topic"});
    let result = bench.cli("new_branch", input).await.unwrap();
    let folder = bench.work.join("repo-topic");
    assert_eq!(result["folder"], folder.display().to_string(), "named after the main repository, beside it");
    assert_eq!(head(&bench, &folder), head(&bench, &side), "from the commit of the folder that was given");
    assert_ne!(head(&bench, &folder), head(&bench, &repo));
}

#[tokio::test]
async fn new_branch_uses_a_branch_that_is_already_there() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    git(&bench.home, &repo, &["branch", "waiting"]);
    let result = bench
        .cli("new_branch", json!({"repo": repo.display().to_string(), "branch": "waiting"}))
        .await
        .unwrap();
    let folder = bench.work.join("repo-waiting");
    assert_eq!(
        (&result["folder"], &result["branch"]),
        (&json!(folder.display().to_string()), &json!("waiting"))
    );
    assert_eq!(git(&bench.home, &folder, &["rev-parse", "--abbrev-ref", "HEAD"]), "waiting");
}

#[tokio::test]
async fn new_branch_outside_a_git_repository_is_not_git() {
    let bench = Bench::ready();
    std::fs::create_dir_all(bench.work.join("plain")).unwrap();
    let error = refused(
        bench.cli("new_branch", json!({"repo": bench.folder("plain"), "branch": "x"})).await,
        ErrorCode::NotGit,
    );
    assert!(error.message.contains("plain"), "{error}");
    assert_eq!(entries(&bench.work), ["plain"], "nothing was made beside it");
    assert!(entries(&bench.work.join("plain")).is_empty(), "and it was not turned into a repository");
    let line = bench.last_line();
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), None));

    // A folder that is not there is not a repository either, and says so.
    refused(
        bench.cli("new_branch", json!({"repo": bench.folder("nowhere"), "branch": "x"})).await,
        ErrorCode::FolderMissing,
    );
    assert!(bench.runs().is_empty());
}

#[tokio::test]
async fn new_branch_refuses_a_folder_that_is_already_there() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    std::fs::create_dir_all(bench.work.join("repo-feature-x")).unwrap();
    std::fs::write(bench.work.join("repo-feature-x/notes"), "mine").unwrap();

    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::FolderExists);
    assert!(error.message.contains("repo-feature-x"), "{error}");
    assert_eq!(branches(&bench.home, &repo), ["main"], "the branch was not made");
    assert_eq!(worktrees(&bench.home, &repo), std::slice::from_ref(&repo));
    assert_eq!(entries(&bench.work.join("repo-feature-x")), ["notes"]);
    assert!(bench.runs().is_empty());
}

#[tokio::test]
async fn new_branch_refuses_a_branch_name_git_would_not_take() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    for branch in ["a..b", "-x", "a b", "x.lock", "/x", "x/", "a\u{0}b"] {
        let input = json!({"repo": repo.display().to_string(), "branch": branch});
        let error = refused(bench.cli("new_branch", input).await, ErrorCode::InvalidInput);
        assert!(error.message.contains("`branch` is not a branch name"), "{branch:?}: {error}");
    }
    assert_eq!(entries(&bench.work), ["repo"]);
    assert_eq!(branches(&bench.home, &repo), ["main"]);
    assert!(bench.runs().is_empty());
}

#[tokio::test]
async fn new_branch_refuses_a_branch_that_is_open_in_another_folder() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let input = json!({"repo": repo.display().to_string(), "branch": "main"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("git"), "{error}");
    assert_eq!(entries(&bench.work), ["repo"]);
    assert_eq!(worktrees(&bench.home, &repo), std::slice::from_ref(&repo));
    assert!(bench.runs().is_empty());
}

#[tokio::test]
async fn new_branch_in_a_repository_without_a_commit_is_refused() {
    let bench = Bench::ready();
    let repo = bench.work.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&bench.home, &repo, &["init", "--quiet", "--initial-branch=main"]);
    let input = json!({"repo": repo.display().to_string(), "branch": "x"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("commit"), "{error}");
    assert_eq!(entries(&bench.work), ["repo"]);
    assert!(branches(&bench.home, &repo).is_empty());
}

#[tokio::test]
async fn new_branch_undoes_the_folder_and_the_branch_when_the_session_cannot_start() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});

    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start \"/bin/sh\""));
    let error = refused(bench.cli("new_branch", input.clone()).await, ErrorCode::EngineError);
    assert_eq!(error.message, "cannot start \"/bin/sh\"");
    assert_eq!(entries(&bench.work), ["repo"], "the work folder this call made is gone");
    assert_eq!(worktrees(&bench.home, &repo), std::slice::from_ref(&repo), "git does not remember it either");
    assert_eq!(branches(&bench.home, &repo), ["main"], "and the branch this call made is gone");
    assert!(bench.terminals().await.is_empty());

    // After that the same call works: nothing was in its way.
    bench.cli("new_branch", input).await.unwrap();
    assert_eq!(branches(&bench.home, &repo), ["feature/x", "main"]);
}

#[tokio::test]
async fn new_branch_undoing_keeps_a_branch_that_was_there_before() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    git(&bench.home, &repo, &["branch", "waiting"]);
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start"));
    let input = json!({"repo": repo.display().to_string(), "branch": "waiting"});
    refused(bench.cli("new_branch", input).await, ErrorCode::EngineError);
    assert_eq!(entries(&bench.work), ["repo"]);
    assert_eq!(worktrees(&bench.home, &repo), std::slice::from_ref(&repo));
    assert_eq!(branches(&bench.home, &repo), ["main", "waiting"], "only what this call made is undone");
}

#[tokio::test]
async fn new_branch_takes_back_what_git_half_made() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    // git makes the branch and the work folder and then says it failed.
    bench.engine.spoil("add", Spoil::RunThenFail);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::InvalidInput);
    assert!(error.message.contains("git could not make a work folder"), "{error}");
    assert!(error.message.contains("spoiled by the test"), "git's own words: {error}");
    assert_eq!(entries(&bench.work), ["repo"]);
    assert_eq!(worktrees(&bench.home, &repo), std::slice::from_ref(&repo));
    assert_eq!(branches(&bench.home, &repo), ["main"]);
    assert!(bench.runs().is_empty(), "no session is started in a folder git did not vouch for");
}

#[tokio::test]
async fn new_branch_says_what_it_could_not_undo() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start"));
    bench.engine.spoil("remove", Spoil::Refuse);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::EngineError);
    let folder = bench.folder("repo-feature-x");
    assert_eq!(
        error.message,
        format!("cannot start. Not undone: the work folder {folder}, the branch feature/x.")
    );
    assert!(bench.work.join("repo-feature-x").is_dir());
}

#[tokio::test]
async fn new_branch_undoing_leaves_a_branch_that_has_moved_on() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    // Somebody commits to the new branch before this call takes it back:
    // deleting the branch would lose that commit.
    let (home, folder) = (bench.home.clone(), bench.work.join("repo-feature-x"));
    bench.engine.before("remove", move || {
        git(&home, &folder, &["commit", "--quiet", "--allow-empty", "-m", "somebody's work"]);
    });
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start"));
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::EngineError);
    assert_eq!(error.message, "cannot start", "nothing of this call's is left");
    assert_eq!(entries(&bench.work), ["repo"], "the work folder is gone");
    assert_eq!(branches(&bench.home, &repo), ["feature/x", "main"], "the branch and its commit are kept");
    assert_ne!(
        git(&bench.home, &repo, &["rev-parse", "feature/x"]),
        git(&bench.home, &repo, &["rev-parse", "main"])
    );
}

#[tokio::test]
async fn new_branch_starts_at_the_commit_it_looked_at_and_so_can_take_the_branch_back() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let looked_at = head(&bench, &repo);
    // The repository moves on between the look at its commit and the making.
    let (home, moving) = (bench.home.clone(), repo.clone());
    bench.engine.before("add", move || {
        git(&home, &moving, &["commit", "--quiet", "--allow-empty", "-m", "meanwhile"]);
    });
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    bench.cli("new_branch", input).await.unwrap();
    assert_eq!(head(&bench, &bench.work.join("repo-feature-x")), looked_at);
    assert_ne!(head(&bench, &repo), looked_at);

    // The same when the session cannot start: the branch is known to be this call's.
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start"));
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/y"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::EngineError);
    assert_eq!(error.message, "cannot start");
    assert_eq!(branches(&bench.home, &repo), ["feature/x", "main"]);
}

#[tokio::test]
async fn new_branch_makes_nothing_when_the_agent_is_unknown_or_git_cannot_run() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x", "agent": "nobody"});
    refused(bench.cli("new_branch", input).await, ErrorCode::UnknownAgent);
    assert!(bench.engine.execs().is_empty(), "git was not even asked");

    bench
        .fake
        .fail_next("machine.exec", refusal("spawn_failed", "cannot start git: No such file or directory"));
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::EngineError);
    assert_eq!(error.message, "cannot start git: No such file or directory");

    assert_eq!(entries(&bench.work), ["repo"]);
    assert_eq!(branches(&bench.home, &repo), ["main"]);
    assert!(bench.runs().is_empty());
}

#[tokio::test]
async fn new_branch_keeps_its_folder_when_nobody_knows_whether_the_session_started() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    bench.fake.fail_next("terminal.run", timeout());
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    let error = refused(bench.cli("new_branch", input).await, ErrorCode::Timeout);
    assert!(error.message.contains("repo-feature-x"), "{error}");
    assert_eq!(worktrees(&bench.home, &repo), [repo.clone(), bench.work.join("repo-feature-x")]);
}

/// How long a call that must not go on is given, in real time, to show that
/// it does.
const GIVEN_TO_GO_ON: Duration = Duration::from_millis(300);

// A held call is held by a gate in front of the engine (`ExecEngine::hold`);
// a second call is started once the first one is held, and a third future
// looks at what the engine was asked while the first is held. All three run
// on the one thread of the test, so nothing here blocks: the gate is
// awaited, and every wait of the test is bounded.

#[tokio::test]
async fn a_second_new_branch_for_the_same_branch_waits_until_the_first_has_made_its_work_folder() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    let at_making = bench.engine.hold("machine.exec", &["worktree", "add"]);

    let first = bench.cli("new_branch", input.clone());
    let second = async {
        eventually("the first call is held at `git worktree add`", || at_making.arrived()).await;
        bench.cli("new_branch", input.clone()).await
    };
    let looking = async {
        // The second call has asked its two questions in front of the lock.
        eventually("the second call asked git whether the branch name is one", || {
            bench.engine.execs_with(&["check-ref-format"]) == 2
        })
        .await;
        tokio::time::sleep(GIVEN_TO_GO_ON).await;
        assert!(at_making.arrived(), "the first call is held, or this proves nothing");
        assert!(bench.engine.execs_with(&["show-ref"]) <= 1, "the second call has not looked at the branch");
        assert_eq!(bench.engine.execs_with(&["worktree", "add"]), 0, "neither call has run it");
        at_making.release();
    };
    let (first, second, ()) = tokio::join!(first, second, looking);

    // Released: the first call made its work folder, the second found it and
    // answered that it is there, and nothing of the first was ever removed.
    first.unwrap();
    let error = refused(second, ErrorCode::FolderExists);
    assert!(error.message.contains("repo-feature-x"), "{error}");
    assert_eq!(worktrees(&bench.home, &repo), [repo.clone(), bench.work.join("repo-feature-x")]);
    assert_eq!(branches(&bench.home, &repo), ["feature/x", "main"]);
    assert_eq!(bench.engine.execs_with(&["worktree", "remove"]), 0, "nothing was removed");
}

#[tokio::test]
async fn a_second_new_branch_waits_while_the_first_takes_back_what_git_refused() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    // git refuses the making of the first call at once and makes nothing;
    // the first call's taking back is held. `feature/x` and `feature-x` are
    // the one folder `repo-feature-x`.
    bench.engine.spoil("add", Spoil::Refuse);
    let at_undo = bench.engine.hold("machine.exec", &["worktree", "remove"]);
    let (one, other) = (
        json!({"repo": repo.display().to_string(), "branch": "feature/x"}),
        json!({"repo": repo.display().to_string(), "branch": "feature-x"}),
    );

    let first = bench.cli("new_branch", one);
    let second = async {
        eventually("the first call is held taking its refused making back", || at_undo.arrived()).await;
        bench.cli("new_branch", other).await
    };
    let looking = async {
        eventually("the second call asked git whether the branch name is one", || {
            bench.engine.execs_with(&["check-ref-format"]) == 2
        })
        .await;
        tokio::time::sleep(GIVEN_TO_GO_ON).await;
        assert!(at_undo.arrived(), "the first call is held, or this proves nothing");
        // The one `worktree add` is the first call's, refused.
        assert_eq!(bench.engine.execs_with(&["worktree", "add"]), 1, "the second call has not gone on");
        at_undo.release();
    };
    let (first, second, ()) = tokio::join!(first, second, looking);

    // How the two calls end is for the checks they pass, which have tests of
    // their own: this test is about the lock.
    drop((first, second));
}

#[tokio::test]
async fn the_lock_of_new_branch_is_not_held_while_an_agent_is_started() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let (one, other) = (
        json!({"repo": repo.display().to_string(), "branch": "feature/x"}),
        json!({"repo": repo.display().to_string(), "branch": "feature/y"}),
    );
    let at_start = bench.engine.hold("terminal.run", &[]);
    let other_ended = AtomicBool::new(false);

    let first = bench.cli("new_branch", one);
    let second = async {
        eventually("the first call is held starting its agent", || at_start.arrived()).await;
        let result = bench.cli("new_branch", other).await;
        other_ended.store(true, Ordering::SeqCst);
        result
    };
    let looking = async {
        eventually("a new_branch for another branch ended while the first started its agent", || {
            other_ended.load(Ordering::SeqCst)
        })
        .await;
        assert!(at_start.arrived(), "the first call is held, or this proves nothing");
        assert_eq!(bench.terminals().await.len(), 1, "the other call's session, not the first call's yet");
        at_start.release();
    };
    let (first, second, ()) = tokio::join!(first, second, looking);

    first.unwrap();
    second.unwrap();
    assert_eq!(bench.terminals().await.len(), 2);
    assert_eq!(branches(&bench.home, &repo), ["feature/x", "feature/y", "main"]);
}

#[tokio::test]
async fn a_second_new_branch_waits_while_the_first_takes_back_after_its_agent_could_not_start() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let input = json!({"repo": repo.display().to_string(), "branch": "feature/x"});
    // The first call's agent cannot start; the deleting of its branch, the
    // last step of taking it back, is held.
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start"));
    let at_last_step = bench.engine.hold("machine.exec", &["branch", "-D"]);

    let first = bench.cli("new_branch", input.clone());
    let second = async {
        eventually("the first call is held at the last step of taking back", || at_last_step.arrived()).await;
        bench.cli("new_branch", input.clone()).await
    };
    let looking = async {
        eventually("the second call asked git whether the branch name is one", || {
            bench.engine.execs_with(&["check-ref-format"]) == 2
        })
        .await;
        tokio::time::sleep(GIVEN_TO_GO_ON).await;
        assert!(at_last_step.arrived(), "the first call is held, or this proves nothing");
        // The one `worktree add` is the first call's.
        assert_eq!(bench.engine.execs_with(&["worktree", "add"]), 1, "the second call has not gone on");
        at_last_step.release();
    };
    let (first, second, ()) = tokio::join!(first, second, looking);

    let error = refused(first, ErrorCode::EngineError);
    assert_eq!(error.message, "cannot start", "everything of the first call was taken back");
    // How the second call ended is for the tests of the lock before the
    // looks: it looked at the branch while it was still there, and that is
    // not what this test is about.
    drop(second);
}

#[tokio::test]
async fn the_undo_after_an_agent_could_not_start_waits_for_a_call_that_is_inside_the_lock() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let (one, other) = (
        json!({"repo": repo.display().to_string(), "branch": "feature/x"}),
        json!({"repo": repo.display().to_string(), "branch": "feature/y"}),
    );
    // The first call has made its folder and is held starting its agent, which
    // will fail. A second call, for another branch, is then held inside the lock
    // at its `git worktree add` (that gate is put in only once the first is
    // held, so that it cannot take the first call's own making).
    bench.fake.fail_next("terminal.run", refusal("spawn_failed", "cannot start"));
    let at_start = bench.engine.hold("terminal.run", &[]);
    let at_making: std::cell::RefCell<Option<create_support::Hold>> = std::cell::RefCell::new(None);

    let first = bench.cli("new_branch", one);
    let second = async {
        eventually("the first call is held starting its agent", || at_start.arrived()).await;
        *at_making.borrow_mut() = Some(bench.engine.hold("machine.exec", &["worktree", "add"]));
        bench.cli("new_branch", other).await
    };
    let looking = async {
        eventually("the second call is held inside the lock", || {
            at_making.borrow().as_ref().is_some_and(|gate| gate.arrived())
        })
        .await;
        // Now the first call's start fails; its undo has to wait for the second.
        at_start.release();
        tokio::time::sleep(GIVEN_TO_GO_ON).await;
        assert_eq!(bench.engine.execs_with(&["worktree", "remove"]), 0, "the undo has not begun");
        at_making.borrow().as_ref().unwrap().release();
    };
    let (first, second, ()) = tokio::join!(first, second, looking);

    let error = refused(first, ErrorCode::EngineError);
    assert_eq!(error.message, "cannot start", "everything of the first call was taken back");
    second.unwrap();
    assert_eq!(worktrees(&bench.home, &repo), [repo.clone(), bench.work.join("repo-feature-y")]);
    assert_eq!(branches(&bench.home, &repo), ["feature/y", "main"]);
}

#[tokio::test]
async fn git_is_asked_with_argument_vectors_only() {
    let bench = Bench::ready();
    let repo = repository(&bench);
    let branch = "weird;$(touch_pwned)&&x";
    let input = json!({"repo": repo.display().to_string(), "branch": branch});
    let result = bench.cli("new_branch", input).await.unwrap();
    assert_eq!(result["branch"], branch);
    assert!(branches(&bench.home, &repo).contains(&branch.to_string()));
    for exec in bench.engine.execs() {
        assert_eq!(exec["argv"][0], "git", "{exec}");
        assert!(exec.get("line").is_none(), "never a shell line: {exec}");
    }
}
