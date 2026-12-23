#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! `tenawa serve` and the tools of the Windows table (decisions 0102, 0103, 0116 and 0117), through the real programs: the built
//! `tenawa.exe` is started by the rig of the test kit at the ORDINARY (medium) integrity level, as a long-lived child
//! held in a job (a test that dies leaves nothing), and the command line talks to it with the same program, also at
//! the ordinary level. The test process itself is elevated on the GitHub runner (a high integrity level); the engine
//! is started OUTSIDE the job by the space (`start_engine_lowered`, as the rig phase did), at the ordinary level too
//! (the tests of the start of the engine are the exception: there the service itself starts the engine of the space,
//! through the guard, and the space stops it; they ran in run 50223389444).
//!
//! What the tests never touch: the real folders of a person. Every child gets the whole environment of the space
//! (`TENAWA_CONFIG_DIR` and `TENAWA_DATA_DIR` inside the scratch folder of the space, `HOME`, `LOCALAPPDATA` and the
//! others the same), and no variable of the real environment but the machine-level ones the space passes. The
//! elevated test process opens the store of the test folder once before a service runs there, so that its folders are
//! the account's alone (what the store makes), which the service at the ordinary level can open (decision 0101). The
//! space itself makes neither of the two folders of tenawa: a folder that this elevated process makes belongs to the
//! Administrators group and inherits its list, which the store refuses (the first run of this file stopped all
//! fourteen tests there).
//!
//! Nothing a failure says holds a path, a pipe name or value, a host or an account (the log of the job is public).
//! Everything that is printed or put into a failure text is one of four things, and `xtask/tests/dist.rs` refuses
//! any other (every `panic!`, `assert!` and `println!` of this file is looked at; there is no `assert_eq!`, whose failure line starts with its own words and not with the word of the test):
//!
//! - a fixed literal, or a number or a word that the test chose itself;
//! - the result of `scrub` (`Scene::scrub`, `cut`, `show`, `said`, `stop`, `say`, `gave_up_line`), which hides the
//!   scratch folder and the folder it is in, the computer, the account, the temporary folders and the value that
//!   names a pipe (`tenawa_testkit::scrub`, tested on every system);
//! - the owner and the list of a folder or file as kinds and counts (`looks_like`, `store_facts`, `shape`);
//! - a number or a count (the length of a list, a number of tries).
//!
//! What an assertion COMPARES is the program's own answer, as it was printed: only what a failure says is scrubbed.
//! The `unwrap`s of this file are on an `Option` (no text), on an error of the operating system that says a code
//! and a kind and never the path it was about, or on a reason of `tenawa_win` that says what could not be read of
//! the token (a code), none of which can carry a place or a name.
//!
//! A wait that ran out says so on ONE line that starts with the fixed word of its test (`OVERVIEW-LOOK=the-screen-
//! never-showed-42 tries=.. limit=..s last=[..]`, `Scene::gave_up_line`): what it waited for, how many tries, what
//! the last answer was (the exit code, the error code and message, the rows and their states, the screen cut short)
//! and, when the test has an engine, the end of what the space says (the end of the log of the engine). Any other
//! failure of the scene starts with the same word (`Scene::stop`). So the summary of the job, which copies the lines
//! that start with a fixed word, shows a failure the way it shows a test that ran to `ok`.
//!
//! Every test says what it showed in one line of its own that starts with a fixed word (the Windows job copies the
//! lines into its summary and fails when a test that ran to `ok` said none of its lines):
//!
//! | test | line |
//! |---|---|
//! | `serve_at_medium_answers_status_over_its_pipe` | `SERVE-STATUS=` |
//! | `overview_and_look_answer_over_the_cli_at_medium` | `OVERVIEW-LOOK=` |
//! | `a_tool_that_windows_does_not_offer_is_refused_and_the_screen_does_not_change` | `CHANGING-TOOLS=` |
//! | `what_is_said_into_a_command_prompt_is_run_and_look_shows_it` | `SAY-CMD=` |
//! | `what_is_said_into_powershell_is_run_and_the_history_file_is_asked_about` | `SAY-POWERSHELL=` (with `WINFACT-PS-HISTORY=`: `written`, `not-written`, or `not-asked` outside a runner of GitHub) |
//! | `keys_that_are_pressed_type_a_line_that_the_session_runs` | `PRESS-KEYS=` |
//! | `stop_turn_stops_a_running_program_of_a_session` | `STOP-TURN=` |
//! | `end_session_leaves_no_process_of_the_session` | `END-SESSION=` |
//! | `keep_alive_answers_for_a_session_on_windows` | `KEEP-ALIVE=` |
//! | `say_to_a_hidden_session_answers_an_inside_caller_as_everywhere` | `SAY-HIDDEN=` |
//! | `hide_marks_the_session_and_the_command_line_shows_it_as_hidden` | `HIDE=` |
//! | `a_cli_at_high_talks_to_the_service_at_medium` | `CLI-AT-HIGH=` (`talks`, or `unknown` when this process is not at the high level) |
//! | `the_service_pipe_is_protected_to_system_and_the_account_on_every_instance` | `SERVICE-PIPE=` |
//! | `a_name_taken_before_the_service_stops_serve_and_a_planted_pipe_gets_no_byte` | `NAME-TAKEN=` (and which way the second part went: `planted=not-opened` or `planted=refused-after-check`) |
//! | `a_second_serve_command_on_the_same_folder_ends_well_and_says_already_running` | `SECOND-SERVE=` |
//! | `no_service_is_server_unreachable_and_nothing_is_made` | `NO-SERVICE=` |
//! | `the_service_pipe_refuses_a_remote_client` | `REMOTE=` (`refused` or `unknown <reason>`) |
//! | `serve_ends_on_ctrl_break_and_a_new_serve_starts` | `SERVE-SHUTDOWN=` (`seen`, or `unknown send: ...` when the break could not be sent) |
//! | `serve_with_engine_start_self_starts_the_engine_and_overview_lists_its_session` | `ENGINE-START-SELF=` (the engine is the account's, the job holds it, and a session of it is listed and shows 42) |
//! | `the_engine_that_serve_started_answers_after_serve_ended` | `ENGINE-AFTER-SERVE=` |
//! | `serve_without_a_choice_starts_nothing_and_says_where_to_choose` | `ENGINE-START-NONE=` (the job holds the service and console hosts only) |
//! | `serve_says_once_that_the_engine_program_is_not_on_the_path` | `ENGINE-NO-PROGRAM=` (the job holds the service and console hosts only) |
//! | `nothing_listens_on_tcp_or_udp_while_serve_runs` | `NO-LISTENER=` |
//! | `the_serve_command_refuses_in_an_elevated_window_and_makes_nothing` | `SERVE-AT-HIGH=` (`refused` or `unknown <reason>`) |
//! | `stdio_mcp_lists_only_the_tools_of_the_table_and_look_answers` | `STDIO-MCP=` |
//! | `doctor_at_medium_names_an_engine_started_as_administrator` | `DOCTOR-AT-MEDIUM=` (`named`, or `unknown <reason>` when this process is not at the high level) |
//! | `the_store_that_the_elevated_test_made_opens_in_the_command_line_at_medium` | `STORE-AT-MEDIUM=` |
//! | `a_batch_file_agent_gets_no_prompt_at_its_start_and_a_prompt_said_later_is_no_command` | `BATCH-PROMPT=` |
//! | `a_batch_file_does_not_run_the_program_of_that_name_in_the_session_folder` | `BATCH-FOLDER=` |
//! | `a_batch_file_that_ends_at_once_is_a_failed_start_and_leaves_no_session` | `BATCH-ENDED=` |
//! | `new_project_starts_an_agent_by_its_full_path_and_no_name_leaves_the_root` | `NEW-PROJECT=` |
//! | `the_row_of_an_agent_that_a_batch_file_starts_with_a_script_names_the_agent` | `SCRIPT-ROW=` |
//! | `open_terminal_opens_the_shell_of_the_engine_and_types_the_command` | `OPEN-TERMINAL=` (the command is typed only on a runner of GitHub: a shell keeps the lines that are typed) |
//! | `the_home_folder_is_the_profile_folder_and_conversations_under_it_are_found` | `HOME-FOLDER=` |
//! | `new_branch_makes_a_work_folder_with_git_and_starts_an_agent_in_it` | `NEW-BRANCH=` |
//! | `a_program_gets_no_prompt_at_its_start_and_the_prompt_said_later_is_typed_text` | `EXE-PROMPT=` |
//! | `args_with_a_character_of_the_command_prompt_are_refused_for_a_program_and_others_arrive_exact` | `EXE-ARGS=` |
//! | `the_value_that_the_service_made_at_medium_is_read_by_the_elevated_test` | `VALUE-AT-HIGH=` |
//! | `a_setting_that_the_elevated_test_wrote_is_read_by_the_command_line_at_medium` | `SETTINGS-AT-MEDIUM=` |
//!
//! The last three are the building blocks that the fourteen stand on, each one thing, so that a run says which of them
//! is not there: the store that this (elevated) process makes opens in a command line at the ordinary level; a value
//! file that the service made at the ordinary level is read here; a setting written here is read at the ordinary
//! level. Each says in its line the owner and the access list it found, as kinds and counts.
//!
//! Five tests, and only these five by name, may say `unknown` instead of failing, each for one reason that is not
//! the service's doing; every other outcome of them fails, and every other test fails when it could not show its
//! fact (the job pins the five names, and the check.yml comment says the same):
//!
//! - `REMOTE=`: no remote open of a pipe could be made on this computer at all, not even to a pipe that accepts
//!   remote clients;
//! - `SERVE-SHUTDOWN=`: the helper of the rig could not send the break, and the service did not receive one (a
//!   service that got the break must end with 0 having said it stopped, and a new one must start: else it fails);
//! - `SERVE-AT-HIGH=`, `CLI-AT-HIGH=` and `DOCTOR-AT-MEDIUM=`: this test process does not run at the high level (a
//!   run from an ordinary window has no elevated process to try, and an engine it starts would not be one that an
//!   ordinary process is kept out of); at the high level they show their claim or fail.
//!
//! What the tests decide is in `tenawa_testkit::serve_judge` (pure, tested on every system). The `unsafe` calls of
//! this file are single calls with a comment, each allowed on its own statement.

mod remote_support;

use remote_support::{App, Http, Mcp, query_value};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::net::SocketAddr;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use tenawa_core::descriptor::{Descriptor, Who, read_descriptor, sid_to_string};
use tenawa_core::names::Dirs;
use tenawa_core::service_pipe::{Verdict, judge_service_pipe, service_pipe_name};
use tenawa_engine::{Engine, EngineExt, EngineStart, RunRequest, SocketEngine};
use tenawa_store::{Language, Mark, SETTINGS_FILE, ServicePipeError, Store, read_service_pipe};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::guard::{find_helper_above, is_engine_pipe_of};
use tenawa_testkit::rig::lowered::{self, HeldChild, Spec, Watched};
use tenawa_testkit::rig::{self, Report};
use tenawa_testkit::scrub::{Hide, hide_panics_from_the_public_log, one_line, tail};
use tenawa_testkit::serve_judge::{
    HighTalk, Shutdown, StdioEnd, StdioSaid, judge_cli_at_high, judge_doctor_at_medium,
    judge_job_of_a_service_that_started_nothing, judge_job_of_a_service_that_started_the_engine,
    judge_planted_pipe, judge_serve_shutdown, judge_stdio_end, judge_stdio_mcp,
};
use tenawa_testkit::system_facts::{descriptor_with_label, listeners_of, tcp4_listening_of};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

/// The right to read the security of an object and no other (`READ_CONTROL`).
const READ_CONTROL: u32 = 0x0002_0000;
/// `ERROR_PIPE_BUSY` and `ERROR_FILE_NOT_FOUND`: what an open of a pipe says while no instance is free or there.
const PIPE_BUSY: i32 = 231;
const FILE_NOT_FOUND: i32 = 2;
/// How long the service gets to say it is ready, and how long a command line gets to answer.
const READY_LIMIT: Duration = Duration::from_secs(90);
const COMMAND_LIMIT: Duration = Duration::from_secs(90);
/// `FILE_FLAG_BACKUP_SEMANTICS` (a folder can be opened) and `FILE_FLAG_OPEN_REPARSE_POINT` (a link is looked at, not
/// followed): how the store opens what it looks at.
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
/// How long a screen or a list of sessions gets to show what a test waits for, and how long a pipe gets to have an
/// instance to open.
const SCREEN_LIMIT: Duration = Duration::from_secs(40);
const PIPE_OPEN_LIMIT: Duration = Duration::from_secs(20);
/// The program the session of a test runs: it prints `42` and then stays, as an interactive shell does.
const SESSION: [&str; 3] = ["cmd.exe", "/k", "set /a 6*7"];

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tenawa"))
}

/// `done` until it says something or `limit` is over. A wait whose end is a failure keeps what the last try saw and how
/// many tries there were, and says both (`Scene::gave_up_line`).
fn wait_until<T>(limit: Duration, mut done: impl FnMut() -> Option<T>) -> Option<T> {
    let began = Instant::now();
    loop {
        if let Some(found) = done() {
            return Some(found);
        }
        if began.elapsed() >= limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---- what a failure may say: kinds and counts, never a path, a pipe, a host or an account

/// What is hidden from every text that a failure says: the scratch folder of the space and the folder it is in (in all
/// their forms), the name of this computer and of this account, the temporary folders and the profile of the account,
/// and the value that names a pipe. With no space (it could not be made), the folders of the environment only.
fn hiding(space: Option<&EngineSpace>) -> Hide {
    let mut hide = Hide::new()
        .from_environment(&["COMPUTERNAME", "USERNAME"], "<name>")
        .from_environment(&["TEMP", "TMP"], "<temp>")
        .from_environment(&["USERPROFILE"], "<profile>");
    if let Some(space) = space {
        hide = hide.path(space.root(), "<space>");
        if let Some(base) = space.root().parent() {
            hide = hide.path(base, "<temp>");
        }
    }
    hide
}

/// `text` without a path, a pipe value, a host or an account (see `tenawa_testkit::scrub`). What an assertion
/// COMPARES is never passed through this: only what is printed.
fn scrub(space: &EngineSpace, text: &str) -> String {
    hiding(Some(space)).text(text)
}

/// The same when there is no space yet.
fn scrub_blind(text: &str) -> String {
    hiding(None).text(text)
}

fn kind(who: Who) -> &'static str {
    match who {
        Who::Me => "me",
        Who::System => "system",
        Who::Administrators => "administrators",
        Who::Other => "other",
    }
}

/// The owner and the access list of a descriptor, as kinds and counts: `owner=me list=2 protected [+system:1F01FF,
/// +me:1F01FF]` (`+` allows, `-` denies or is a kind not read; `i` after the mask: inherited).
fn shape(read: &Descriptor) -> String {
    if !read.has_access_list {
        return format!("owner={} list=none", kind(read.owner));
    }
    let entries: Vec<String> = read
        .entries
        .iter()
        .map(|ace| {
            format!(
                "{}{}:{:X}{}",
                if ace.allow { '+' } else { '-' },
                kind(ace.who),
                ace.mask,
                if ace.inherited { "i" } else { "" }
            )
        })
        .collect();
    format!(
        "owner={} list={} {} [{}]",
        kind(read.owner),
        read.entries.len(),
        if read.protected { "protected" } else { "inherits" },
        entries.join(",")
    )
}

/// What the folder or file at `path` is, as this process sees it (the way the store looks: `READ_CONTROL`, a link
/// itself): its owner and list in kinds and counts, `absent`, or the number of the error that stopped the look.
fn looks_like(path: &Path) -> String {
    let opened = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path);
    let file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return "absent".to_string(),
        Err(error) => {
            return format!("not-opened os-error={}", error.raw_os_error().unwrap_or(-1));
        }
    };
    let wording =
        tenawa_win::Wording { what: "the security of a folder or file of the test", first_bytes: false };
    let Ok((bytes, _)) = tenawa_win::security_descriptor(file.as_raw_handle(), wording) else {
        return "security-unreadable".to_string();
    };
    match read_descriptor(&bytes, tenawa_win::caller().unwrap()) {
        Ok(read) => shape(&read),
        Err(_) => "descriptor-unreadable".to_string(),
    }
}

/// What the two folders of tenawa hold and what each is, as `looks_like` says it, one fixed name after the other (the
/// names are the store's: `settings.toml`, `service-pipe`, `.lock` and the like).
fn store_facts(dirs: &Dirs) -> String {
    let mut parts = Vec::new();
    for (word, folder) in [("config", &dirs.config), ("data", &dirs.data)] {
        parts.push(format!("{word}: {}", looks_like(folder)));
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .map(|entries| {
                entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()
            })
            .unwrap_or_default();
        names.sort();
        for name in names {
            parts.push(format!("{word}/{name}: {}", looks_like(&folder.join(&name))));
        }
    }
    parts.join("; ")
}

/// A fixed word for why a client could not read the value that names the pipe.
fn why_not_read(error: &ServicePipeError) -> &'static str {
    match error {
        ServicePipeError::NoFolder(_) => "no-data-folder",
        ServicePipeError::NoValueFile(_) => "no-value-file",
        ServicePipeError::NotTheAccountsAlone(_) => "not-the-accounts-alone",
        ServicePipeError::Unreadable(_) => "unreadable",
    }
}

/// What the last answer of a command that prints one JSON object was, in the words of the program: its exit code, the
/// error code and message when it was an error, the count and states of the rows when it was a list of sessions, and
/// the screen when it was a screen. The text is raw (it may hold a path or a name): whoever says it goes through
/// `scrub` (`Scene::gave_up_line` and `Scene::stop` do).
fn describe(code: u32, answer: &Value) -> String {
    let mut parts = vec![format!("exit={code}")];
    if let Some(error) = answer["error"].as_str() {
        parts.push(format!("error={error} message={}", answer["message"].as_str().unwrap_or_default()));
    }
    if let Some(rows) = answer["sessions"].as_array() {
        let states: Vec<&str> = rows.iter().map(|row| row["state"].as_str().unwrap_or("?")).collect();
        parts.push(format!("rows={} states={}", rows.len(), states.join(",")));
    }
    if let Some(screen) = answer["screen"].as_str() {
        parts.push(format!("screen={screen}"));
    }
    if parts.len() == 1 {
        let keys: Vec<&str> =
            answer.as_object().map_or_else(Vec::new, |fields| fields.keys().map(String::as_str).collect());
        parts.push(format!("fields={}", keys.join(",")));
    }
    parts.join(" ")
}

/// The level at which the engine of a scene is started.
enum EngineAt {
    /// The ordinary (medium) level, outside the job, as the rig phase did.
    Ordinary,
    /// The level of this test process (the high level on the runner).
    ThisProcess,
    /// The ordinary level, with a folder of the space first on the `PATH` of the engine and of the service, for
    /// the stand-ins of the tests that start sessions.
    OrdinaryWithStandIns,
}

/// One test: the space (and its engine, when the test needs one), the folders of tenawa inside it, and the service
/// when it runs. The service is the first field, so that it is gone (its job is closed) before the space is.
struct Scene {
    served: Option<HeldChild>,
    space: EngineSpace,
    dirs: Dirs,
    /// The fixed word of the line of this test (`OVERVIEW-LOOK`): a failure of the scene starts with it, so that the
    /// summary of the job copies the failure the way it copies the line of a test that ran to `ok`.
    line: &'static str,
    /// Whether the test has an engine in its space (the diagnosis of the space is said only then).
    engine: bool,
    /// The folder of the space that is first on the `PATH`, for a scene that was made with it.
    stand_ins: Option<PathBuf>,
}

impl Scene {
    fn new(word: &'static str, engine: bool) -> Scene {
        Scene::start(word, engine.then_some(EngineAt::Ordinary))
    }

    /// A scene whose engine is started the way the space starts it (through its guard, with the session and the
    /// folders of the space) by THIS process, so at the level of this process: on the runner the high level, which is
    /// what an engine started in an administrator window is. Everything else is as in `Scene::new`, in the same
    /// order (the store makes its own folders after the engine is up).
    fn with_engine_at_the_level_of_this_process(word: &'static str) -> Scene {
        Scene::start(word, Some(EngineAt::ThisProcess))
    }

    fn start(word: &'static str, engine_at: Option<EngineAt>) -> Scene {
        let mut space = match EngineSpace::new() {
            Ok(space) => space,
            Err(error) => {
                panic!("{word}=the-space-cannot-be-made {}", one_line(&scrub_blind(&error.to_string()), 400))
            }
        };
        let dirs = Dirs { config: space.config_dir(), data: space.data_dir() };
        // Before the engine starts: its `PATH` is fixed then.
        let stand_ins = matches!(engine_at, Some(EngineAt::OrdinaryWithStandIns)).then(|| {
            space.folder_first_on_path().unwrap_or_else(|error| {
                panic!("{word}=no-folder-on-the-path {}", one_line(&scrub_blind(&error.to_string()), 400))
            })
        });
        let mut scene =
            Scene { served: None, space, dirs, line: word, engine: engine_at.is_some(), stand_ins };
        match engine_at {
            Some(EngineAt::Ordinary | EngineAt::OrdinaryWithStandIns) => {
                if let Err(error) = scene.space.start_engine_lowered() {
                    let said = format!("{error}\n{}", scene.space.diagnosis());
                    scene.stop("the-engine-did-not-come-up-at-the-ordinary-level", &said);
                }
            }
            Some(EngineAt::ThisProcess) => {
                if let Err(error) = scene.space.start_engine() {
                    let said = format!("{error}\n{}", scene.space.diagnosis());
                    scene.stop("the-engine-did-not-come-up-at-the-level-of-this-process", &said);
                }
            }
            None => {}
        }
        // This process is elevated; the folders of tenawa are made by the store, which gives them to the account. A
        // folder that is there already was made by this process, and the store refuses it (the owner is the
        // Administrators group and the list is inherited).
        if scene.dirs.config.exists() || scene.dirs.data.exists() {
            scene.stop("the-space-made-a-folder-of-tenawa-before-the-store-did", &store_facts(&scene.dirs));
        }
        if let Err(error) = Store::open(&scene.dirs) {
            let said = format!("{error}; {}", store_facts(&scene.dirs));
            scene.stop("the-store-of-the-test-folders-cannot-be-opened-by-this-elevated-process", &said);
        }
        std::fs::create_dir_all(scene.space.root().join("rig")).unwrap();
        scene
    }

    /// `text` without a path, a host, an account or a pipe value (see `scrub`).
    fn scrub(&self, text: &str) -> String {
        scrub(&self.space, text)
    }

    /// `text` scrubbed, on one line, at most `most` characters long.
    fn cut(&self, text: &str, most: usize) -> String {
        one_line(&self.scrub(text), most)
    }

    /// An answer that a command printed, as a text for a failure: every string in it scrubbed. The answer itself
    /// (what the assertions compare) is the program's own and is not changed.
    fn show(&self, value: &Value) -> String {
        let mut copy = value.clone();
        self.scrub_in(&mut copy);
        copy.to_string()
    }

    fn scrub_in(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.scrub(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.scrub_in(item)),
            Value::Object(fields) => fields.values_mut().for_each(|field| self.scrub_in(field)),
            _ => {}
        }
    }

    /// A failure: the fixed word of this test, a fixed word for what failed (`what` is always a literal), and the
    /// detail, scrubbed and on one line.
    fn stop(&self, what: &str, detail: &str) -> ! {
        panic!("{}={what} {}", self.line, self.cut(detail, 2500))
    }

    /// The failure of a wait that ran out, on ONE line that starts with the fixed word of the test: what was waited
    /// for (`what` is always a literal), how many tries within how long, what the last answer was and, when the test
    /// has an engine, what the space says about it. Everything after the fixed words is scrubbed and cut short.
    fn gave_up_line(&self, what: &str, limit: Duration, tries: usize, last: &str) -> String {
        let engine = if self.engine {
            format!(" engine=[{}]", tail(&self.cut(&self.space.diagnosis(), 4000), 800))
        } else {
            String::new()
        };
        // What the service itself said by then (the end of its error output): a service that logs its reason and
        // answers with an empty screen would otherwise not show it.
        let service = match &self.served {
            Some(held) => format!(" service=[{}]", tail(&self.cut(&held.stderr(), 4000), 600)),
            None => String::new(),
        };
        format!(
            "{}={what} tries={tries} limit={}s last=[{}]{engine}{service}",
            self.line,
            limit.as_secs(),
            self.cut(last, 1200)
        )
    }

    /// Say a line of this test (what it showed), scrubbed.
    fn say(&self, text: &str) {
        println!("{}", self.scrub(text));
    }

    /// The store of the test folders, opened by this (elevated) process; a failure says what the folders are, in kinds.
    fn store(&self) -> Store {
        Store::open(&self.dirs).unwrap_or_else(|error| {
            self.stop(
                "the-store-cannot-be-opened-by-this-elevated-process",
                &format!("{error}; {}", store_facts(&self.dirs)),
            )
        })
    }

    /// The value of `result`, or a failure that says `what` failed (a literal) and why, scrubbed (the error of the
    /// store holds a path).
    fn must<T>(&self, what: &str, result: Result<T, impl std::fmt::Display>) -> T {
        result.unwrap_or_else(|error| self.stop(what, &error.to_string()))
    }

    /// What a command said, scrubbed: its exit code and both of its outputs.
    fn said(&self, report: &Report) -> String {
        self.scrub(&report.both())
    }

    fn rig_dir(&self) -> PathBuf {
        self.space.root().join("rig")
    }

    /// Run `tenawa <words>` at the ordinary level, to its end.
    fn cli(&self, words: &[&str]) -> Report {
        let program = exe();
        let args: Vec<String> = words.iter().map(|word| (*word).to_string()).collect();
        let env = self.space.env();
        let rig_dir = self.rig_dir();
        lowered::run(&Spec {
            program: &program,
            args: &args,
            env: &env,
            cwd: self.space.root(),
            scratch: &rig_dir,
            label: words[0],
            limit: COMMAND_LIMIT,
        })
        .unwrap_or_else(|error| {
            self.stop(
                "a-command-could-not-be-run-at-the-ordinary-level",
                &format!("tenawa {words:?}: {error}"),
            )
        })
    }

    /// Run a command that prints one JSON object: its exit code and the object, as the program printed it.
    fn tool(&self, words: &[&str]) -> (u32, Value) {
        let report = self.cli(words);
        let value = serde_json::from_str(report.stdout.trim()).unwrap_or_else(|error| {
            self.stop(
                "a-command-printed-no-json",
                &format!("tenawa {words:?} ({error}): {}", self.said(&report)),
            )
        });
        (report.exit_code, value)
    }

    /// Start `tenawa serve` as a long-lived child at the ordinary level, held in a job, and wait until it says it is
    /// ready. `new_group`: it leads a new process group (so that a break can be sent to it alone).
    fn serve(&mut self, new_group: bool) {
        let env = self.space.env();
        self.serve_with(&env, new_group);
    }

    /// [`Scene::serve`] with the environment `env` (the one of the space, or the one that has the guard as the engine
    /// program on its `PATH`, so that a service that starts the engine starts the guard in front of it).
    fn serve_with(&mut self, env: &BTreeMap<String, String>, new_group: bool) {
        let program = exe();
        let args = vec!["serve".to_string()];
        let rig_dir = self.rig_dir();
        let held = lowered::start_held(
            &Spec {
                program: &program,
                args: &args,
                env,
                cwd: self.space.root(),
                scratch: &rig_dir,
                label: "serve",
                limit: COMMAND_LIMIT,
            },
            new_group,
        )
        .unwrap_or_else(|error| {
            self.stop("the-service-could-not-be-started-at-the-ordinary-level", &error.to_string())
        });
        let mut tries = 0;
        let ready = wait_until(READY_LIMIT, || {
            tries += 1;
            if held.stderr().contains("service ready") {
                return Some(true);
            }
            matches!(held.wait_for_exit(Duration::ZERO), Ok(Some(_))).then_some(false)
        });
        if ready != Some(true) {
            let last = format!(
                "{} ended={:?} stderr=[{}] stdout=[{}] folders=[{}]",
                if ready.is_none() { "time-was-up" } else { "it-ended-first" },
                held.wait_for_exit(Duration::ZERO),
                self.scrub(held.stderr().trim()),
                self.scrub(held.stdout().trim()),
                store_facts(&self.dirs)
            );
            panic!("{}", self.gave_up_line("the-service-was-not-ready", READY_LIMIT, tries, &last));
        }
        self.served = Some(held);
    }

    fn served(&self) -> &HeldChild {
        self.served.as_ref().expect("the service of this test was not started")
    }

    fn serve_pid(&self) -> u32 {
        self.served().process_id()
    }

    /// The pipe of the service by its full name, as a client reads it from the data folder of the test (the value is
    /// never printed).
    fn pipe_name(&self) -> String {
        let value = read_service_pipe(&self.dirs.data, u32::MAX).unwrap_or_else(|error| {
            self.stop(
                "the-value-that-names-the-pipe-cannot-be-read-by-this-elevated-process",
                &format!("{}: {}", why_not_read(&error), store_facts(&self.dirs)),
            )
        });
        service_pipe_name(value.expose()).unwrap().expose().to_string()
    }

    /// A session that prints `42` and stays, made in the engine of the space by this (elevated) process.
    fn open_session(&self) -> String {
        self.open_session_of(&SESSION)
    }

    /// The engine of the space, as this (elevated) process asks it.
    fn engine_of_the_space(&self) -> (tokio::runtime::Runtime, SocketEngine) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let engine = SocketEngine::new(self.space.socket_path())
            .with_connect_timeout(Duration::from_secs(10))
            .with_call_timeout(Duration::from_secs(10));
        (runtime, engine)
    }

    /// A session that runs `argv`, made in the engine of the space by this (elevated) process.
    fn open_session_of(&self, argv: &[&str]) -> String {
        let (runtime, engine) = self.engine_of_the_space();
        let mut request = RunRequest::new(argv.iter().copied());
        request.no_parent = true;
        request.name = Some("calc".to_string());
        let started = runtime.block_on(engine.run(&request)).unwrap_or_else(|error| {
            self.stop("the-session-could-not-be-opened", &format!("{error}\n{}", self.space.diagnosis()))
        });
        started.address.clone()
    }

    /// `tenawa look` of a session until its screen shows `42`: the answer.
    fn look_at_42(&self, id: &str) -> Value {
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let found = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let (code, answer) = self.tool(&["look", "--id", id]);
            last = describe(code, &answer);
            (code == 0 && answer["screen"].as_str().is_some_and(|screen| screen.contains("42")))
                .then_some(answer)
        });
        found.unwrap_or_else(|| {
            panic!("{}", self.gave_up_line("the-screen-never-showed-42", SCREEN_LIMIT, tries, &last))
        })
    }

    /// `tenawa look` of a session until its screen holds `mark` at least `times` times: that screen.
    fn screen_with(&self, id: &str, mark: &str, times: usize) -> String {
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let found = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let (code, answer) = self.tool(&["look", "--id", id]);
            last = describe(code, &answer);
            answer["screen"]
                .as_str()
                .filter(|screen| code == 0 && screen.matches(mark).count() >= times)
                .map(str::to_string)
        });
        found.unwrap_or_else(|| {
            panic!(
                "{}",
                self.gave_up_line("the-screen-never-showed-what-was-waited-for", SCREEN_LIMIT, tries, &last)
            )
        })
    }

    /// The process that the engine names as the program in front of a session, once it is `program` (a file of the
    /// system folder), held open: its image and the moment it was made are checked, so that no other process is
    /// watched under its number.
    fn program_in_front(&self, id: &str, program: &str, begun: SystemTime) -> Watched {
        let (runtime, engine) = self.engine_of_the_space();
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let found = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let asked = runtime.block_on(engine.get(id));
            let front = asked.as_ref().ok().and_then(|terminal| terminal.foreground.clone());
            let name = front.as_ref().map(|front| front.name.clone());
            last = name.unwrap_or_default();
            let front = front.filter(|front| front.name.eq_ignore_ascii_case(program))?;
            watch(u32::try_from(front.pid?).ok()?, program, begun)
        });
        found.unwrap_or_else(|| {
            panic!("{}", self.gave_up_line("the-program-never-came-to-the-front", SCREEN_LIMIT, tries, &last))
        })
    }

    /// The screen of a session once it shows `42` and two reads of it, one after the other, are the same (a prompt that
    /// is drawn a moment later does not count as a change that the service made).
    fn settled_screen(&self, id: &str) -> String {
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let mut before: Option<String> = None;
        let found = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let (code, answer) = self.tool(&["look", "--id", id]);
            last = describe(code, &answer);
            let screen = answer["screen"].as_str().filter(|screen| code == 0 && screen.contains("42"))?;
            let screen = screen.trim_end().to_string();
            if before.as_deref() == Some(screen.as_str()) {
                return Some(screen);
            }
            before = Some(screen);
            None
        });
        found.unwrap_or_else(|| {
            panic!(
                "{}",
                self.gave_up_line("the-screen-never-settled-with-42-on-it", SCREEN_LIMIT, tries, &last)
            )
        })
    }

    /// The row of a session in `tenawa overview --scope all`, if it is there, and what the overview said (for the
    /// failure of a wait for the row).
    fn row_and_last(&self, id: &str) -> (Option<Value>, String) {
        let (code, answer) = self.tool(&["overview", "--scope", "all"]);
        let last = describe(code, &answer);
        if code != 0 {
            self.stop("the-overview-failed", &last);
        }
        let row = answer["sessions"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == json!(id)).cloned());
        (row, last)
    }

    /// The row of a session in `tenawa overview --scope all`, if it is there.
    fn row_of(&self, id: &str) -> Option<Value> {
        self.row_and_last(id).0
    }

    /// The row of a session once the overview lists it.
    fn row_when_listed(&self, id: &str) -> Value {
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let found = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let (row, said) = self.row_and_last(id);
            last = said;
            row
        });
        found.unwrap_or_else(|| {
            panic!(
                "{}",
                self.gave_up_line("the-session-never-showed-in-the-overview", SCREEN_LIMIT, tries, &last)
            )
        })
    }

    /// What the files under `folder` are: path (relative) and size, in order.
    fn files_under(folder: &Path) -> Vec<(String, u64)> {
        fn walk(base: &Path, folder: &Path, into: &mut Vec<(String, u64)>) {
            let Ok(entries) = std::fs::read_dir(folder) else { return };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(base, &path, into);
                } else {
                    let size = entry.metadata().map_or(0, |meta| meta.len());
                    into.push((path.strip_prefix(base).unwrap().display().to_string(), size));
                }
            }
        }
        let mut files = Vec::new();
        walk(folder, folder, &mut files);
        files.sort();
        files
    }
}

/// A program of the system folder, by its file name.
fn system_program(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("System32").join(name)
}

/// A process held open by its number, when its image is the program `name` of the system folder and it was made no
/// earlier than `begun`. (The image is named the long way on some systems: both ways are tried.)
fn watch(pid: u32, name: &str, begun: SystemTime) -> Option<Watched> {
    let program = system_program(name);
    let floor = rig::creation_floor(begun);
    Watched::open(pid, &program, floor).ok().or_else(|| {
        let long = std::fs::canonicalize(&program).ok()?.display().to_string();
        let long = long.strip_prefix(r"\\?\").unwrap_or(&long);
        Watched::open(pid, Path::new(long), floor).ok()
    })
}

/// Where PSReadLine keeps the lines a person typed, under an `APPDATA` folder.
const PS_HISTORY: [&str; 4] = ["Microsoft", "Windows", "PowerShell", "PSReadLine"];

/// Whether a history file of PowerShell under `app_data` holds `line` as one of its lines. Nothing of the file goes
/// anywhere: the answer is yes or no.
fn history_holds(app_data: &str, line: &str) -> bool {
    let mut path = PathBuf::from(app_data);
    path.extend(PS_HISTORY);
    path.push("ConsoleHost_history.txt");
    std::fs::read(path)
        .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).lines().any(|held| held.trim() == line))
}

// ---- a process at the high level: this test process is the elevated one on the runner

/// Run `tenawa <words>` as this (elevated) process would, to its end or at most `limit`, with the environment of the
/// space: what it printed and its exit code. A process that is still running at the limit is ended through the
/// handle that is held to it, and that is an error.
fn run_high(scene: &Scene, words: &[&str], limit: Duration) -> Result<(Option<i32>, String, String), String> {
    let out_path = scene.rig_dir().join(format!("high-{}.out", words[0]));
    let err_path = scene.rig_dir().join(format!("high-{}.err", words[0]));
    let mut command = scene.space.command(exe());
    command
        .args(words)
        .current_dir(scene.space.root())
        .stdin(Stdio::null())
        .stdout(Stdio::from(File::create(&out_path).map_err(|error| error.to_string())?))
        .stderr(Stdio::from(File::create(&err_path).map_err(|error| error.to_string())?));
    let mut child = {
        let _spawning = rig::spawn_lock();
        command.spawn().map_err(|error| format!("the program could not be started: {error}"))?
    };
    let began = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if began.elapsed() < limit => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("it did not end within {} s and was ended", limit.as_secs()));
            }
            Err(error) => return Err(format!("it cannot be waited for: {error}")),
        }
    };
    let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
    Ok((status.code(), read(&out_path), read(&err_path)))
}

// ---- pipes of this test: a pipe made with a descriptor of its own, and a reader that counts what arrives

fn me() -> String {
    sid_to_string(&tenawa_win::caller().unwrap().sid).unwrap()
}

/// What the service's own pipe looks like: this account owns it, protected, SYSTEM and this account with full control.
fn the_service_list() -> String {
    format!("O:{me}D:P(A;;FA;;;SY)(A;;FA;;;{me})", me = me())
}

/// A pipe server under `name` with the descriptor `sddl`, in the runtime this is called in.
fn make_pipe(name: &str, sddl: &str, reject_remote: bool) -> std::io::Result<NamedPipeServer> {
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: `wide` is a null-terminated UTF-16 string and `descriptor` is a place for the pointer that is made.
    #[allow(unsafe_code)]
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap(),
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options.pipe_mode(PipeMode::Byte).max_instances(4).reject_remote_clients(reject_remote);
    // SAFETY: `attributes` is a valid SECURITY_ATTRIBUTES that points at a valid descriptor and outlives the call.
    #[allow(unsafe_code)]
    let created = unsafe {
        options.create_with_security_attributes_raw(name, std::ptr::addr_of_mut!(attributes).cast())
    };
    // SAFETY: `descriptor` was allocated by the conversion above and nothing uses it after the pipe is made.
    #[allow(unsafe_code)]
    let _ = unsafe { LocalFree(descriptor) };
    created
}

/// A pipe made in a thread of its own that waits for one client and counts the bytes that client sends before it
/// goes away.
struct Planted {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<(bool, usize)>>,
}

impl Planted {
    /// Make the pipe now (the answer says whether it could be made), then wait for a client in the thread.
    fn make(name: &str, sddl: &str, reject_remote: bool) -> Result<Planted, String> {
        let (ready, ready_at) = std::sync::mpsc::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (name, sddl) = (name.to_string(), sddl.to_string());
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async move {
                let mut server = match make_pipe(&name, &sddl, reject_remote) {
                    Ok(server) => server,
                    Err(error) => {
                        let _ = ready.send(Err(error.to_string()));
                        return (false, 0);
                    }
                };
                let _ = ready.send(Ok(()));
                let connected = tokio::select! {
                    done = server.connect() => done.is_ok(),
                    _ = stopped => false,
                };
                if !connected {
                    return (false, 0);
                }
                let mut bytes = 0usize;
                let mut buffer = [0u8; 512];
                while let Ok(Ok(read)) =
                    tokio::time::timeout(Duration::from_secs(3), server.read(&mut buffer)).await
                {
                    if read == 0 {
                        break;
                    }
                    bytes += read;
                }
                (true, bytes)
            })
        });
        match ready_at.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => Ok(Planted { stop: Some(stop), thread: Some(thread) }),
            Ok(Err(error)) => Err(error),
            Err(error) => Err(format!("the pipe was not made in time: {error}")),
        }
    }

    /// Stop waiting and say whether a client connected and how many bytes it sent.
    fn finish(mut self) -> (bool, usize) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.thread.take().map_or((false, 0), |thread| thread.join().unwrap_or((false, 0)))
    }
}

/// Open the pipe to read its security (and no other right), trying again while no instance is free or there.
fn open_for_security(scene: &Scene, name: &str) -> std::fs::File {
    let mut tries = 0;
    let mut last = "no try was made".to_string();
    let found = wait_until(PIPE_OPEN_LIMIT, || {
        tries += 1;
        match std::fs::OpenOptions::new().access_mode(READ_CONTROL).open(name) {
            Ok(file) => Some(Ok(file)),
            Err(error) if matches!(error.raw_os_error(), Some(PIPE_BUSY | FILE_NOT_FOUND)) => {
                last = format!("os-error={}", error.raw_os_error().unwrap_or(-1));
                None
            }
            Err(error) => Some(Err(error)),
        }
    });
    match found {
        Some(Ok(file)) => file,
        Some(Err(error)) => {
            scene.stop("the-pipe-of-the-service-cannot-be-opened-to-read-its-security", &error.to_string())
        }
        None => panic!(
            "{}",
            scene.gave_up_line(
                "the-pipe-of-the-service-had-no-instance-to-open",
                PIPE_OPEN_LIMIT,
                tries,
                &last
            )
        ),
    }
}

// ---- the tests

#[test]
fn serve_at_medium_answers_status_over_its_pipe() {
    let mut scene = Scene::new("SERVE-STATUS", false);
    scene.serve(false);
    let (code, status) = scene.tool(&["status", "--json"]);
    assert!(code == 0, "SERVE-STATUS={}", scene.show(&status));
    assert!(
        status["service"]["running"] == json!(true),
        "SERVE-STATUS=the service did not answer: {}",
        scene.show(&status)
    );
    assert!(status["service"]["pid"] == json!(scene.serve_pid()), "SERVE-STATUS={}", scene.show(&status));
    // This computer is alone: no role, no joined computer (the service only serves this computer).
    assert!(status["role"].is_null(), "SERVE-STATUS={}", scene.show(&status));
    assert!(status["computers"] == json!([]), "SERVE-STATUS={}", scene.show(&status));
    // The service runs at the ordinary level, which it refuses to leave (decision 0102): at any other it ends at once.
    println!("SERVE-STATUS=running role=alone computers=0 (the service runs only at the ordinary level)");
}

#[test]
fn overview_and_look_answer_over_the_cli_at_medium() {
    let mut scene = Scene::new("OVERVIEW-LOOK", true);
    let id = scene.open_session();
    scene.serve(false);
    let row = scene.row_when_listed(&id);
    assert!(
        row["hidden"] == json!(false),
        "OVERVIEW-LOOK=a session that was never hidden: {}",
        scene.show(&row)
    );
    let looked = scene.look_at_42(&id);
    assert!(looked["id"] == json!(id), "OVERVIEW-LOOK={}", scene.show(&looked));
    println!("OVERVIEW-LOOK=listed look-shows-42 session-in-overview=true");
}

#[test]
fn a_tool_that_windows_does_not_offer_is_refused_and_the_screen_does_not_change() {
    let mut scene = Scene::new("CHANGING-TOOLS", true);
    let id = scene.open_session();
    scene.serve(false);
    let before = scene.settled_screen(&id);
    // Two tools that are not in the table: one would ask an outside address, one would call a function of the engine.
    let (asked_code, asked) = scene.tool(&["accounts"]);
    let (call_code, called) = scene.tool(&["engine_call", "--function", "terminal.send"]);
    assert!(
        (asked_code, asked["error"].as_str()) == (1, Some("unsupported")),
        "CHANGING-TOOLS={}",
        scene.show(&asked)
    );
    assert!(
        (call_code, called["error"].as_str()) == (1, Some("unsupported")),
        "CHANGING-TOOLS={}",
        scene.show(&called)
    );
    // Time for anything that was done to show.
    std::thread::sleep(Duration::from_secs(2));
    let after = scene.settled_screen(&id);
    assert!(
        before == after,
        "CHANGING-TOOLS=the screen changed: before=[{}] after=[{}]",
        scene.cut(&before, 400),
        scene.cut(&after, 400)
    );
    let (code, overview) = scene.tool(&["overview", "--scope", "all"]);
    assert!(
        code == 0 && overview["sessions"].as_array().is_some_and(|rows| rows.len() == 1),
        "CHANGING-TOOLS=there is not exactly one session: {}",
        scene.show(&overview)
    );
    println!("CHANGING-TOOLS=unsupported accounts engine_call screen-unchanged");
}

#[test]
fn what_is_said_into_a_command_prompt_is_run_and_look_shows_it() {
    let mut scene = Scene::new("SAY-CMD", true);
    let id = scene.open_session();
    scene.serve(false);
    scene.look_at_42(&id);
    // The number is what the command prompt computes: the text that is typed does not hold it.
    let (code, said) = scene.tool(&["say", "--id", &id, "--text", "set /a 1234*5678"]);
    assert!(code == 0 && said["ok"] == json!(true), "SAY-CMD={}", scene.show(&said));
    scene.screen_with(&id, "7006652", 1);
    println!("SAY-CMD=said look-shows-the-result");
}

#[test]
fn what_is_said_into_powershell_is_run_and_the_history_file_is_asked_about() {
    let mut scene = Scene::new("SAY-POWERSHELL", true);
    // The history of the lines that are typed is a file of the account. On a runner of GitHub, which is thrown away,
    // it is asked whether the line got there; anywhere else PowerShell is told to save nothing, and nothing is read.
    let runner = std::env::var("GITHUB_ACTIONS").is_ok_and(|value| value == "true");
    let mut argv = vec!["powershell.exe", "-NoLogo", "-NoProfile"];
    if !runner {
        argv.extend(["-NoExit", "-Command", "Set-PSReadLineOption -HistorySaveStyle SaveNothing"]);
    }
    let id = scene.open_session_of(&argv);
    scene.serve(false);
    scene.screen_with(&id, "PS ", 1);
    let line = "1234*5678";
    let (code, said) = scene.tool(&["say", "--id", &id, "--text", line]);
    assert!(code == 0 && said["ok"] == json!(true), "SAY-POWERSHELL={}", scene.show(&said));
    scene.screen_with(&id, "7006652", 1);
    let history = if runner {
        // Written after the line was taken: give it a moment. The environment of the space gives the engine an
        // `APPDATA` of its own; PowerShell may go by the account's all the same.
        std::thread::sleep(Duration::from_secs(3));
        let account = std::env::var("APPDATA").unwrap_or_default();
        let space = scene.space.env().get("APPDATA").cloned().unwrap_or_default();
        if history_holds(&account, line) || history_holds(&space, line) { "written" } else { "not-written" }
    } else {
        "not-asked"
    };
    scene.say(&format!("SAY-POWERSHELL=said look-shows-the-result WINFACT-PS-HISTORY={history}"));
}

#[test]
fn keys_that_are_pressed_type_a_line_that_the_session_runs() {
    let mut scene = Scene::new("PRESS-KEYS", true);
    let id = scene.open_session();
    scene.serve(false);
    scene.settled_screen(&id);
    let (look_code, looked) = scene.tool(&["look", "--id", &id]);
    let token = match looked["screen_token"].as_str() {
        Some(token) if look_code == 0 => token.to_string(),
        _ => scene.stop("the-look-gave-no-screen-token", &scene.show(&looked)),
    };
    let mut words = vec!["press", "--id", &id, "--screen_token", &token];
    for key in ["e", "c", "h", "o", "space", "7", "7", "7", "enter"] {
        words.extend(["--keys", key]);
    }
    let (code, pressed) = scene.tool(&words);
    assert!(code == 0 && pressed["ok"] == json!(true), "PRESS-KEYS={}", scene.show(&pressed));
    // Once in the line that was typed and once in what the command printed.
    scene.screen_with(&id, "777", 2);
    println!("PRESS-KEYS=pressed line-typed-and-run");
}

#[test]
fn stop_turn_stops_a_running_program_of_a_session() {
    let mut scene = Scene::new("STOP-TURN", true);
    let begun = SystemTime::now();
    let id = scene.open_session_of(&["cmd.exe", "/d", "/k", "ping -n 60 127.0.0.1"]);
    scene.serve(false);
    let ping = scene.program_in_front(&id, "PING.EXE", begun);
    assert!(!ping.has_ended(Duration::ZERO), "STOP-TURN=the program ended before it was stopped");
    let (code, stopped) = scene.tool(&["stop_turn", "--id", &id]);
    assert!(code == 0 && stopped["ok"] == json!(true), "STOP-TURN={}", scene.show(&stopped));
    // Well before the sixty echoes are through.
    assert!(
        ping.has_ended(Duration::from_secs(10)),
        "STOP-TURN=the program still runs: {}",
        scene.show(&stopped)
    );
    println!("STOP-TURN=stopped the-program-ended");
}

#[test]
fn end_session_leaves_no_process_of_the_session() {
    let mut scene = Scene::new("END-SESSION", true);
    let begun = SystemTime::now();
    let id = scene.open_session_of(&["cmd.exe", "/d", "/k", "ping -n 60 127.0.0.1"]);
    scene.serve(false);
    let ping = scene.program_in_front(&id, "PING.EXE", begun);
    let (runtime, engine) = scene.engine_of_the_space();
    let terminal = scene.must("the-session-cannot-be-asked-for", runtime.block_on(engine.get(&id)));
    let prompt = match terminal.pid.and_then(|pid| u32::try_from(pid).ok()) {
        Some(pid) => watch(pid, "cmd.exe", begun),
        None => None,
    };
    let Some(prompt) = prompt else {
        scene.stop("the-command-prompt-of-the-session-cannot-be-watched", "");
    };
    assert!(
        !ping.has_ended(Duration::ZERO) && !prompt.has_ended(Duration::ZERO),
        "END-SESSION=a process ended before the session was"
    );
    let (code, ended) = scene.tool(&["end_session", "--id", &id]);
    assert!(code == 0 && ended["ok"] == json!(true), "END-SESSION={}", scene.show(&ended));
    let left = [&ping, &prompt].iter().filter(|held| !held.has_ended(Duration::from_secs(10))).count();
    assert!(left == 0, "END-SESSION=a process of the session is left");
    let row = scene.row_of(&id);
    assert!(row.is_none(), "END-SESSION=the session is still in the overview");
    println!("END-SESSION=ended processes-left=0 gone-from-the-overview");
}

#[test]
fn keep_alive_answers_for_a_session_on_windows() {
    let mut scene = Scene::new("KEEP-ALIVE", true);
    let id = scene.open_session();
    scene.serve(false);
    scene.look_at_42(&id);
    let (on_code, on) = scene.tool(&["keep_alive", "--id", &id, "--on=true"]);
    assert!(on_code == 0 && on["kept"] == json!(true), "KEEP-ALIVE={}", scene.show(&on));
    let (off_code, off) = scene.tool(&["keep_alive", "--id", &id, "--on=false"]);
    assert!(off_code == 0 && off["kept"] == json!(false), "KEEP-ALIVE={}", scene.show(&off));
    println!("KEEP-ALIVE=kept-true then-false");
}

#[test]
fn say_to_a_hidden_session_answers_an_inside_caller_as_everywhere() {
    // The command line asks as an inside caller, which may type into a hidden session; the outside callers, for whom
    // it is not there, have no way in on Windows (and the rule for them is tested with the tools, on Windows too).
    let mut scene = Scene::new("SAY-HIDDEN", true);
    speak_english(&scene);
    let id = scene.open_session();
    scene.serve(false);
    scene.look_at_42(&id);
    let hidden = scene.cli(&["hide", &id]);
    assert!(hidden.exit_code == 0, "SAY-HIDDEN={}", scene.said(&hidden));
    let (code, said) = scene.tool(&["say", "--id", &id, "--text", "set /a 1234*5678"]);
    assert!(code == 0 && said["ok"] == json!(true), "SAY-HIDDEN={}", scene.show(&said));
    scene.screen_with(&id, "7006652", 1);
    let row = scene.row_of(&id).expect("SAY-HIDDEN=an inside caller still sees the hidden session");
    assert!(row["hidden"] == json!(true), "SAY-HIDDEN={}", scene.show(&row));
    println!("SAY-HIDDEN=said-as-inside-caller still-hidden");
}

#[test]
fn hide_marks_the_session_and_the_command_line_shows_it_as_hidden() {
    // What this test shows, and what it cannot: the command line asks as an INSIDE caller (`cli`), and an inside
    // caller sees a hidden session with its row marked `hidden: true`; the outside view, in which the session is
    // not there at all, belongs to the outside callers: the test of a hidden session and the outside entrance shows
    // that. So here: the hide
    // is made by the real command, the row and the screen say hidden, the mark is in the file of the test folder,
    // and `unhide` takes all of it back.
    let mut scene = Scene::new("HIDE", true);
    speak_english(&scene);
    let id = scene.open_session();
    scene.serve(false);
    scene.look_at_42(&id);
    let marked = |scene: &Scene| {
        scene
            .must("the-marks-cannot-be-read", scene.store().marked(Mark::Hidden))
            .iter()
            .any(|mark| *mark == id)
    };
    assert!(!marked(&scene), "HIDE=the session was marked before it was hidden");
    let hidden = scene.cli(&["hide", &id]);
    assert!(hidden.exit_code == 0, "HIDE={}", scene.said(&hidden));
    assert!(hidden.stdout.contains("hidden now"), "HIDE={}", scene.said(&hidden));
    let row = scene.row_of(&id).expect("HIDE=an inside caller still sees the hidden session");
    assert!(row["hidden"] == json!(true), "HIDE={}", scene.show(&row));
    let (code, looked) = scene.tool(&["look", "--id", &id]);
    assert!((code, &looked["hidden"]) == (0, &json!(true)), "HIDE={}", scene.show(&looked));
    assert!(marked(&scene), "HIDE=the mark of the hidden session is not in the file of the test folder");
    let shown = scene.cli(&["unhide", &id]);
    assert!(shown.exit_code == 0, "HIDE={}", scene.said(&shown));
    assert!(shown.stdout.contains("shown again"), "HIDE={}", scene.said(&shown));
    let row = scene.row_of(&id).expect("HIDE=the session is in the overview again");
    assert!(row["hidden"] == json!(false), "HIDE={}", scene.show(&row));
    assert!(!marked(&scene), "HIDE=the mark is still there after `unhide`");
    println!(
        "HIDE=marked-and-shown-hidden row-hidden=true look-hidden=true mark-in-file unhidden-takes-all-back"
    );
}

#[test]
fn a_cli_at_high_talks_to_the_service_at_medium() {
    let reading = lowered::own_integrity();
    if !matches!(&reading, Ok(rig::Integrity::High)) {
        println!(
            "CLI-AT-HIGH=unknown this test process does not run at the high level ({})",
            scrub_blind(&format!("{reading:?}"))
        );
        return;
    }
    // With an engine and one session, so that the list of `overview` at the high level can only come from the engine
    // through the service at the ordinary level: `engine_down` (the answer of a service with no engine) is a failure.
    let mut scene = Scene::new("CLI-AT-HIGH", true);
    let id = scene.open_session();
    scene.serve(false);
    scene.look_at_42(&id);
    let (code, out, err) =
        run_high(&scene, &["status", "--json"], Duration::from_secs(60)).unwrap_or_else(|why| {
            scene.stop("the-status-could-not-be-run-at-the-high-level", &why);
        });
    let status: Value = serde_json::from_str(out.trim()).unwrap_or_else(|error| {
        scene.stop("the-status-printed-no-json-at-the-high-level", &format!("({error}): {out} / {err}"))
    });
    let (overview_exit, overview, overview_err) =
        run_high(&scene, &["overview", "--scope", "all"], Duration::from_secs(60))
            .unwrap_or_else(|why| scene.stop("the-overview-could-not-be-run-at-the-high-level", &why));
    let overview_json = serde_json::from_str::<Value>(overview.trim()).ok();
    // The judge gets the program's own words; what the judge says is scrubbed when it is printed.
    let talk = HighTalk {
        status_exit: code,
        status_running: status["service"]["running"] == json!(true),
        status_error: format!("{} {}", status["last_error"].as_str().unwrap_or_default(), err.trim()),
        overview_exit,
        overview_answered: overview_json.as_ref().is_some_and(|answer| answer["sessions"].is_array()),
        overview_lists_the_session: overview_json.as_ref().is_some_and(|answer| {
            answer["sessions"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == json!(id)))
        }),
        overview_said: match &overview_json {
            Some(answer) => format!(
                "{} {}",
                answer["error"].as_str().unwrap_or_default(),
                answer["message"].as_str().unwrap_or_default()
            ),
            None => format!("{} {}", overview.trim(), overview_err.trim()),
        },
    };
    match judge_cli_at_high(&talk) {
        Ok(line) => scene.say(&line),
        Err(why) => scene.stop("the-command-line-at-the-high-level-did-not-talk-to-the-service", &why),
    }
}

#[test]
fn the_service_pipe_is_protected_to_system_and_the_account_on_every_instance() {
    let mut scene = Scene::new("SERVICE-PIPE", false);
    scene.serve(false);
    let name = scene.pipe_name();
    // Three instances in a row: each is opened (to read its security and nothing else) while the one before it is
    // still held, so each is a different instance that the service made.
    let handles: Vec<File> = (0..3).map(|_| open_for_security(&scene, &name)).collect();
    let mut masks = Vec::new();
    let mut labels = Vec::new();
    for (number, file) in handles.iter().enumerate() {
        let wording = tenawa_win::Wording { what: "the security of the service's pipe", first_bytes: false };
        let (bytes, _) =
            tenawa_win::security_descriptor(file.as_raw_handle(), wording).unwrap_or_else(|error| {
                panic!("SERVICE-PIPE=instance {number}: {}", scene.scrub(&error.to_string()))
            });
        let caller = scene.must("the-caller-cannot-be-read", tenawa_win::caller());
        let read = scene.must("the-security-of-the-pipe-cannot-be-read", read_descriptor(&bytes, caller));
        assert!(
            read.owner == Who::Me,
            "SERVICE-PIPE=instance {number}: the owner is not the account ({})",
            shape(&read)
        );
        assert!(
            judge_service_pipe(&read) == Verdict::Trust,
            "SERVICE-PIPE=instance {number}: {}",
            shape(&read)
        );
        let mask_of = |who: Who| read.entries.iter().find(|entry| entry.who == who).map(|entry| entry.mask);
        masks.push((mask_of(Who::System), mask_of(Who::Me)));
        let label = descriptor_with_label(file).and_then(|bytes| rig::label_of(&bytes)).map_or_else(
            |why| format!("unreadable({why})"),
            |label| label.map_or_else(|| "none".to_string(), rig::Integrity::word),
        );
        labels.push(label);
    }
    assert!(masks.windows(2).all(|pair| pair[0] == pair[1]), "SERVICE-PIPE=the instances differ: {masks:?}");
    let shown = |mask: Option<u32>| mask.map_or_else(|| "none".to_string(), |mask| format!("0x{mask:08X}"));
    assert!(
        labels.iter().all(|label| *label == labels[0]),
        "SERVICE-PIPE=the labels differ: {}",
        scene.scrub(&format!("{labels:?}"))
    );
    scene.say(&format!(
        "SERVICE-PIPE=owner-me exact masks={}/{} label={} instances=3",
        shown(masks[0].0),
        shown(masks[0].1),
        labels[0]
    ));
    drop(handles);
}

#[test]
fn a_name_taken_before_the_service_stops_serve_and_a_planted_pipe_gets_no_byte() {
    let scene = Scene::new("NAME-TAKEN", false);
    speak_english(&scene);
    // The value that names the pipe, as the service would have made it (the store of this account makes it).
    let value = scene.must("the-value-that-names-the-pipe-cannot-be-made", scene.store().service_pipe());
    let name = service_pipe_name(value.expose())
        .expect("NAME-TAKEN=the value of the store does not make a pipe name")
        .expose()
        .to_string();

    // (a) Another process makes a pipe under the name first: `serve` does not start, and says so without the name.
    let planted = Planted::make(&name, &the_service_list(), true)
        .unwrap_or_else(|why| panic!("NAME-TAKEN=the pipe could not be planted: {}", scene.scrub(&why)));
    let refused = scene.cli(&["serve"]);
    let (connected, bytes) = planted.finish();
    // The leak check comes first and says only a fixed word and lengths: the text may hold what it looks for, and the
    // log of the job is public.
    for (which, said) in [("standard output", &refused.stdout), ("standard error", &refused.stderr)] {
        assert!(
            !said.contains(value.expose()) && !said.contains("tnw_pipe_") && !said.contains(r"\\.\pipe"),
            "NAME-TAKEN=the {which} of `serve` holds the value or the name of the pipe ({} bytes of text; it is not printed)",
            said.len()
        );
    }
    assert!(
        refused.exit_code == 1,
        "NAME-TAKEN=serve must end with the refusal code: {}",
        scene.said(&refused)
    );
    assert!(refused.stderr.contains("in use already"), "NAME-TAKEN={}", scene.said(&refused));
    assert!(!refused.stderr.contains("service ready"), "NAME-TAKEN={}", scene.said(&refused));
    assert!(!connected && bytes == 0, "NAME-TAKEN=the service connected to the planted pipe ({bytes} bytes)");

    // (b) A pipe that is NOT the account's alone under the name, and no service: the command line sends it nothing and
    // says the service cannot be reached. It may not be able to open the planted pipe at all (the pipe was made by
    // the elevated test process), or it may open it, read its descriptor and refuse: both are the claim, and the line
    // says which way it went (`serve_judge::judge_planted_pipe`).
    let wide = format!("O:{me}D:P(A;;FA;;;SY)(A;;FA;;;{me})(A;;FA;;;WD)", me = me());
    let planted = Planted::make(&name, &wide, true).unwrap_or_else(|why| {
        panic!("NAME-TAKEN=the second pipe could not be planted: {}", scene.scrub(&why))
    });
    let (overview_code, overview) = scene.tool(&["overview", "--scope", "all"]);
    let (_, status) = scene.tool(&["status", "--json"]);
    let (planted_connected, planted_bytes) = planted.finish();
    let way = judge_planted_pipe(
        planted_connected,
        planted_bytes,
        overview_code,
        overview["error"].as_str(),
        overview["message"].as_str().unwrap_or_default(),
    )
    .unwrap_or_else(|why| scene.stop("the-planted-pipe-was-not-met-as-claimed", &why));
    assert!(status["service"]["running"] == json!(false), "NAME-TAKEN={}", scene.show(&status));
    scene.say(&format!("NAME-TAKEN=serve-refused-without-the-name planted-pipe-got-0-bytes {way}"));
}

#[test]
fn a_second_serve_command_on_the_same_folder_ends_well_and_says_already_running() {
    let mut scene = Scene::new("SECOND-SERVE", false);
    scene.serve(false);
    let second = scene.cli(&["serve"]);
    assert!(
        second.exit_code == 0,
        "SECOND-SERVE=a second serve ends well so that nothing starts it again: {}",
        scene.said(&second)
    );
    assert!(second.stderr.contains("already running"), "SECOND-SERVE={}", scene.said(&second));
    // The first one goes on.
    let (_, status) = scene.tool(&["status", "--json"]);
    assert!(status["service"]["running"] == json!(true), "SECOND-SERVE={}", scene.show(&status));
    assert!(status["service"]["pid"] == json!(scene.serve_pid()), "SECOND-SERVE={}", scene.show(&status));
    println!("SECOND-SERVE=already-running exit=0 first-service-goes-on");
}

#[test]
fn no_service_is_server_unreachable_and_nothing_is_made() {
    let scene = Scene::new("NO-SERVICE", false);
    let before = (Scene::files_under(&scene.dirs.data), Scene::files_under(&scene.dirs.config));
    assert!(
        !scene.dirs.data.join("service-pipe").exists(),
        "NO-SERVICE=the value was there before the test began"
    );
    for words in [&["overview", "--scope", "all"][..], &["my_turn"]] {
        let (code, answer) = scene.tool(words);
        assert!(
            (code, answer["error"].as_str()) == (1, Some("server_unreachable")),
            "NO-SERVICE={words:?}: {}",
            scene.show(&answer)
        );
    }
    let after = (Scene::files_under(&scene.dirs.data), Scene::files_under(&scene.dirs.config));
    assert!(
        before == after,
        "NO-SERVICE=a command line made or changed a file of the test folders: {} files in the data folder before, {} after; {} in the config folder before, {} after",
        before.0.len(),
        after.0.len(),
        before.1.len(),
        after.1.len()
    );
    assert!(
        !scene.dirs.data.join("service-pipe").exists(),
        "NO-SERVICE=the command line made the value file"
    );
    println!("NO-SERVICE=server_unreachable nothing-made");
}

#[test]
fn the_service_pipe_refuses_a_remote_client() {
    let mut scene = Scene::new("REMOTE", false);
    scene.serve(false);
    let tail =
        scene.pipe_name().rsplit('\\').next().expect("REMOTE=the pipe name has no last part").to_string();
    // A control: a pipe of this test that accepts remote clients, opened the same way. If that cannot be opened
    // from this computer, no remote open can be made here, and nothing is shown.
    let control_name = format!("tnw_remote_control_{}", std::process::id());
    let control = Planted::make(&format!(r"\\.\pipe\{control_name}"), "D:(A;;FA;;;WD)", false)
        .unwrap_or_else(|why| panic!("REMOTE=the control pipe could not be made: {}", scene.scrub(&why)));
    let host = "127.0.0.1";
    let remote = |name: &str| {
        std::fs::OpenOptions::new().read(true).write(true).open(format!(r"\\{host}\pipe\{name}"))
    };
    let opened = remote(&control_name);
    let (control_connected, _) = control.finish();
    if let Err(error) = &opened {
        println!(
            "REMOTE=unknown no remote open could be made, not even to a pipe that accepts remote clients: {}",
            scene.scrub(&error.to_string())
        );
        return;
    }
    drop(opened);
    match remote(&tail) {
        Ok(_) => panic!("REMOTE=a remote client opened the pipe of the service"),
        Err(error) if error.raw_os_error() == Some(5) => {
            println!("REMOTE=refused os-error=5 control-opened=true control-connected={control_connected}");
        }
        Err(error) => println!(
            "REMOTE=unknown the open of the service's pipe failed with {}, which is not the refusal of remote clients (access denied) though the control pipe could be opened",
            scene.scrub(&error.to_string())
        ),
    }
}

#[test]
fn serve_ends_on_ctrl_break_and_a_new_serve_starts() {
    let mut scene = Scene::new("SERVE-SHUTDOWN", false);
    scene.serve(true);
    let sender = send_break(&scene, scene.serve_pid());
    let held = scene.served();
    let ended = held.wait_for_exit(Duration::from_secs(30));
    let said = held.stderr();
    // A service that got the break must end with 0 having said it stopped; only a break that could not be sent is
    // `unknown`, and every other outcome fails (the judgement is `serve_judge::judge_serve_shutdown`).
    let line = match judge_serve_shutdown(&ended, &said, &sender) {
        Shutdown::Seen(line) => line,
        Shutdown::Unknown(unknown) => {
            scene.say(&unknown);
            return;
        }
        Shutdown::Failed(why) => {
            scene.stop("the-service-did-not-end-as-a-service-that-got-the-break-does", &why)
        }
    };
    // The lock is let go and the pipe is gone: a new service starts on the same folder and answers.
    scene.served = None;
    scene.serve(false);
    let (code, status) = scene.tool(&["status", "--json"]);
    assert!(
        (code, &status["service"]["running"]) == (0, &json!(true)),
        "SERVE-SHUTDOWN={}",
        scene.show(&status)
    );
    scene.say(&line);
}

/// Send `CTRL_BREAK` to the service by the helper of the rig (it attaches to the console of the service from a
/// process with no console of its own, so the console of this test is never touched).
fn send_break(scene: &Scene, pid: u32) -> rig::SenderSaid {
    let helper = find_helper_above(&std::env::current_exe().unwrap())
        .unwrap_or_else(|error| scene.stop("the-helper-of-the-rig-was-not-found", &error.to_string()));
    let rig_folder = scene.rig_dir();
    scene.must(
        "the-markers-of-the-helper-cannot-be-written",
        rig::write_markers(&rig_folder, &["tnw-rig-helper-break"]).map_err(|error| format!("{error:?}")),
    );
    let mut env = rig::child_env(
        &scene.space.env(),
        "tnw-rig-helper-break",
        &rig_folder,
        scene.space.root().parent().unwrap(),
    );
    let report_file = rig_folder.join("break-report.txt");
    env.insert("TNW_RIG_BREAK_REPORT".to_string(), report_file.display().to_string());
    let sender = {
        let _spawning = rig::spawn_lock();
        std::process::Command::new(&helper)
            .arg("break")
            .arg(pid.to_string())
            .env_clear()
            .envs(&env)
            .current_dir(scene.space.root())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x0000_0008)
            .spawn()
    };
    match sender.and_then(std::process::Child::wait_with_output) {
        Ok(output) => rig::SenderSaid::from_output(
            output.status.code(),
            &std::fs::read_to_string(&report_file).unwrap_or_default(),
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        ),
        Err(error) => rig::SenderSaid::did_not_run(&error.to_string()),
    }
}

/// The words that the log of the service has for an engine that it started (the start of the sentence), and for one
/// that it could not (Windows: the engine crate's own reason follows), and for the one that nobody chose.
const STARTED_WORDS: &str = "started the engine (engine_start is `self`)";
const COULD_NOT_WORDS: &str = "The engine could not be started: ";
const NO_CHOICE_WORDS: &str =
    "tenawa starts the engine only when `engine_start` is set to `\"self\"` in the settings file";

/// The settings say that the service starts the engine.
fn choose_self(scene: &Scene) {
    scene.must(
        "the-setting-cannot-be-written",
        scene.store().update_settings(|settings| settings.engine_start = Some(EngineStart::Own)),
    );
}

/// The settings say that the words of the commands are English, so that a test that compares words does not depend on the
/// display language of the computer that runs it (without a language in the settings a Windows computer whose display
/// language is Korean speaks Korean: decision 0108).
fn speak_english(scene: &Scene) {
    scene.must(
        "the-language-cannot-be-written",
        scene.store().update_settings(|settings| settings.language = Some(Language::En)),
    );
}

/// The environment of the product that has the guard as the engine program first on its `PATH`.
fn the_product_env(scene: &Scene) -> BTreeMap<String, String> {
    scene.must("the-environment-of-the-product-cannot-be-made", scene.space.product_env())
}

/// The names of the pipes in the pipe folder that are engine pipes of the session of the space.
fn engine_pipes_of(scene: &Scene) -> Vec<String> {
    let session = scene.space.session().to_string();
    tenawa_testkit::pipe_names().into_iter().filter(|name| is_engine_pipe_of(name, &session)).collect()
}

/// `hello` to the engine of the space from this (elevated) process, until it answers or `limit` is over.
fn engine_answers(scene: &Scene, limit: Duration) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let engine = SocketEngine::new(scene.space.socket_path())
        .with_connect_timeout(Duration::from_secs(10))
        .with_call_timeout(Duration::from_secs(10));
    let began = Instant::now();
    loop {
        match runtime.block_on(engine.hello()) {
            Ok(_) => return Ok(()),
            Err(error) if began.elapsed() >= limit => return Err(error.to_string()),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

/// End the service with a break, as a person does with Ctrl+Break in its window, and wait for it: true when it ended
/// within 30 seconds. The job of the service is NOT closed (the engine that it started is in it, and stays).
fn break_the_service(scene: &Scene) -> bool {
    let _sender = send_break(scene, scene.serve_pid());
    matches!(scene.served().wait_for_exit(Duration::from_secs(30)), Ok(Some(_)))
}

#[test]
fn serve_with_engine_start_self_starts_the_engine_and_overview_lists_its_session() {
    let mut scene = Scene::new("ENGINE-START-SELF", false);
    scene.engine = true;
    choose_self(&scene);
    assert!(
        !scene.space.engine_running(),
        "ENGINE-START-SELF=an engine was running in the space before the test began"
    );
    let env = the_product_env(&scene);
    // The service finds the guard first on its `PATH` and starts it as the engine program: what is started is the
    // real engine, in this space only. The first round of the engine job runs before the service says it is ready.
    let begun = SystemTime::now();
    scene.serve_with(&env, true);
    scene.space.take_over_started_engine(begun);
    let Some(engine_id) = scene.space.engine_process_id() else {
        scene.stop(
            "the-process-that-serves-the-pipe-of-the-engine-was-not-found",
            scene.space.engine_note().unwrap_or("the space has no note"),
        )
    };
    // The engine pipe of the session of the space is there, and it is the account's (the service ran at the ordinary
    // level, and the test reads the owner of the pipe from this elevated process).
    let pipes = engine_pipes_of(&scene);
    assert!(!pipes.is_empty(), "ENGINE-START-SELF=no engine pipe of the session of the space is there");
    let file = open_for_security(&scene, &format!(r"\\.\pipe\{}", pipes[0]));
    let wording = tenawa_win::Wording { what: "the security of the engine's pipe", first_bytes: false };
    let (bytes, _) = tenawa_win::security_descriptor(file.as_raw_handle(), wording).unwrap_or_else(|error| {
        scene.stop("the-security-of-the-pipe-of-the-engine-cannot-be-read", &error.to_string())
    });
    let caller = scene.must("the-caller-cannot-be-read", tenawa_win::caller());
    let read = scene.must("the-security-of-the-pipe-cannot-be-read", read_descriptor(&bytes, caller));
    assert!(
        read.owner == Who::Me,
        "ENGINE-START-SELF=the owner of the pipe of the engine is not the account ({})",
        shape(&read)
    );
    drop(file);
    // The service said once that it started the engine, and from where: the program is the one named after the engine.
    let said = scene.served().stderr();
    let times = said.matches(STARTED_WORDS).count();
    assert!(times == 1, "ENGINE-START-SELF=the start is said {times} times: {}", scene.cut(&said, 1200));
    assert!(
        said.contains("`herdr-core.exe` was found in "),
        "ENGINE-START-SELF=the start does not say which program was found: {}",
        scene.cut(&said, 1200)
    );
    assert!(
        !said.contains(COULD_NOT_WORDS) && !said.contains(NO_CHOICE_WORDS),
        "ENGINE-START-SELF=the service says it could not start the engine: {}",
        scene.cut(&said, 1200)
    );
    // A session of the started engine is listed by the overview through the service and its screen shows 42.
    let id = scene.open_session();
    scene.row_when_listed(&id);
    let answer = scene.look_at_42(&id);
    assert!(
        answer["screen"].as_str().is_some_and(|screen| screen.contains("42")),
        "ENGINE-START-SELF=the screen does not show 42: {}",
        scene.show(&answer)
    );
    // The job of the service holds the service and the engine (found by its process number: the guard that was run
    // first has the same image name and has ended).
    let in_job = scene
        .served()
        .processes_in_job_with_images()
        .unwrap_or_else(|error| scene.stop("the-job-of-the-service-cannot-be-read", &error.to_string()));
    judge_job_of_a_service_that_started_the_engine(scene.serve_pid(), engine_id, &in_job).unwrap_or_else(
        |why| scene.stop("the-job-of-the-service-does-not-show-that-it-started-the-engine", &why),
    );
    // The service ends first (it would start the engine again within seconds), then the engine of the space is stopped
    // through the space.
    if !break_the_service(&scene) {
        scene.served = None;
    }
    let stopped = scene.space.stop_engine();
    scene.must("the-engine-of-the-space-cannot-be-stopped", stopped);
    assert!(
        !scene.space.engine_running(),
        "ENGINE-START-SELF=the engine of the space is still there after it was stopped"
    );
    scene.say("ENGINE-START-SELF=started pipe=owner-me overview=listed look-shows-42");
}

#[test]
fn the_engine_that_serve_started_answers_after_serve_ended() {
    let mut scene = Scene::new("ENGINE-AFTER-SERVE", false);
    scene.engine = true;
    choose_self(&scene);
    let env = the_product_env(&scene);
    let begun = SystemTime::now();
    scene.serve_with(&env, true);
    scene.space.take_over_started_engine(begun);
    if scene.space.engine_process_id().is_none() {
        scene.stop(
            "the-process-that-serves-the-pipe-of-the-engine-was-not-found",
            scene.space.engine_note().unwrap_or("the space has no note"),
        );
    }
    if let Err(why) = engine_answers(&scene, Duration::from_secs(15)) {
        scene.stop("the-engine-did-not-answer-while-the-service-ran", &why);
    }
    // The service ends on a break, well: the judge of the kit decides, and a break that could not be sent is a failure
    // here (the claim of this test is about what happens after the service ended).
    let sender = send_break(&scene, scene.serve_pid());
    let held = scene.served();
    let ended = held.wait_for_exit(Duration::from_secs(30));
    let said = held.stderr();
    match judge_serve_shutdown(&ended, &said, &sender) {
        Shutdown::Seen(_) => {}
        Shutdown::Unknown(unknown) => {
            scene.stop("the-service-did-not-get-the-break-so-the-test-cannot-say-what-follows", &unknown)
        }
        Shutdown::Failed(why) => {
            scene.stop("the-service-did-not-end-as-a-service-that-got-the-break-does", &why)
        }
    }
    // Some seconds later (the service would have started the engine again by now if it had not ended) the same engine
    // process is there, its pipe is there, and it answers `hello`.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        scene.space.engine_has_ended(Duration::ZERO) == Some(false),
        "ENGINE-AFTER-SERVE=the engine process that the service started is gone after the service ended"
    );
    let pipes = engine_pipes_of(&scene);
    assert!(
        !pipes.is_empty(),
        "ENGINE-AFTER-SERVE=no engine pipe of the session of the space is there after the service ended"
    );
    if let Err(why) = engine_answers(&scene, Duration::from_secs(15)) {
        scene.stop("the-engine-did-not-answer-after-the-service-ended", &why);
    }
    let stopped = scene.space.stop_engine();
    scene.must("the-engine-of-the-space-cannot-be-stopped", stopped);
    assert!(
        !scene.space.engine_running(),
        "ENGINE-AFTER-SERVE=the engine of the space is still there after it was stopped"
    );
    scene.say("ENGINE-AFTER-SERVE=answers");
}

#[test]
fn serve_without_a_choice_starts_nothing_and_says_where_to_choose() {
    let mut scene = Scene::new("ENGINE-START-NONE", false);
    scene.engine = true;
    let session = scene.space.session().to_string();
    assert!(
        !scene.space.engine_running(),
        "ENGINE-START-NONE=an engine was running in the space before the test began"
    );
    // The environment has the guard first on its `PATH`: a service that started an engine would find a program to
    // start. Nothing was chosen, so it starts none.
    let env = the_product_env(&scene);
    scene.serve_with(&env, false);
    // Said in the log of the service (it is said before the service is ready), once, however many rounds follow.
    std::thread::sleep(Duration::from_secs(8));
    let said = scene.served().stderr();
    let times = said.matches(NO_CHOICE_WORDS).count();
    assert!(times == 1, "ENGINE-START-NONE=the sentence is said {times} times: {}", scene.cut(&said, 1200));
    assert!(
        said.contains(SETTINGS_FILE),
        "ENGINE-START-NONE=the sentence does not name the settings file: {}",
        scene.cut(&said, 1200)
    );
    assert!(
        !said.contains(STARTED_WORDS) && !said.contains(COULD_NOT_WORDS),
        "ENGINE-START-NONE=the service says it started the engine: {}",
        scene.cut(&said, 1200)
    );
    let (code, status) = scene.tool(&["status", "--json"]);
    assert!(code == 0, "ENGINE-START-NONE={}", scene.show(&status));
    assert!(
        status["service"]["running"] == json!(true),
        "ENGINE-START-NONE=the service did not serve without an engine: {}",
        scene.show(&status)
    );
    assert!(
        status["last_error"].as_str().is_some_and(|error| error.contains(NO_CHOICE_WORDS)),
        "ENGINE-START-NONE={}",
        scene.show(&status)
    );
    // Nothing was started: the job holds the service and, at most, console hosts, and no engine pipe of the session.
    let in_job = scene
        .served()
        .processes_in_job_with_images()
        .unwrap_or_else(|error| scene.stop("the-job-of-the-service-cannot-be-read", &error.to_string()));
    judge_job_of_a_service_that_started_nothing(scene.serve_pid(), &in_job).unwrap_or_else(|why| {
        scene.stop("the-job-of-the-service-holds-more-than-the-service-and-console-hosts", &why)
    });
    let pipes: Vec<String> =
        tenawa_testkit::pipe_names().into_iter().filter(|name| is_engine_pipe_of(name, &session)).collect();
    assert!(
        pipes.is_empty(),
        "ENGINE-START-NONE=an engine of the session of the space is serving: {}",
        scene.scrub(&format!("{pipes:?}"))
    );
    scene.say("ENGINE-START-NONE=started-nothing said-once");
}

#[test]
fn serve_says_once_that_the_engine_program_is_not_on_the_path() {
    let mut scene = Scene::new("ENGINE-NO-PROGRAM", false);
    scene.engine = true;
    let session = scene.space.session().to_string();
    choose_self(&scene);
    assert!(
        !scene.space.engine_running(),
        "ENGINE-NO-PROGRAM=an engine was running in the space before the test began"
    );
    // The `PATH` of the service holds the folder of the system programs and nothing else: no program named after the
    // engine is there to start.
    let env = scene.must(
        "the-environment-without-the-engine-program-cannot-be-made",
        scene.space.env_without_the_engine_program(),
    );
    scene.serve_with(&env, false);
    // The start is tried before the service is ready and again after 5 s, then 10 s: it is said once for as long as the
    // engine stays away.
    std::thread::sleep(Duration::from_secs(12));
    let said = scene.served().stderr();
    let times = said.matches(COULD_NOT_WORDS).count();
    assert!(times == 1, "ENGINE-NO-PROGRAM=the failure is said {times} times: {}", scene.cut(&said, 1200));
    assert!(
        said.contains("`herdr-core.exe` was not found on PATH"),
        "ENGINE-NO-PROGRAM=the failure does not say that the program was not found on PATH: {}",
        scene.cut(&said, 1200)
    );
    assert!(
        !said.contains(NO_CHOICE_WORDS) && !said.contains(STARTED_WORDS),
        "ENGINE-NO-PROGRAM=the service says another thing: {}",
        scene.cut(&said, 1200)
    );
    let (code, status) = scene.tool(&["status", "--json"]);
    assert!(code == 0, "ENGINE-NO-PROGRAM={}", scene.show(&status));
    assert!(
        status["service"]["running"] == json!(true),
        "ENGINE-NO-PROGRAM=the service did not serve without an engine: {}",
        scene.show(&status)
    );
    assert!(
        status["last_error"].as_str().is_some_and(|error| error.contains(COULD_NOT_WORDS)),
        "ENGINE-NO-PROGRAM={}",
        scene.show(&status)
    );
    let in_job = scene
        .served()
        .processes_in_job_with_images()
        .unwrap_or_else(|error| scene.stop("the-job-of-the-service-cannot-be-read", &error.to_string()));
    judge_job_of_a_service_that_started_nothing(scene.serve_pid(), &in_job).unwrap_or_else(|why| {
        scene.stop("the-job-of-the-service-holds-more-than-the-service-and-console-hosts", &why)
    });
    let pipes: Vec<String> =
        tenawa_testkit::pipe_names().into_iter().filter(|name| is_engine_pipe_of(name, &session)).collect();
    assert!(
        pipes.is_empty(),
        "ENGINE-NO-PROGRAM=an engine of the session of the space is serving: {}",
        scene.scrub(&format!("{pipes:?}"))
    );
    scene.say("ENGINE-NO-PROGRAM=said-once started-nothing");
}

#[test]
fn nothing_listens_on_tcp_or_udp_while_serve_runs() {
    let mut scene = Scene::new("NO-LISTENER", false);
    scene.serve(false);
    // The control: the tables do show a listener, so an empty answer for the service is an answer.
    let listener =
        scene.must("the-listener-of-the-control-cannot-be-made", std::net::TcpListener::bind("127.0.0.1:0"));
    let own = listeners_of(std::process::id())
        .unwrap_or_else(|why| scene.stop("the-table-of-listeners-cannot-be-read", &why));
    assert!(
        own.tcp4 >= 1,
        "NO-LISTENER=the table of listeners does not show the listener of this test: {}",
        scene.scrub(&own.line())
    );
    drop(listener);
    // Asked a few times while the service works (the engine round and the jobs run every few seconds).
    for _ in 0..3 {
        let rows = listeners_of(scene.serve_pid())
            .unwrap_or_else(|why| scene.stop("the-table-of-listeners-cannot-be-read", &why));
        assert!(rows.total() == 0, "NO-LISTENER=the service listens: {}", scene.scrub(&rows.line()));
        std::thread::sleep(Duration::from_secs(1));
    }
    let last = scene.must("the-table-of-listeners-cannot-be-read", listeners_of(scene.serve_pid()));
    scene.say(&format!("NO-LISTENER=none {} control=seen", last.line()));
}

#[test]
fn the_serve_command_refuses_in_an_elevated_window_and_makes_nothing() {
    let level = lowered::own_integrity();
    if !matches!(&level, Ok(rig::Integrity::High)) {
        // At any other level a real service would start here and never end.
        println!(
            "SERVE-AT-HIGH=unknown this test process does not run at the high level ({})",
            scrub_blind(&format!("{level:?}"))
        );
        return;
    }
    let scene = Scene::new("SERVE-AT-HIGH", false);
    speak_english(&scene);
    let before = (Scene::files_under(&scene.dirs.data), Scene::files_under(&scene.dirs.config));
    let (code, out, err) = run_high(&scene, &["serve"], Duration::from_secs(60))
        .unwrap_or_else(|why| scene.stop("serve-did-not-end-at-the-high-level", &why));
    assert!(
        code == Some(1),
        "SERVE-AT-HIGH=serve must refuse with the refusal code: {} / {}",
        scene.scrub(&out),
        scene.scrub(&err)
    );
    assert!(err.contains("tenawa serve"), "SERVE-AT-HIGH={}", scene.scrub(&err));
    assert!(!err.contains("service ready"), "SERVE-AT-HIGH={}", scene.scrub(&err));
    let after = (Scene::files_under(&scene.dirs.data), Scene::files_under(&scene.dirs.config));
    assert!(before == after, "SERVE-AT-HIGH=the refused service made or changed a file");
    assert!(
        !scene.dirs.data.join("service-pipe").exists(),
        "SERVE-AT-HIGH=the refused service made the value file"
    );
    println!("SERVE-AT-HIGH=refused exit=1 nothing-made");
}

// ---- stdio MCP at the ordinary level

/// The writing end of the standard input of a child, a named pipe of this test that the child gets the other end of
/// from the rig (`lowered::start_held_reading`): what is written here is read by the child, and when this value is
/// dropped the child reads end of input. The name is made of the number of this test process and a counter: it is no
/// secret and nothing is decided by it, and it can appear in the text of one failure (the rig says which path it could
/// not open). The pipe has the default security of the process that makes it, which is acceptable for a pipe that
/// exists only for the length of one test on a one-time runner: only the end that the child inherits is ever used by
/// anything but this test, and what is written to it is a few lines of the protocol.
struct StdinPipe {
    runtime: tokio::runtime::Runtime,
    server: Option<NamedPipeServer>,
    name: PathBuf,
}

impl StdinPipe {
    fn make(scene: &Scene) -> StdinPipe {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = PathBuf::from(format!(r"\\.\pipe\tenawa-test-stdin-{}-{number}", std::process::id()));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let made = {
            let _inside = runtime.enter();
            ServerOptions::new().first_pipe_instance(true).create(&name)
        };
        match made {
            Ok(server) => StdinPipe { runtime, server: Some(server), name },
            Err(error) => {
                scene.stop("the-pipe-for-the-standard-input-of-a-child-cannot-be-made", &error.to_string())
            }
        }
    }

    /// The child has the other end: wait for the connection (it is there already, as the rig opened it).
    fn connected(&mut self, scene: &Scene) {
        let server = self.server.as_mut().expect("the pipe is open");
        let outcome = self
            .runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(20), server.connect()).await });
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                scene.stop("the-standard-input-of-the-child-cannot-be-connected", &error.to_string())
            }
            Err(_) => scene.stop("the-child-did-not-take-its-standard-input-within-20-s", "no try failed"),
        }
    }

    fn write_line(&mut self, scene: &Scene, value: &Value) {
        let mut line = value.to_string();
        line.push('\n');
        let server = self.server.as_mut().expect("the pipe is open");
        let outcome = self.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(20), server.write_all(line.as_bytes())).await
        });
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                scene.stop("the-standard-input-of-the-child-cannot-be-written", &error.to_string())
            }
            Err(_) => scene.stop("the-child-did-not-read-its-standard-input-within-20-s", "no try failed"),
        }
    }

    /// Close the writing end: the child reads end of input.
    ///
    /// Dropping the server end is not enough: the pipe is the one of `mio`, which writes in the background and keeps
    /// the handle open until the completion of a write that is still pending is taken from the completion port, and
    /// that happens only while the runtime runs (`mio` says so in its `Drop` for a named pipe). Nothing drives this
    /// runtime between two calls, so after the last request the handle would stay open and the child would never
    /// read end of input. So the runtime runs for a moment (the completion is taken), and the client is disconnected
    /// (`DisconnectNamedPipe`: its next read ends at once, whatever else still holds the handle); then the end is
    /// dropped.
    ///
    /// All of it happens INSIDE the runtime (one `block_on` of an `async` block): `tokio::time::sleep(..)` reads
    /// the handle of the runtime when it is MADE, not when it is polled (tokio 1.54.1, `time/sleep.rs:250`,
    /// `Handle::current()`), so a `sleep` that is built as the argument of `block_on` panics with "there is no
    /// reactor running" (run 50113806096, `windows_serve.rs:1479:31`, which is the `sleep` and not the disconnect).
    /// `disconnect` itself asks only `mio` (`tokio/src/net/windows/named_pipe.rs:237`), and the drop of a pipe end
    /// uses the handle that its registration keeps (`io/poll_evented.rs:312`, `runtime/io/registration.rs:50`), but
    /// both are inside the context too, so that no later version can need it from outside.
    ///
    /// Why the child ends with 0 after a disconnect and not only after a clean close: its read of its standard input
    /// ends with end of input or with a read error, and the server treats both alike. `rmcp` 3.10.0 returns `None`
    /// from `receive` for `LineRead::Eof` and for `LineRead::Io` (`transport/async_rw.rs:292-296`), the service loop
    /// ends with `QuitReason::Closed` on `None` (`service.rs:1446-1451`), `waiting()` hands that back as `Ok`
    /// (`service.rs:1126`), and `serve` of `tenawa` maps `Ok` to `Ok(())` (`crates/tenawa/src/mcp.rs:253`). (What the
    /// operating system gives the child for the read after `DisconnectNamedPipe` is not read from a source here: the
    /// line of the test says what the child did.)
    ///
    /// Returns the kind of the error that the disconnect gave, if it gave one (the line of the test says it).
    fn close(&mut self) -> Option<String> {
        let server = self.server.take()?;
        self.runtime.block_on(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let given = server.disconnect().err().map(|error| {
                format!("{:?} os-error={}", error.kind(), error.raw_os_error().map_or(-1, i64::from))
            });
            drop(server);
            given
        })
    }
}

impl Drop for StdinPipe {
    /// An end that was not closed (a test that stopped before) is dropped inside the runtime too.
    fn drop(&mut self) {
        let _inside = self.runtime.enter();
        drop(self.server.take());
    }
}

/// `tenawa mcp` as a long-lived child at the ordinary level, held in a job, spoken to over its standard input and
/// read from its standard output (one JSON object a line).
struct McpAtMedium {
    held: HeldChild,
    stdin: StdinPipe,
    next: u64,
}

impl McpAtMedium {
    fn start(scene: &Scene) -> McpAtMedium {
        let program = exe();
        let args = vec!["mcp".to_string()];
        let env = scene.space.env();
        let rig_dir = scene.rig_dir();
        let mut stdin = StdinPipe::make(scene);
        let held = lowered::start_held_reading(
            &Spec {
                program: &program,
                args: &args,
                env: &env,
                cwd: scene.space.root(),
                scratch: &rig_dir,
                label: "mcp",
                limit: COMMAND_LIMIT,
            },
            false,
            Some(stdin.name.as_path()),
        )
        .unwrap_or_else(|error| {
            scene.stop("the-mcp-server-could-not-be-started-at-the-ordinary-level", &error.to_string())
        });
        stdin.connected(scene);
        McpAtMedium { held, stdin, next: 1 }
    }

    fn notify(&mut self, scene: &Scene, method: &str, params: Value) {
        self.stdin.write_line(scene, &json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Send a request and wait for the line that answers it. A wait that runs out says its tries and what the server
    /// had said by then (the lines on its output, whether it ended, the end of its error output).
    fn ask(&mut self, scene: &Scene, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.stdin
            .write_line(scene, &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let held = &self.held;
        let answer = wait_until(COMMAND_LIMIT, || {
            tries += 1;
            let said = held.stdout();
            last = format!(
                "request={method} output-lines={} ended={:?} stderr=[{}]",
                said.lines().count(),
                held.wait_for_exit(Duration::ZERO),
                tail(&scene.cut(&held.stderr(), 2000), 400)
            );
            said.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
                .find(|message| message["id"] == json!(id) && message.get("method").is_none())
        });
        answer.unwrap_or_else(|| {
            panic!("{}", scene.gave_up_line("the-server-did-not-answer", COMMAND_LIMIT, tries, &last))
        })
    }

    /// Close its standard input and wait for it to end: what it did, and the kind of the error that closing gave.
    fn finish(&mut self) -> (StdioEnd, Option<String>) {
        let disconnect = self.stdin.close();
        let end = match self.held.wait_for_exit(Duration::from_secs(30)) {
            Ok(Some(code)) => StdioEnd::Ended(code),
            Ok(None) => StdioEnd::StillRunning,
            Err(error) => StdioEnd::WaitFailed(error.to_string()),
        };
        (end, disconnect)
    }
}

#[test]
fn stdio_mcp_lists_only_the_tools_of_the_table_and_look_answers() {
    let mut scene = Scene::new("STDIO-MCP", true);
    scene.serve(false);
    let id = scene.open_session();
    let before = scene.settled_screen(&id);
    let mut mcp = McpAtMedium::start(&scene);
    let hello = mcp.ask(
        &scene,
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "tenawa-test", "version": "0"}}),
    );
    assert!(
        hello["result"]["serverInfo"].is_object(),
        "STDIO-MCP=`initialize` was not answered: {}",
        scene.show(&hello)
    );
    mcp.notify(&scene, "notifications/initialized", json!({}));
    let listed = mcp.ask(&scene, "tools/list", json!({}));
    let names: Vec<String> = match listed["result"]["tools"].as_array() {
        Some(tools) => tools.iter().filter_map(|tool| tool["name"].as_str().map(str::to_string)).collect(),
        None => scene.stop("tools-list-gave-no-list", &scene.show(&listed)),
    };
    let looked = mcp.ask(&scene, "tools/call", json!({"name": "look", "arguments": {"id": id}}));
    let changed = mcp.ask(&scene, "tools/call", json!({"name": "accounts", "arguments": {}}));
    let after = scene.settled_screen(&id);
    let (ended, disconnect) = mcp.finish();
    let said = StdioSaid {
        listed: names,
        look_screen: looked["result"]["structuredContent"]["screen"].as_str().map(str::to_string),
        change_error: (changed["result"]["isError"] == json!(true)).then(|| {
            changed["result"]["structuredContent"]["error"].as_str().unwrap_or_default().to_string()
        }),
        change_words: changed["result"]["structuredContent"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        screen_before: before,
        screen_after: after,
    };
    let expected: Vec<&str> =
        tenawa_core::TOOLS.iter().filter(|spec| spec.listed_on_windows()).map(|spec| spec.name).collect();
    // What the judge quotes of the program is hidden before it is cut to a line.
    let hide = |text: &str| scene.scrub(text);
    match judge_stdio_mcp(&said, &expected, &hide) {
        // How it ended when its input closed is judged in fixed words (`judge_stdio_end`): with 0 (the good line);
        // with another code, still running after the wait, or a wait that failed (each a failure of its own word).
        // Strict since run 50120745509, which showed the good line.
        Ok(line) => match judge_stdio_end(&ended, disconnect.as_deref()) {
            Ok(end) => scene.say(&format!("{line}; {end}")),
            Err(why) => {
                scene.stop("the-server-did-not-end-well-when-its-input-closed", &format!("{line}; {why}"))
            }
        },
        Err(why) => scene.stop("the-server-did-not-show-what-the-table-says", &why),
    }
}

#[test]
fn doctor_at_medium_names_an_engine_started_as_administrator() {
    let level = lowered::own_integrity();
    if !matches!(&level, Ok(rig::Integrity::High)) {
        println!(
            "DOCTOR-AT-MEDIUM=unknown this test process does not run at the high level, so the engine it starts is not one that an ordinary process is kept out of ({})",
            scrub_blind(&format!("{level:?}"))
        );
        return;
    }
    let scene = Scene::with_engine_at_the_level_of_this_process("DOCTOR-AT-MEDIUM");
    speak_english(&scene);
    // The ordinary level: the command line as a person in an ordinary window runs it.
    let ordinary = scene.cli(&["doctor"]);
    let (high_code, high, high_err) = run_high(&scene, &["doctor"], Duration::from_secs(60))
        .unwrap_or_else(|why| scene.stop("doctor-did-not-end-at-the-high-level", &why));
    assert!(
        high_code.is_some(),
        "DOCTOR-AT-MEDIUM=`doctor` at the high level ended without a code: {}",
        scene.scrub(&high_err)
    );
    // `status --json` keeps its word for the state.
    let (_, status) = scene.tool(&["status", "--json"]);
    assert!(status["engine"]["state"] == json!("down"), "DOCTOR-AT-MEDIUM={}", scene.show(&status));
    let hide = |text: &str| scene.scrub(text);
    match judge_doctor_at_medium(Some(ordinary.exit_code), &ordinary.stdout, &high, &hide) {
        Ok(line) => scene.say(&line),
        Err(why) => scene.stop(
            "doctor-at-the-ordinary-level-did-not-say-what-was-expected",
            &format!("{why}\n{}", scene.said(&ordinary)),
        ),
    }
}

// ---- the building blocks that the tests above stand on, each one thing

/// What a command line at the ordinary level said was wrong, when it said anything (`last_error` of `status`, which
/// holds what the store or the settings refused), as a text without a path.
fn last_error_of(status: &Value) -> Option<String> {
    status["last_error"].as_str().map(str::to_string)
}

#[test]
fn the_store_that_the_elevated_test_made_opens_in_the_command_line_at_medium() {
    // The store is made by this (elevated) process on folders that were not there; the command line at the ordinary
    // level opens it (`status` opens the store when the data folder is there, and says what it refused as its last
    // error). No service runs and no file is written by hand.
    let scene = Scene::new("STORE-AT-MEDIUM", false);
    let (code, status) = scene.tool(&["status", "--json"]);
    assert!(
        code == 0 && last_error_of(&status).is_none() && status["service"]["running"] == json!(false),
        "STORE-AT-MEDIUM=the command line at the ordinary level could not use the store that the elevated test made: exit {code}, last error {}, service running {}; {}",
        scene.scrub(&format!("{:?}", last_error_of(&status))),
        scene.show(&status["service"]["running"]),
        store_facts(&scene.dirs)
    );
    println!(
        "STORE-AT-MEDIUM=opened last-error=none config={} data={}",
        looks_like(&scene.dirs.config),
        looks_like(&scene.dirs.data)
    );
}

#[test]
fn the_value_that_the_service_made_at_medium_is_read_by_the_elevated_test() {
    // The service at the ordinary level makes the value file in the folder this process made; this process, elevated,
    // reads it the way a client does (the folder and the file are judged first: the account's alone, or nothing is
    // read). The value itself is never shown.
    let mut scene = Scene::new("VALUE-AT-HIGH", false);
    scene.serve(false);
    let _ = scene.pipe_name();
    let value_file = scene.dirs.data.join(tenawa_store::SERVICE_PIPE_FILE);
    println!(
        "VALUE-AT-HIGH=read data={} value-file={}",
        looks_like(&scene.dirs.data),
        looks_like(&value_file)
    );
}

#[test]
fn a_setting_that_the_elevated_test_wrote_is_read_by_the_command_line_at_medium() {
    // The way the test of `engine_start = self` writes it: through the store, from this (elevated) process; read by
    // the command line at the ordinary level, which would say what it refused as its last error.
    let scene = Scene::new("SETTINGS-AT-MEDIUM", false);
    scene.must(
        "the-setting-could-not-be-written-by-this-elevated-process",
        scene.store().update_settings(|settings| settings.engine_start = Some(EngineStart::Own)),
    );
    let (code, status) = scene.tool(&["status", "--json"]);
    assert!(
        code == 0 && last_error_of(&status).is_none() && status["engine"]["engine_start"] == json!("self"),
        "SETTINGS-AT-MEDIUM=the command line at the ordinary level did not read the setting: exit {code}, last error {}, engine_start {}; {}",
        scene.scrub(&format!("{:?}", last_error_of(&status))),
        scene.show(&status["engine"]["engine_start"]),
        store_facts(&scene.dirs)
    );
    println!(
        "SETTINGS-AT-MEDIUM=read engine_start=self last-error=none file={}",
        looks_like(&scene.dirs.config.join(SETTINGS_FILE))
    );
}

// ---- starting sessions (decision 0117): stand-ins only, in the folder of the space that is first on the `PATH`

/// A prompt that would make the command prompt run a command, were it ever an argument of a batch file or a line of
/// a command prompt: what the command would print (`TNWINJECTED`) is not the text of the prompt.
const INJECTING: &str = "& echo TNW^INJECTED";

/// What a copy of the rig helper wrote when it was run with its `args` word.
struct Told {
    /// The program's own path.
    exe: PathBuf,
    /// Whether `NoDefaultCurrentDirectoryInExePath` was set for it.
    guarded: bool,
    /// The words it was given.
    words: Vec<String>,
}

fn unhex(text: &str) -> String {
    let bytes: Vec<u8> = (0..text.len() / 2)
        .filter_map(|at| u8::from_str_radix(text.get(at * 2..at * 2 + 2)?, 16).ok())
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn path_text(path: &Path) -> String {
    path.display().to_string()
}

impl Scene {
    fn with_stand_ins(word: &'static str) -> Scene {
        Scene::start(word, Some(EngineAt::OrdinaryWithStandIns))
    }

    fn stand_ins(&self) -> PathBuf {
        self.stand_ins.clone().unwrap_or_else(|| self.stop("this-scene-has-no-folder-for-stand-ins", ""))
    }

    /// A copy of the rig helper under `name` in `folder`.
    fn stand_in(&self, folder: &Path, name: &str) -> PathBuf {
        let program = std::env::current_exe().ok();
        let Some(helper) = program.and_then(|program| find_helper_above(&program).ok()) else {
            self.stop("the-rig-helper-was-not-built", "");
        };
        let copy = folder.join(name);
        self.must("a-stand-in-cannot-be-copied", std::fs::copy(helper, &copy));
        copy
    }

    /// A batch file of these lines in the folder of the stand-ins.
    fn batch(&self, name: &str, lines: &[&str]) {
        let mut text = String::from("@echo off\r\n");
        for line in lines {
            text.push_str(line);
            text.push_str("\r\n");
        }
        self.must("a-batch-file-cannot-be-written", std::fs::write(self.stand_ins().join(name), text));
    }

    /// A definition of a person for a stand-in; a prompt is one argument of it.
    fn define(&self, name: &str, programs: &str, interpreters: &[&str], command: &[&str]) {
        let folder = self.dirs.config.join("agents");
        self.must("the-folder-of-the-definitions-cannot-be-made", std::fs::create_dir_all(&folder));
        let text = format!(
            "name = \"{name}\"\nprograms = [\"{programs}\"]\ninterpreters = {}\ncommand = {}\nprompt_args = [\"{{prompt}}\"]\n",
            json!(interpreters),
            json!(command)
        );
        self.must(
            "a-definition-cannot-be-written",
            std::fs::write(folder.join(format!("{name}.toml")), text),
        );
        // What this elevated process made is given to the account by opening the store again.
        let _ = self.store();
    }

    /// The start mode is `ask`: without a choice no agent is started.
    fn choose_to_ask(&self) {
        self.must(
            "the-settings-cannot-be-written",
            self.store().update_settings(|settings| settings.start_mode = Some(tenawa_core::StartMode::Ask)),
        );
    }

    /// A folder of the space to work in.
    fn work(&self, name: &str) -> PathBuf {
        let folder = self.space.root().join("work").join(name);
        self.must("a-folder-to-work-in-cannot-be-made", std::fs::create_dir_all(&folder));
        folder
    }

    /// Run a command that must succeed and answers with one object.
    fn done(&self, words: &[&str]) -> Value {
        let (code, answer) = self.tool(words);
        if code != 0 {
            self.stop("the-command-was-refused", &describe(code, &answer));
        }
        answer
    }

    /// What a stand-in wrote into `file`, waited for. `session` is the session it runs in: when nothing is written,
    /// its screen says why (a command prompt names what it did not find).
    fn told(&self, file: &Path, session: &str) -> Told {
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let mut screen = "no look was answered".to_string();
        let public = Hide::for_a_public_log_of_this_process();
        let found = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let read = std::fs::read_to_string(file);
            // Looked at while it waits (about every two seconds): the session may end before the wait does.
            if read.is_err() && tries % 20 == 1 {
                let (code, answer) = self.tool(&["look", "--id", session]);
                if code == 0 || screen == "no look was answered" {
                    screen = public.text(&describe(code, &answer));
                }
            }
            last = match &read {
                Ok(text) => format!("{} bytes", text.len()),
                Err(error) => format!("{error}; session: {screen}"),
            };
            read.ok()
        });
        let text = found.unwrap_or_else(|| {
            panic!("{}", self.gave_up_line("the-stand-in-never-wrote-its-file", SCREEN_LIMIT, tries, &last))
        });
        let mut told = Told { exe: PathBuf::new(), guarded: false, words: Vec::new() };
        for line in text.lines() {
            if let Some(exe) = line.strip_prefix("exe=") {
                told.exe = PathBuf::from(unhex(exe));
            } else if let Some(guard) = line.strip_prefix("guard=") {
                told.guarded = guard == "1";
            } else if let Some(word) = line.strip_prefix("arg=") {
                told.words.push(unhex(word));
            }
        }
        told
    }

    /// How many sessions the overview lists.
    fn sessions(&self) -> usize {
        let answer = self.done(&["overview", "--scope", "all"]);
        answer["sessions"].as_array().map_or(0, Vec::len)
    }
}

fn id_of(session: &Value) -> String {
    session["id"].as_str().unwrap_or_default().to_string()
}

#[test]
fn a_batch_file_agent_gets_no_prompt_at_its_start_and_a_prompt_said_later_is_no_command() {
    let mut scene = Scene::with_stand_ins("BATCH-PROMPT");
    let folder = scene.stand_ins();
    scene.stand_in(&folder, "tnwwords.exe");
    scene.batch(
        "tnwshim.cmd",
        &[
            "\"%~dp0tnwwords.exe\" args \"%~dp0got.txt\" %*",
            "echo TNWREADY",
            "set /p line=",
            "echo TNWREAD",
            "ping -n 60 127.0.0.1 >nul",
        ],
    );
    scene.define("tnwshim", "tnwshim-agent", &[], &["tnwshim", "--tnwfixed"]);
    scene.choose_to_ask();
    let work = path_text(&scene.work("prompt"));
    scene.serve(false);
    let started =
        scene.done(&["start_session", "--folder", &work, "--agent", "tnwshim", "--prompt", INJECTING]);
    assert!(started["prompt_sent"] == json!(false), "BATCH-PROMPT={}", scene.show(&started));
    let id = id_of(&started);
    scene.screen_with(&id, "TNWREADY", 1);
    let told = scene.told(&folder.join("got.txt"), &id);
    assert!(
        told.words == ["--tnwfixed"],
        "BATCH-PROMPT=the batch file was given {} words, not its one fixed argument",
        told.words.len()
    );
    let said = scene.done(&["say", "--id", &id, "--text", INJECTING]);
    assert!(said["ok"] == json!(true), "BATCH-PROMPT={}", scene.show(&said));
    let screen = scene.screen_with(&id, "TNWREAD", 2);
    assert!(
        screen.contains("TNW^INJECTED") && !screen.contains("TNWINJECTED"),
        "BATCH-PROMPT=the screen: {}",
        scene.cut(&screen, 600)
    );
    println!("BATCH-PROMPT=no-prompt-at-the-start said-later not-a-command");
}

#[test]
fn a_batch_file_does_not_run_the_program_of_that_name_in_the_session_folder() {
    let mut scene = Scene::with_stand_ins("BATCH-FOLDER");
    let folder = scene.stand_ins();
    let work = scene.work("guard");
    // Two programs of one name: one in the folder of the session, one in the folder of the batch file.
    scene.stand_in(&work, "tnwinterp.exe");
    scene.stand_in(&folder, "tnwinterp.exe");
    // The `PATH` of a terminal is the engine's business and need not hold every folder of the engine's own (run
    // 51194727458: a name that only such a folder held was not found). So the batch file puts its own folder on its
    // `PATH` itself: what is shown here is that the folder of the session, which a command prompt looks in first, is
    // left out. Before that it says, in fixed words, what it was given: whether the terminal's `PATH` holds that
    // folder, and whether a variable of the engine's environment is still there (tenawa ADDS its one variable).
    let holds = format!(
        "set PATH | findstr /i /c:\"{}\" >nul && (echo TNWSERVICEPATH) || (echo TNWOTHERPATH)",
        folder.file_name().map(|name| name.to_string_lossy()).unwrap_or_default()
    );
    scene.batch(
        "tnwguard.cmd",
        &[
            &holds,
            "if defined USERPROFILE echo TNWENVKEPT",
            "set \"PATH=%~dp0;%PATH%\"",
            "tnwinterp args \"%~dp0who.txt\"",
            "echo TNWDONE",
            "ping -n 60 127.0.0.1 >nul",
        ],
    );
    scene.define("tnwguard", "tnwguard-agent", &[], &["tnwguard"]);
    scene.choose_to_ask();
    scene.serve(false);
    let id = id_of(&scene.done(&["start_session", "--folder", &path_text(&work), "--agent", "tnwguard"]));
    let told = scene.told(&folder.join("who.txt"), &id);
    let ran_in = told.exe.parent().and_then(Path::file_name).map(|name| name.to_ascii_lowercase());
    assert!(
        ran_in == folder.file_name().map(|name| name.to_ascii_lowercase()),
        "BATCH-FOLDER=the program of the session folder ran"
    );
    assert!(told.guarded, "BATCH-FOLDER=the variable was not set for what the batch file started");
    let screen = scene.screen_with(&id, "TNWDONE", 1);
    assert!(
        screen.contains("TNWENVKEPT"),
        "BATCH-FOLDER=a variable of the terminal is gone: {}",
        scene.cut(&screen, 600)
    );
    println!("BATCH-FOLDER=ran-from-the-search-path variable-set");
    // A fact of the run, not a claim of the test.
    if screen.contains("TNWSERVICEPATH") {
        println!("BATCH-FOLDER=fact the-terminal-path-holds-the-folder-of-the-engine-path");
    } else if screen.contains("TNWOTHERPATH") {
        println!("BATCH-FOLDER=fact the-terminal-path-lacks-a-folder-of-the-engine-path");
    }
}

#[test]
fn a_batch_file_that_ends_at_once_is_a_failed_start_and_leaves_no_session() {
    let mut scene = Scene::with_stand_ins("BATCH-ENDED");
    scene.batch("tnwbroken.cmd", &["tnwmissing", "exit /b %errorlevel%"]);
    scene.define("tnwbroken", "tnwbroken-agent", &[], &["tnwbroken"]);
    scene.choose_to_ask();
    let work = path_text(&scene.work("broken"));
    scene.serve(false);
    let (code, answer) = scene.tool(&["start_session", "--folder", &work, "--agent", "tnwbroken"]);
    assert!(
        code == 1
            && answer["error"] == json!("engine_error")
            && answer["message"].as_str().is_some_and(|message| message.contains("ended at once with code")),
        "BATCH-ENDED={}",
        scene.show(&answer)
    );
    let left = scene.sessions();
    assert!(left == 0, "BATCH-ENDED=sessions are left");
    println!("BATCH-ENDED=failed-start no-session");
}

#[test]
fn new_project_starts_an_agent_by_its_full_path_and_no_name_leaves_the_root() {
    let mut scene = Scene::with_stand_ins("NEW-PROJECT");
    let folder = scene.stand_ins();
    scene.stand_in(&folder, "tnwexe.exe");
    let got = folder.join("got.txt");
    scene.define("tnwexe", "tnwexe-agent", &[], &["tnwexe", "args", &path_text(&got)]);
    scene.choose_to_ask();
    let root = scene.work("projects");
    let elsewhere = scene.space.root().join("work").join("elsewhere");
    scene.serve(false);
    let at = path_text(&root);
    for name in [r"..\outside".to_string(), path_text(&elsewhere)] {
        let (code, answer) =
            scene.tool(&["new_project", "--name", &name, "--root", &at, "--agent", "tnwexe"]);
        assert!(
            (code, answer["error"].as_str()) == (1, Some("invalid_input")),
            "NEW-PROJECT={}",
            scene.show(&answer)
        );
    }
    assert!(
        !elsewhere.exists() && !root.with_file_name("outside").exists(),
        "NEW-PROJECT=a folder was made outside the root"
    );
    let made = scene.done(&[
        "new_project",
        "--name",
        "app",
        "--root",
        &at,
        "--agent",
        "tnwexe",
        "--prompt",
        INJECTING,
    ]);
    assert!(made["session"]["prompt_sent"] == json!(false), "NEW-PROJECT={}", scene.show(&made));
    assert!(root.join("app").is_dir(), "NEW-PROJECT=the folder of the project is not there");
    let told = scene.told(&got, &id_of(&made["session"]));
    assert!(told.words.is_empty(), "NEW-PROJECT=the program was given {} words", told.words.len());
    println!("NEW-PROJECT=refused-outside-the-root made no-prompt-at-the-start");
}

#[test]
fn the_row_of_an_agent_that_a_batch_file_starts_with_a_script_names_the_agent() {
    let mut scene = Scene::with_stand_ins("SCRIPT-ROW");
    let folder = scene.stand_ins();
    // The shape of a command that a package manager installed: a batch file that starts an interpreter with the path
    // of a script.
    scene.stand_in(&folder, "tnwnode.exe");
    scene.must("the-script-cannot-be-written", std::fs::write(folder.join("tnwscript.js"), ""));
    scene.batch("tnwnpm.cmd", &["\"%~dp0tnwnode.exe\" \"%~dp0tnwscript.js\" %*"]);
    scene.define("tnwnpm", "tnwscript.js", &["tnwnode"], &["tnwnpm"]);
    scene.choose_to_ask();
    let work = path_text(&scene.work("script"));
    scene.serve(false);
    let id = id_of(&scene.done(&["start_session", "--folder", &work, "--agent", "tnwnpm"]));
    let row = scene.row_when_listed(&id);
    scene.must("the-stop-file-cannot-be-written", std::fs::write(folder.join("tnwscript.js.stop"), ""));
    assert!(row["agent"] == json!("tnwnpm"), "SCRIPT-ROW={}", scene.show(&row));
    println!("SCRIPT-ROW=named-the-agent");
}

#[test]
fn open_terminal_opens_the_shell_of_the_engine_and_types_the_command() {
    let mut scene = Scene::new("OPEN-TERMINAL", true);
    let work = path_text(&scene.work("terminal"));
    scene.serve(false);
    // A shell keeps the lines that are typed: something is typed only where the computer is thrown away.
    let runner = std::env::var("GITHUB_ACTIONS").is_ok_and(|value| value == "true");
    let mut words = vec!["open_terminal", "--folder", &work];
    if runner {
        words.extend(["--command", "cmd /d /c set /a 1234*5678"]);
    }
    let opened = scene.done(&words);
    assert!(opened["folder"] == json!(work), "OPEN-TERMINAL={}", scene.show(&opened));
    let id = id_of(&opened);
    if runner {
        scene.screen_with(&id, "7006652", 1);
        println!("OPEN-TERMINAL=opened command=typed-and-run");
    } else {
        scene.row_when_listed(&id);
        println!("OPEN-TERMINAL=opened command=not-typed");
    }
}

/// Every string of an answer, however deep.
fn strings_of<'a>(value: &'a Value, into: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => into.push(text),
        Value::Array(items) => items.iter().for_each(|item| strings_of(item, into)),
        Value::Object(fields) => fields.values().for_each(|field| strings_of(field, into)),
        _ => {}
    }
}

#[test]
fn the_home_folder_is_the_profile_folder_and_conversations_under_it_are_found() {
    let mut scene = Scene::with_stand_ins("HOME-FOLDER");
    let folder = scene.stand_ins();
    scene.stand_in(&folder, "tnwexe.exe");
    scene.define("tnwexe", "tnwexe-agent", &[], &["tnwexe", "args", &path_text(&folder.join("got.txt"))]);
    scene.choose_to_ask();
    // The service is told the profile folder and no `HOME`: what it finds, it found through `USERPROFILE`.
    let profile = scene.space.home();
    let mut env = scene.space.env();
    env.remove("HOME");
    env.insert("USERPROFILE".to_string(), path_text(&profile));
    scene.must("the-folder-in-the-profile-cannot-be-made", std::fs::create_dir_all(profile.join("sub")));
    // A made-up conversation where the built-in `claude` definition keeps its logs.
    let logs = profile.join(".claude").join("projects").join("-tnw-talk");
    scene.must("the-folder-of-the-logs-cannot-be-made", std::fs::create_dir_all(&logs));
    let talked_in = path_text(&scene.work("talk"));
    let line = json!({"type": "user", "timestamp": "2026-01-01T00:00:00Z", "sessionId": "tnwtalk",
        "cwd": talked_in, "isSidechain": false, "message": {"role": "user", "content": "tnwneedle"}});
    scene.must("the-log-cannot-be-written", std::fs::write(logs.join("tnwtalk.jsonl"), format!("{line}\n")));
    scene.serve_with(&env, false);
    let started = scene.done(&["start_session", "--folder", "~/sub", "--agent", "tnwexe"]);
    assert!(
        started["folder"] == json!(path_text(&profile.join("sub"))),
        "HOME-FOLDER={}",
        scene.show(&started)
    );
    let found = scene.done(&["find_conversations", "--query", "tnwneedle"]);
    assert!(
        found["results"].as_array().is_some_and(|results| results.len() == 1)
            && found["results"][0]["session_id"] == json!("tnwtalk"),
        "HOME-FOLDER={}",
        scene.show(&found)
    );
    let mut said = Vec::new();
    strings_of(&found, &mut said);
    let account = path_text(&profile).to_ascii_lowercase();
    let names_a_place = said.iter().any(|text| {
        text.to_ascii_lowercase().contains(&account) || text.to_ascii_lowercase().contains(".jsonl")
    });
    assert!(!names_a_place, "HOME-FOLDER=the answer names the profile folder or a log file");
    println!("HOME-FOLDER=profile-folder conversation-found no-place-of-the-log");
}

/// `git <words>` through the engine of the space, so that what git makes belongs to the account and not to the
/// administrators' group of this elevated process. Its exit code.
fn git_in_the_space(scene: &Scene, folder: &Path, words: &[&str]) -> Option<i64> {
    let (runtime, engine) = scene.engine_of_the_space();
    let mut argv = vec!["git"];
    argv.extend_from_slice(words);
    let asked = engine.call(
        "machine.exec",
        json!({"argv": argv, "cwd": path_text(folder), "timeout": 30}),
        Some(Duration::from_secs(40)),
    );
    runtime.block_on(asked).ok()?["code"].as_i64()
}

#[test]
fn new_branch_makes_a_work_folder_with_git_and_starts_an_agent_in_it() {
    let mut scene = Scene::with_stand_ins("NEW-BRANCH");
    let folder = scene.stand_ins();
    scene.stand_in(&folder, "tnwexe.exe");
    scene.define("tnwexe", "tnwexe-agent", &[], &["tnwexe", "args", &path_text(&folder.join("got.txt"))]);
    scene.choose_to_ask();
    let work = scene.work("branch");
    let repo = work.join("repo");
    assert!(git_in_the_space(&scene, &work, &["--version"]) == Some(0), "NEW-BRANCH=no-git-on-this-computer");
    assert!(git_in_the_space(&scene, &work, &["init", "repo"]) == Some(0), "NEW-BRANCH=git-init-failed");
    let commit = [
        "-c",
        "user.name=tnw",
        "-c",
        "user.email=tnw@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "one",
    ];
    assert!(git_in_the_space(&scene, &repo, &commit) == Some(0), "NEW-BRANCH=git-commit-failed");
    scene.serve(false);
    let made =
        scene.done(&["new_branch", "--repo", &path_text(&repo), "--branch", "fix", "--agent", "tnwexe"]);
    assert!(made["branch"] == json!("fix"), "NEW-BRANCH={}", scene.show(&made));
    assert!(work.join("repo-fix").is_dir(), "NEW-BRANCH={}", scene.show(&made));
    println!("NEW-BRANCH=work-folder-made agent-started");
}

#[test]
fn a_program_gets_no_prompt_at_its_start_and_the_prompt_said_later_is_typed_text() {
    let mut scene = Scene::with_stand_ins("EXE-PROMPT");
    let folder = scene.stand_ins();
    scene.stand_in(&folder, "tnwexe.exe");
    let got = folder.join("got.txt");
    scene.define("tnwexe", "tnwexe-agent", &[], &["tnwexe", "ask", &path_text(&got), "--tnwfixed"]);
    scene.choose_to_ask();
    let work = path_text(&scene.work("exe-prompt"));
    scene.serve(false);
    let started =
        scene.done(&["start_session", "--folder", &work, "--agent", "tnwexe", "--prompt", INJECTING]);
    assert!(started["prompt_sent"] == json!(false), "EXE-PROMPT={}", scene.show(&started));
    let id = id_of(&started);
    scene.screen_with(&id, "TNWREADY", 1);
    let told = scene.told(&got, &id);
    assert!(
        told.words == ["--tnwfixed"],
        "EXE-PROMPT=the program was given {} words, not its one fixed argument",
        told.words.len()
    );
    let said = scene.done(&["say", "--id", &id, "--text", INJECTING]);
    assert!(said["ok"] == json!(true), "EXE-PROMPT={}", scene.show(&said));
    let screen = scene.screen_with(&id, "TNWREAD", 2);
    scene.must("the-stop-file-cannot-be-written", std::fs::write(folder.join("got.txt.stop"), ""));
    assert!(screen.contains("TNW^INJECTED"), "EXE-PROMPT=the screen: {}", scene.cut(&screen, 600));
    println!("EXE-PROMPT=no-prompt-at-the-start said-later typed");
}

#[test]
fn args_with_a_character_of_the_command_prompt_are_refused_for_a_program_and_others_arrive_exact() {
    let mut scene = Scene::with_stand_ins("EXE-ARGS");
    let folder = scene.stand_ins();
    scene.stand_in(&folder, "tnwexe.exe");
    let got = folder.join("got.txt");
    scene.define("tnwexe", "tnwexe-agent", &[], &["tnwexe", "args", &path_text(&got)]);
    scene.choose_to_ask();
    let work = path_text(&scene.work("exe-args"));
    scene.serve(false);
    for special in ["a&tnwnone", "%PATH%", "a|tnwnone", "a^b"] {
        let one = format!("--args={special}");
        let (code, answer) = scene.tool(&["start_session", "--folder", &work, "--agent", "tnwexe", &one]);
        assert!(
            (code, answer["error"].as_str()) == (1, Some("invalid_input")),
            "EXE-ARGS={}",
            scene.show(&answer)
        );
    }
    let left = scene.sessions();
    assert!(left == 0 && !got.exists(), "EXE-ARGS=something was started by a refused call");
    let started = scene.done(&[
        "start_session",
        "--folder",
        &work,
        "--agent",
        "tnwexe",
        "--args=a b",
        "--args=--x=1",
        "--args=(y);,",
    ]);
    let told = scene.told(&got, &id_of(&started));
    assert!(
        told.words == ["a b", "--x=1", "(y);,"],
        "EXE-ARGS=the arguments did not arrive as they were given ({} words)",
        told.words.len()
    );
    println!("EXE-ARGS=refused-special others-exact");
}

impl Scene {
    fn helper(&self) -> PathBuf {
        let program = std::env::current_exe().ok();
        program
            .and_then(|program| find_helper_above(&program).ok())
            .unwrap_or_else(|| self.stop("the-rig-helper-was-not-built", ""))
    }

    /// Whether a second ordinary process can listen on `127.0.0.1:<port>` (or, for the `wildcard` words, on every
    /// address of `port`), asking to share it (`reuse`) or not (`plain`): `bound` or `refused`.
    fn second_bind(&self, port: u16, how: &str) -> &'static str {
        self.second_bind_or(port, how)
            .unwrap_or_else(|why| self.stop("the-second-process-gave-no-answer", &why))
    }

    /// [`Scene::second_bind`] for a question that is only a fact: why there is no answer instead of a failure.
    fn second_bind_or(&self, port: u16, how: &str) -> Result<&'static str, String> {
        let helper = self.helper();
        let args = vec!["bind".to_string(), port.to_string(), how.to_string()];
        let env = self.space.env();
        let rig_dir = self.rig_dir();
        let report = lowered::run(&Spec {
            program: &helper,
            args: &args,
            env: &env,
            cwd: self.space.root(),
            scratch: &rig_dir,
            label: "bind",
            limit: COMMAND_LIMIT,
        })
        .map_err(|error| error.to_string())?;
        match report.stdout.trim() {
            "BIND=bound" => Ok("bound"),
            said if said.starts_with("BIND=refused ") => Ok("refused"),
            _ => Err(self.said(&report)),
        }
    }

    /// An ordinary process that listens on a port of `127.0.0.1` in the way `how` (the helper's `hold`), and the
    /// port it was given. It ends with the value.
    fn holding(&self, how: &str) -> (HeldChild, u16) {
        self.holding_or(how, how)
            .unwrap_or_else(|why| self.stop("the-listening-process-never-said-its-port", &why))
    }

    /// [`Scene::holding`] for a question that is only a fact; `tag` keeps the files of two holders apart.
    fn holding_or(&self, how: &str, tag: &str) -> Result<(HeldChild, u16), String> {
        let helper = self.helper();
        let file = self.rig_dir().join(format!("held-{tag}"));
        let args = vec!["hold".to_string(), path_text(&file), how.to_string()];
        let env = self.space.env();
        let rig_dir = self.rig_dir();
        let held = lowered::start_held(
            &Spec {
                program: &helper,
                args: &args,
                env: &env,
                cwd: self.space.root(),
                scratch: &rig_dir,
                label: "hold",
                limit: COMMAND_LIMIT,
            },
            false,
        )
        .map_err(|error| error.to_string())?;
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let port = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let read = std::fs::read_to_string(&file);
            last = match &read {
                Ok(text) => format!("{} bytes", text.len()),
                Err(error) => error.to_string(),
            };
            read.ok()?.trim().parse::<u16>().ok()
        });
        match port {
            Some(port) => Ok((held, port)),
            None => Err(self.gave_up_line(
                "the-listening-process-never-said-its-port",
                SCREEN_LIMIT,
                tries,
                &last,
            )),
        }
    }

    /// Two questions about a holder of the shape `holder` (`plain`, or `exclusive`: alone) on loopback, each asked
    /// of a holder and a port of its own, so that nothing waits for a port to come free after a connection: can a
    /// second process listen on every address of the port (`shared` or `refused`), and who then answers a
    /// connection on loopback, with how the second got the port. A step that cannot complete is the value
    /// `unknown <step>`: these are facts and fail nothing. Asked only on a computer that is thrown away
    /// (`not-asked` elsewhere): listening on every address may make a computer of a person ask about its firewall.
    fn wildcard_facts(&self, holder: &str) -> (String, String) {
        if !std::env::var("GITHUB_ACTIONS").is_ok_and(|value| value == "true") {
            return ("not-asked".to_string(), "not-asked".to_string());
        }
        let unknown = |step: &str, why: String| {
            self.say(&format!("PORT-STEP-NOT-COMPLETED step={step} {why}"));
            format!("unknown {step}")
        };
        let shared = match self.holding_or(holder, &format!("{holder}-bind")) {
            Err(why) => unknown("holder", why),
            Ok((_held, port)) => {
                let taken = ["wildcard", "wildcard-reuse"].map(|how| self.second_bind_or(port, how));
                if taken.iter().any(|one| matches!(one, Ok("bound"))) {
                    "shared".to_string()
                } else if let Some(why) = taken.iter().find_map(|one| one.clone().err()) {
                    unknown("bind", why)
                } else {
                    "refused".to_string()
                }
            }
        };
        let loopback = match self.holding_or(holder, &format!("{holder}-loopback")) {
            Err(why) => unknown("holder", why),
            Ok((_held, port)) => match self.claiming(port, holder) {
                Err(why) => unknown("claim", why),
                Ok((_claimed, got)) => {
                    format!("{} holder-{holder}-on-loopback second-on-every-address-{got}", who_answers(port))
                }
            },
        };
        (shared, loopback)
    }

    /// An ordinary process that asks to listen on `port` of every address beside whoever holds it on loopback (the
    /// helper's `claim`), and how it got it: `plain`, `reuse` or `refused`. It ends with the value.
    fn claiming(&self, port: u16, tag: &str) -> Result<(HeldChild, String), String> {
        let helper = self.helper();
        let file = self.rig_dir().join(format!("claimed-{tag}-{port}"));
        let args = vec!["claim".to_string(), path_text(&file), port.to_string()];
        let env = self.space.env();
        let rig_dir = self.rig_dir();
        let held = lowered::start_held(
            &Spec {
                program: &helper,
                args: &args,
                env: &env,
                cwd: self.space.root(),
                scratch: &rig_dir,
                label: "claim",
                limit: COMMAND_LIMIT,
            },
            false,
        )
        .map_err(|error| error.to_string())?;
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let how = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let read = std::fs::read_to_string(&file);
            last = match &read {
                Ok(text) => format!("{} bytes", text.len()),
                Err(error) => error.to_string(),
            };
            read.ok()
        });
        match how {
            Some(how) => Ok((held, how)),
            None => Err(self.gave_up_line("the-claiming-process-never-said", SCREEN_LIMIT, tries, &last)),
        }
    }
}

/// A fact about Windows, asked before the entrance is opened there (decision 0118): while one ordinary process
/// listens on a port of `127.0.0.1`, can another ordinary process of the same account listen on it too? Asked of a
/// listener bound as the standard library binds and of one that asks for the port for itself alone. The first
/// value is a fact and is not judged; a port that is shared although it was asked for alone fails the test.
#[test]
fn whether_a_second_process_can_listen_on_the_port_of_a_listener_on_loopback() {
    let scene = Scene::new("WINFACT-PORT-SHARED", false);
    let mut shared = Vec::new();
    for how in ["plain", "exclusive"] {
        let (held, port) = scene.holding(how);
        let plain = scene.second_bind(port, "plain");
        let reuse = scene.second_bind(port, "reuse");
        // Facts only, never judged, for a holder of either shape: can a second process listen on every address of
        // this port, and who then answers on loopback? The product does not ask for its port alone (decision 0118);
        // whether the two shapes still behave the same says whether that known remedy has become needed.
        let (wildcard, loopback) = scene.wildcard_facts(how);
        if how == "exclusive" {
            scene.say(&format!("WINFACT-PORT-WILDCARD={wildcard}"));
            scene.say(&format!("WINFACT-PORT-WILDCARD-LOOPBACK={loopback}"));
        } else {
            scene.say(&format!("WINFACT-PORT-WILDCARD-PLAIN={wildcard}"));
            scene.say(&format!("WINFACT-PORT-WILDCARD-PLAIN-LOOPBACK={loopback}"));
        }
        drop(held);
        // The control: a port nobody holds (a fresh one, never connected to) can be listened on by the same
        // process, so a refusal above is a refusal. A fact, never judged.
        let control = match std::net::TcpListener::bind("127.0.0.1:0").and_then(|free| free.local_addr()) {
            Ok(address) => scene.second_bind_or(address.port(), "plain").unwrap_or("unknown bind"),
            Err(_) => "unknown port",
        };
        scene.say(&format!(
            "WINFACT-PORT-SHARED-DETAIL=listener-{how} second-plain-{plain} second-reuse-{reuse} nobody-{control}"
        ));
        shared.push(if plain == "bound" || reuse == "bound" { "shared" } else { "refused" });
    }
    scene.say(&format!("WINFACT-PORT-SHARED={}", shared[0]));
    assert!(shared[1] == "refused", "WINFACT-PORT-SHARED=shared-although-asked-for-alone");
    println!("WINFACT-PORT-SHARED-EXCLUSIVE=refused");
}

// --- the outside entrance and the alerts of the service of Windows (decision 0118)

/// Who answers a connection to `127.0.0.1:<port>`: the word of a stand-in that listens (`first` or `second`),
/// `none` when the connection was closed with another word or none, or the step that did not complete.
fn who_answers(port: u16) -> &'static str {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(5)) else {
        return "unknown connect";
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut said = [0_u8; 16];
    match stream.read(&mut said) {
        Ok(read) if said[..read].starts_with(b"first") => "first",
        Ok(read) if said[..read].starts_with(b"second") => "second",
        Ok(_) => "none",
        Err(_) => "unknown read",
    }
}

/// Who answers a request without a key at `address`: `entrance` (the 401 the entrance gives), `other` (anything
/// else that was said: a stand-in says its word), or the step at which nobody answered. Every limit is the one of the
/// other requests of the tests.
fn answers_as_the_entrance(address: SocketAddr) -> &'static str {
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&address, remote_support::PATIENCE) else {
        return "nobody connect";
    };
    let _ = stream.set_read_timeout(Some(remote_support::PATIENCE));
    let _ = stream.set_write_timeout(Some(remote_support::PATIENCE));
    let request = format!(
        "POST / HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\n\
         Content-Length: 2\r\n\r\n{{}}"
    );
    // What was said before an end, an error or a time that ran out is kept.
    let _ = stream.write_all(request.as_bytes());
    let mut said = Vec::new();
    let _ = stream.read_to_end(&mut said);
    if said.starts_with(b"HTTP/1.1 401 ") {
        "entrance"
    } else if said.is_empty() {
        "nobody read"
    } else {
        "other"
    }
}

/// What the receiver of webhooks was posted: the bodies, in the order they came.
type Posted = Arc<Mutex<Vec<String>>>;

/// A receiver of webhooks on this computer: its address, and what is posted to it. It answers 204.
fn receiver() -> std::io::Result<(String, Posted)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/in", listener.local_addr()?);
    let posted = Posted::default();
    let kept = posted.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let mut request = Vec::new();
            let mut part = [0_u8; 4096];
            while let Ok(read) = stream.read(&mut part) {
                request.extend_from_slice(&part[..read]);
                let text = String::from_utf8_lossy(&request).into_owned();
                let body = text.split_once("\r\n\r\n").map(|(head, body)| {
                    let length = head.lines().find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")?
                            .trim()
                            .parse::<usize>()
                            .ok()
                    });
                    (length.unwrap_or_default(), body.to_string())
                });
                match body {
                    Some((length, body)) if body.len() >= length || read == 0 => {
                        kept.lock().unwrap_or_else(PoisonError::into_inner).push(body);
                        break;
                    }
                    _ if read == 0 => break,
                    _ => {}
                }
            }
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
        }
    });
    Ok((url, posted))
}

/// The ids of the sessions that the alerts of these bodies are about.
fn alerted(posted: &Posted) -> Vec<String> {
    let bodies = posted.lock().unwrap_or_else(PoisonError::into_inner).clone();
    bodies
        .iter()
        .filter_map(|body| serde_json::from_str::<Value>(body).ok())
        .flat_map(|body| body["alerts"].as_array().cloned().unwrap_or_default())
        .filter_map(|alert| alert["id"].as_str().map(str::to_string))
        .collect()
}

/// Whether a text of `value` names the session `id`, or holds `word`.
fn names_session(value: &Value, id: &str, word: &str) -> bool {
    let mut said = Vec::new();
    strings_of(value, &mut said);
    let qualified = format!("/{id}");
    said.iter().any(|text| *text == id || text.ends_with(&qualified) || text.contains(word))
}

/// The tools a connection of this level is shown on Windows.
fn tools_shown(view_only: bool) -> Vec<String> {
    tenawa_core::TOOLS
        .iter()
        .filter(|spec| spec.listed_on_windows() && (!view_only || spec.level == tenawa_core::Level::View))
        .map(|spec| spec.name.to_string())
        .collect()
}

impl Scene {
    /// The entrance takes a port that the system chooses; `switched_on` is the setting `remote.enabled`.
    fn any_port(&self, switched_on: Option<bool>) {
        self.must(
            "the-settings-cannot-be-written",
            self.store().update_settings(|settings| {
                settings.remote.port = 0;
                settings.remote.enabled = switched_on;
            }),
        );
    }

    /// A key of `level` made by the command line, and whether an address was said with it. The key is never
    /// printed, in a failure neither.
    fn key(&self, level: &str) -> (String, bool) {
        let name = format!("tnw-{level}");
        let report = self.cli(&["keys", "new", "--name", &name, "--level", level, "--json"]);
        let answer: Value = serde_json::from_str(report.stdout.trim()).unwrap_or_default();
        match answer["key"].as_str() {
            Some(key) if report.exit_code == 0 => (key.to_string(), answer["address"].is_string()),
            _ => self.stop("a-key-could-not-be-made", &format!("exit={}", report.exit_code)),
        }
    }

    /// Where the service listens on TCP, waited for.
    fn listens_on(&self) -> SocketAddr {
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let found = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let rows = tcp4_listening_of(self.serve_pid());
            last = match &rows {
                Ok(rows) => format!("{} rows", rows.len()),
                Err(why) => why.clone(),
            };
            rows.ok().and_then(|rows| rows.first().copied())
        });
        let found = found.unwrap_or_else(|| {
            panic!("{}", self.gave_up_line("the-service-never-listened", SCREEN_LIMIT, tries, &last))
        });
        SocketAddr::V4(found)
    }

    /// The rows of the tables of listeners that are the service's.
    fn listeners(&self) -> tenawa_testkit::system_facts::Listeners {
        listeners_of(self.serve_pid())
            .unwrap_or_else(|why| self.stop("the-table-of-listeners-cannot-be-read", &why))
    }

    /// Wait until an alert about the session `id` was posted.
    fn posted_about(&self, posted: &Posted, id: &str) {
        let mut tries = 0;
        let mut last = "no try was made".to_string();
        let found = wait_until(SCREEN_LIMIT, || {
            tries += 1;
            let ids = alerted(posted);
            last = format!("alerts about {ids:?}");
            ids.iter().any(|alerted| alerted == id).then_some(())
        });
        if found.is_none() {
            panic!("{}", self.gave_up_line("no-alert-was-posted", SCREEN_LIMIT, tries, &last));
        }
    }

    /// Put the file `path` there: a stand-in waits for it.
    fn put(&self, path: &Path) {
        self.must("a-file-for-a-stand-in-cannot-be-written", std::fs::write(path, ""));
    }

    /// A definition of a stand-in agent that reports `state` once `<name>.go` is there and ends once
    /// `<name>.stop` is: the two files.
    fn reporting_agent(&self, name: &str, state: &str) -> (PathBuf, PathBuf) {
        let folder = self.stand_ins();
        self.stand_in(&folder, "tnwagent.exe");
        let go = folder.join(format!("{name}.go"));
        let stop = folder.join(format!("{name}.stop"));
        let command = ["tnwagent", "agent", state, &path_text(&go), &path_text(&stop)];
        self.define(name, &format!("{name}-agent"), &[], &command);
        (go, stop)
    }

    /// A session of the definition `name`, started by the command line, once its program reads.
    fn start_agent(&self, name: &str) -> String {
        let work = path_text(&self.work(name));
        let id = id_of(&self.done(&["start_session", "--folder", &work, "--agent", name]));
        self.screen_with(&id, "TNWREADY", 1);
        id
    }
}

#[test]
fn the_entrance_opens_only_for_something_to_serve_on_one_port_of_loopback_that_no_second_process_takes() {
    hide_panics_from_the_public_log();
    let mut scene = Scene::new("ENTRANCE-PORT", false);
    scene.any_port(None);
    scene.serve(false);
    for _ in 0..3 {
        let rows = scene.listeners();
        assert!(
            rows.total() == 0,
            "ENTRANCE-PORT=it listens with nothing to serve: {}",
            scene.scrub(&rows.line())
        );
        std::thread::sleep(Duration::from_secs(1));
    }
    let _ = scene.key("view");
    let address = scene.listens_on();
    let listening = tcp4_listening_of(scene.serve_pid())
        .unwrap_or_else(|why| scene.stop("the-table-of-listeners-cannot-be-read", &why));
    assert!(
        listening.len() == 1 && listening[0].ip().octets() == [127, 0, 0, 1],
        "ENTRANCE-PORT=not one port of 127.0.0.1: {} rows",
        listening.len()
    );
    let rows = scene.listeners();
    assert!(
        (rows.tcp4, rows.tcp6, rows.udp4, rows.udp6) == (1, 0, 0, 0),
        "ENTRANCE-PORT=it listens on more: {}",
        scene.scrub(&rows.line())
    );
    let refused = Http::to(address).request("POST", "/", &[("Content-Type", "application/json")], b"{}");
    assert!(refused.status == 401, "ENTRANCE-PORT=a request without a key was not answered 401");
    for how in ["plain", "reuse"] {
        let second = scene.second_bind(address.port(), how);
        assert!(second == "refused", "ENTRANCE-PORT=a second process took the port");
    }
    println!("ENTRANCE-PORT=closed-until-a-key one-port-of-loopback second-bind-refused");
    // While another process listens on the same port of every address, is loopback still the entrance's? The
    // entrance has to answer there, whatever became of the second process: nobody answering fails as anything else
    // answering does. A second process that could not listen, or whose step did not complete, shows nothing about
    // the port and says so. (Only on a computer that is thrown away: see the port test.)
    let said = if std::env::var("GITHUB_ACTIONS").is_ok_and(|value| value == "true") {
        let claimed = scene.claiming(address.port(), "entrance");
        let answered = answers_as_the_entrance(address);
        assert!(
            answered == "entrance",
            "ENTRANCE-PORT=loopback was not answered by the entrance: {}",
            scene.scrub(answered)
        );
        match claimed {
            Err(why) => {
                scene.say(&format!("PORT-STEP-NOT-COMPLETED step=claim {why}"));
                "not-shown second-unknown".to_string()
            }
            Ok((_claimed, got)) if got == "refused" => "not-shown second-refused".to_string(),
            Ok((_claimed, got)) => format!("loopback-answered-by-the-entrance second-on-every-address-{got}"),
        }
    } else {
        "not-asked".to_string()
    };
    scene.say(&format!("ENTRANCE-WILDCARD={said}"));
}

#[test]
fn the_entrance_stays_closed_with_a_key_when_the_settings_switch_it_off() {
    hide_panics_from_the_public_log();
    let mut scene = Scene::new("ENTRANCE-OFF", false);
    scene.any_port(Some(false));
    scene.serve(false);
    let (_, addressed) = scene.key("full");
    assert!(!addressed, "ENTRANCE-OFF=an address was said for an entrance that is switched off");
    // The entrance looks at its settings every two seconds: give it time to open, if it would.
    std::thread::sleep(Duration::from_secs(5));
    let rows = scene.listeners();
    assert!(rows.total() == 0, "ENTRANCE-OFF=it listens: {}", scene.scrub(&rows.line()));
    println!("ENTRANCE-OFF=closed-with-a-key");
}

#[test]
fn an_app_logs_in_is_approved_and_is_held_to_its_level_through_the_entrance() {
    hide_panics_from_the_public_log();
    let mut scene = Scene::new("ENTRANCE-LOGIN", true);
    scene.any_port(Some(true));
    let id = scene.open_session();
    scene.serve(false);
    scene.look_at_42(&id);
    let http = Http::to(scene.listens_on());
    let app = App::register(&http, "tnw-app", "http://127.0.0.1:1/back");
    let (page, number) = app.open_page();
    scene.done(&["approve", &number, "--level", "view", "--json"]);
    let sent_on = app.follow(&page);
    let code = query_value(&sent_on, "code")
        .unwrap_or_else(|| scene.stop("the-page-sent-the-browser-on-without-a-code", ""));
    let tokens = app.exchange(&code);
    let mcp = Mcp::new(&http, &tokens.access);
    assert!(
        mcp.tools() == tools_shown(true),
        "ENTRANCE-LOGIN=the list of a `view` connection is another one"
    );
    let (failed, rows) = mcp.call("overview", json!({"scope": "all"}));
    assert!(!failed && names_session(&rows, &id, "calc"), "ENTRANCE-LOGIN={}", scene.show(&rows));
    let say = json!({"id": id, "text": "set /a 1234*5678"});
    let (failed, said) = mcp.call("say", say.clone());
    assert!(failed && said["error"] == json!("forbidden_level"), "ENTRANCE-LOGIN={}", scene.show(&said));
    let connections = scene.done(&["connections", "--json"]);
    let connection = connections[0]["id"].as_str().unwrap_or_default().to_string();
    scene.done(&["connections", "level", &connection, "full", "--json"]);
    assert!(
        mcp.tools() == tools_shown(false),
        "ENTRANCE-LOGIN=the list of a `full` connection is another one"
    );
    let (failed, said) = mcp.call("say", say);
    assert!(!failed, "ENTRANCE-LOGIN={}", scene.show(&said));
    scene.screen_with(&id, "7006652", 1);
    // No request to join: both addresses of the line answer 404, and nothing waits for a person.
    for path in ["/link", "/link/file"] {
        let status = http.post_json(path, &json!({"ask": "join", "host": "tnw-other"})).status;
        assert!(status == 404, "ENTRANCE-LOGIN=a request to join was not answered 404");
    }
    let waiting = scene.done(&["pending", "--json"]);
    assert!(
        waiting["requests"].as_array().is_some_and(Vec::is_empty),
        "ENTRANCE-LOGIN=something waits: {}",
        scene.show(&waiting)
    );
    println!("ENTRANCE-LOGIN=approved view-refused-say full-typed");
    println!("NO-JOIN=refused-404 nothing-waits");
}

#[test]
fn a_hidden_session_is_not_there_for_an_outside_caller_and_no_alert_names_it() {
    hide_panics_from_the_public_log();
    let mut scene = Scene::with_stand_ins("OUTSIDE-HIDDEN");
    let (shown_go, shown_stop) = scene.reporting_agent("tnwshown", "blocked");
    let (hidden_go, hidden_stop) = scene.reporting_agent("tnwsecret", "blocked");
    scene.choose_to_ask();
    scene.any_port(None);
    scene.serve(false);
    let (url, posted) = scene.must("the-receiver-cannot-be-made", receiver());
    scene.done(&["alert_targets", "--action", "add", "--kind", "webhook", "--value", &url]);
    let shown = scene.start_agent("tnwshown");
    let hidden = scene.start_agent("tnwsecret");
    let done = scene.cli(&["hide", &hidden]);
    assert!(done.exit_code == 0, "OUTSIDE-HIDDEN={}", scene.said(&done));
    let (key, _) = scene.key("full");
    let mcp = Mcp::new(&Http::to(scene.listens_on()), &key);
    // The hidden one first: by the time the other's alert is there, one of it would be too.
    scene.put(&hidden_go);
    scene.screen_with(&hidden, "TNWSENT", 1);
    scene.put(&shown_go);
    scene.posted_about(&posted, &shown);
    let not_there = |scene: &Scene| {
        let (failed, rows) = mcp.call("overview", json!({"scope": "all"}));
        assert!(
            !failed && !names_session(&rows, &hidden, "tnwsecret"),
            "OUTSIDE-HIDDEN=overview: {}",
            scene.show(&rows)
        );
        for (tool, input) in [("look", json!({"id": hidden})), ("say", json!({"id": hidden, "text": "x"}))] {
            let (failed, said) = mcp.call(tool, input);
            assert!(failed && said["error"] == json!("not_found"), "OUTSIDE-HIDDEN={}", scene.show(&said));
        }
        for tool in ["history", "whats_new", "my_turn"] {
            let (failed, said) = mcp.call(tool, json!({}));
            // (The history line of the calls just refused names no session.)
            assert!(
                !failed && !names_session(&said, &hidden, "tnwsecret"),
                "OUTSIDE-HIDDEN={}",
                scene.show(&said)
            );
        }
    };
    not_there(&scene);
    // It ends while it is hidden, and stays out.
    scene.put(&hidden_stop);
    std::thread::sleep(Duration::from_secs(8));
    not_there(&scene);
    let posted_of_it = alerted(&posted).contains(&hidden);
    let bodies = posted.lock().unwrap_or_else(PoisonError::into_inner).join(" ");
    assert!(
        !posted_of_it && !bodies.contains("tnwsecret"),
        "OUTSIDE-HIDDEN=an alert names the hidden session"
    );
    scene.put(&shown_stop);
    println!("OUTSIDE-HIDDEN=not-there also-after-its-end");
    println!("ALERT-WEBHOOK=needs-you-posted none-of-the-hidden");
}

#[test]
fn a_session_that_directs_gets_the_alert_typed_into_it() {
    hide_panics_from_the_public_log();
    let mut scene = Scene::with_stand_ins("ALERT-TERMINAL");
    let (director_go, director_stop) = scene.reporting_agent("tnwdirector", "idle");
    let (worker_go, worker_stop) = scene.reporting_agent("tnwworker", "blocked");
    scene.choose_to_ask();
    scene.serve(false);
    // The director reports at once: an alert is typed only into a session that says it is an agent.
    scene.put(&director_go);
    let director = scene.start_agent("tnwdirector");
    scene.screen_with(&director, "TNWSENT", 1);
    scene.done(&["alert_targets", "--action", "add", "--kind", "terminal", "--value", &director]);
    let _worker = scene.start_agent("tnwworker");
    scene.put(&worker_go);
    scene.screen_with(&director, "[tenawa alert]", 1);
    scene.screen_with(&director, "TNWGOT", 1);
    scene.put(&director_stop);
    scene.put(&worker_stop);
    println!("ALERT-TERMINAL=typed-into-the-directing-session");
}
