#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! Two of the facts the service phase of the tenth plan waits for, seen with the rig for a child that keeps
//! running (`tenawa_testkit::rig::lowered::start_held`: the child is held in a job that ends everything in it when
//! the test lets go of it):
//!
//! - `PIPE-AT-MEDIUM`: a pipe that a Medium child made with a descriptor of its own (the account as owner, a
//!   protected list of SYSTEM and the account) is read by the elevated parent as owned by the account, with that
//!   list and **no integrity label**, and a second Medium process of the same job opens it too.
//! - `ENGINE-AT-MEDIUM`: an engine started outside the job (through the lowered child that runs to its end, and
//!   the guard) is greeted by **two** Medium processes of the job at the same moment, and after the space stops it,
//!   it is gone without a kill by number: the process handle the space holds to the process that served its pipe
//!   is signalled and the pipe's name is not found.
//!
//! Each test says one line of its own and, as the tests of the rig of the ninth plan do, says
//! `unknown <reason>` for what could not be shown and passes: the Windows job copies the line into its summary and
//! the orchestrator reads it. The children are this test program again (`--ignored --exact <test>`); they are
//! ignored tests that do nothing unless the rig of a test in this very scratch folder started them
//! (`tenawa_testkit::rig::check_child`). The descriptor text of the pipe is built here: the store's builder is in a
//! crate this one may not depend on.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};
use tenawa_engine::pipe::{caller, facts_of_handle};
use tenawa_engine::pipe_trust::{Who, sid_to_string};
use tenawa_engine::{EngineExt, SocketEngine};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::guard::passed_through;
use tenawa_testkit::rig::lowered::{HeldChild, start_held_child_test};
use tenawa_testkit::rig::{self, ChildScope, Integrity};
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, LABEL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;

const MAKES_A_PIPE: &str = "rig_child_makes_a_pipe";
const OPENS_THE_PIPE: &str = "rig_child_opens_the_pipe";
const STARTS_TWO_GREETERS: &str = "rig_child_starts_two_greeters";
const GREETS: &str = "rig_child_greets_once";

/// A scratch folder of the test kit (`tnw-<id>`, the rig folder in it) for a test that needs no engine.
struct Place {
    root: PathBuf,
}

impl Place {
    fn new(what: &str) -> Place {
        let nanos =
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
        let root = std::env::temp_dir().join(format!("tnw-{what}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        std::fs::create_dir_all(root.join("rig")).unwrap();
        Place { root }
    }

    fn rig(&self) -> PathBuf {
        self.root.join("rig")
    }

    fn env(&self) -> std::collections::BTreeMap<String, String> {
        let mut env = passed_through(|name| std::env::var(name).ok());
        env.insert("TEMP".to_string(), self.root.join("tmp").display().to_string());
        env.insert("TMP".to_string(), self.root.join("tmp").display().to_string());
        env
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        for _ in 0..10 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while !done() {
        if began.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// A file written whole before it is looked for (written beside it, then renamed).
fn put(path: &Path, text: &str) {
    let part = path.with_extension("part");
    std::fs::write(&part, text).unwrap();
    std::fs::rename(&part, path).unwrap();
}

fn path_of(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// What a child test does first: nothing at all unless the rig of a test in this scratch folder started it
/// (it fails otherwise); then it says what its token is like.
fn start_as_a_child(test: &str) -> ChildScope {
    let scope = rig::require_parent(test, &[]).unwrap_or_else(|why| {
        panic!("refusing to run `{test}`: it is a child that the rig of a test starts, and {why}")
    });
    rig::lowered::print_own_facts();
    scope
}

fn said(held: &HeldChild) -> String {
    format!("stdout: {}; stderr: {}", held.stdout().trim(), held.stderr().trim())
}

// ---- PIPE-AT-MEDIUM

fn me() -> String {
    sid_to_string(&caller().unwrap().sid).unwrap()
}

/// The descriptor of the pipes the child makes: the account as owner and a protected list of SYSTEM and the account.
/// No system access list is named, so no label is given.
fn pipe_descriptor() -> String {
    let me = me();
    format!("O:{me}D:P(A;;FA;;;SY)(A;;FA;;;{me})")
}

fn make_pipe(name: &str, first: bool) -> std::io::Result<NamedPipeServer> {
    let wide: Vec<u16> = pipe_descriptor().encode_utf16().chain(std::iter::once(0)).collect();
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
    options.pipe_mode(PipeMode::Byte).max_instances(4).first_pipe_instance(first).reject_remote_clients(true);
    // SAFETY: `attributes` is a valid SECURITY_ATTRIBUTES that points at a valid descriptor and outlives the call.
    #[allow(unsafe_code)]
    let created = unsafe {
        options.create_with_security_attributes_raw(path_of(name), std::ptr::addr_of_mut!(attributes).cast())
    };
    // SAFETY: `descriptor` was allocated by the conversion above and nothing uses it after the pipe is made.
    #[allow(unsafe_code)]
    let _ = unsafe { LocalFree(descriptor) };
    created
}

/// The owner, the list and the label of the object `handle` is open on, as bytes: the label is the part of the
/// system access list that `LABEL_SECURITY_INFORMATION` asks for, which needs the right to read the security
/// (`READ_CONTROL`) and no other.
fn descriptor_with_label(handle: std::os::windows::io::RawHandle) -> Result<Vec<u8>, String> {
    let wanted = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
    let mut needed = 0u32;
    // SAFETY: a size query: no buffer is given (null, length 0), `needed` is a place for one u32.
    #[allow(unsafe_code)]
    let _ = unsafe { GetKernelObjectSecurity(handle, wanted, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(format!("the size of the security cannot be asked: {}", std::io::Error::last_os_error()));
    }
    let mut buffer = vec![0u8; needed as usize];
    let mut given = 0u32;
    // SAFETY: `buffer` has `needed` writable bytes, which is the length that is given.
    #[allow(unsafe_code)]
    let read =
        unsafe { GetKernelObjectSecurity(handle, wanted, buffer.as_mut_ptr().cast(), needed, &mut given) };
    if read == 0 {
        return Err(format!("the security cannot be read: {}", std::io::Error::last_os_error()));
    }
    Ok(buffer)
}

#[test]
fn a_pipe_made_at_medium_is_the_accounts_alone_and_carries_no_label() {
    let place = Place::new("pipe");
    let program = std::env::current_exe().unwrap();
    let unknown = |reason: String| println!("{}", rig::pipe_unknown(&reason));
    let held = match start_held_child_test(
        &program,
        MAKES_A_PIPE,
        &[OPENS_THE_PIPE],
        &place.env(),
        &place.rig(),
        Duration::from_secs(120),
    ) {
        Ok(held) => held,
        Err(error) => return unknown(error.to_string()),
    };
    let ready = place.rig().join("pipe-ready");
    if !wait_until(Duration::from_secs(60), || {
        ready.is_file() || held.wait_for_exit(Duration::ZERO).ok().flatten().is_some()
    }) || !ready.is_file()
    {
        return unknown(format!("the child made no pipe; {}", said(&held)));
    }
    let name = std::fs::read_to_string(place.rig().join("pipe-name")).unwrap().trim().to_string();
    // The elevated parent opens the pipe with the right to read its security only.
    let pipe = match OpenOptions::new().access_mode(READ_CONTROL).open(path_of(&name)) {
        Ok(pipe) => pipe,
        Err(error) => {
            return unknown(format!("the parent cannot open the pipe to read its security: {error}"));
        }
    };
    let facts = match facts_of_handle(pipe.as_raw_handle()) {
        Ok(facts) => facts,
        Err(why) => return unknown(format!("the owner and the list cannot be read: {why}")),
    };
    let label = match descriptor_with_label(pipe.as_raw_handle()).and_then(|bytes| rig::label_of(&bytes)) {
        Ok(label) => label,
        Err(why) => return unknown(format!("the label cannot be read: {why}")),
    };
    let owner = match facts.owner {
        Who::Me => "me",
        Who::System => "system",
        Who::Administrators => "administrators",
        Who::Other => "other",
    };
    let one_each =
        |who: Who| facts.entries.iter().filter(|entry| entry.allow && entry.who == who).count() == 1;
    let list_exact =
        facts.protected && facts.entries.len() == 2 && one_each(Who::System) && one_each(Who::Me);
    put(&place.rig().join("release"), "now");
    match held.wait_for_exit(Duration::from_secs(60)) {
        Ok(Some(0)) => {}
        other => return unknown(format!("the child did not end well ({other:?}); {}", said(&held))),
    }
    let out = held.stdout();
    // Both processes that touch the pipe are ordinary: the child that made it and the second process that opened it
    // (it said its token too, and the child printed it with the rest of what it said).
    if let Err(error) = rig::judge_all(&out, 2) {
        return unknown(format!("{error}; {}", said(&held)));
    }
    if !out.lines().any(|line| line.trim() == "OPENER=opened") {
        return unknown(format!("the second process of the job did not open the pipe; {}", said(&held)));
    }
    println!("{}", rig::pipe_line(owner, list_exact, label));
    println!(
        "    read by the parent: owner {:?}, {} entries, protected {}, label {:?}",
        facts.owner,
        facts.entries.len(),
        facts.protected,
        label.map(Integrity::word)
    );
    println!("    the second process of the job opened it too");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
async fn rig_child_makes_a_pipe() {
    let scope = start_as_a_child(MAKES_A_PIPE);
    let rig_folder = scope.root.join("rig");
    let name = format!(
        "tnw-job-pipe-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
    );
    // Three instances: one for the parent to read, one for the second process, one to spare.
    let mut servers =
        vec![make_pipe(&name, true).unwrap_or_else(|error| panic!("the pipe cannot be made: {error}"))];
    for _ in 0..2 {
        servers.push(
            make_pipe(&name, false)
                .unwrap_or_else(|error| panic!("a second instance cannot be made: {error}")),
        );
    }
    put(&rig_folder.join("pipe-name"), &name);
    // The second process of the job: a grandchild of this child, which inherits its token and its job.
    let program = std::env::current_exe().unwrap();
    let opener = rig::grandchild_command(&program, OPENS_THE_PIPE).stdin(Stdio::null()).output();
    match opener {
        Ok(output) => {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                println!("{line}");
            }
        }
        Err(error) => println!("OPENER=did-not-start {error}"),
    }
    put(&rig_folder.join("pipe-ready"), "ready");
    // The parent reads the pipe now; the pipe stays until it says it has.
    let release = rig_folder.join("release");
    let began = Instant::now();
    while !release.is_file() && began.elapsed() < Duration::from_secs(90) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(servers);
}

#[test]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
fn rig_child_opens_the_pipe() {
    let scope = start_as_a_child(OPENS_THE_PIPE);
    let name = std::fs::read_to_string(scope.root.join("rig").join("pipe-name")).unwrap_or_default();
    match OpenOptions::new().access_mode(GENERIC_READ | GENERIC_WRITE).open(path_of(name.trim())) {
        Ok(_) => println!("OPENER=opened"),
        Err(error) => println!("OPENER=refused {error}"),
    }
}

// ---- ENGINE-AT-MEDIUM

fn engine_unknown(reason: impl std::fmt::Display) {
    println!("{}", rig::engine_unknown(&reason.to_string()));
}

#[test]
fn an_engine_started_outside_the_job_answers_two_processes_inside_it() {
    let mut space = match EngineSpace::new() {
        Ok(space) => space,
        Err(error) => return engine_unknown(format!("the space cannot be made: {error}")),
    };
    // The engine is started as today: through the lowered child that runs to its end, and the guard; outside the job.
    if let Err(error) = space.start_engine_lowered() {
        return engine_unknown(format!("the engine did not come up at medium: {error}"));
    }
    let program = std::env::current_exe().unwrap();
    let rig_folder = space.root().join("rig");
    let held = match start_held_child_test(
        &program,
        STARTS_TWO_GREETERS,
        &[GREETS],
        &space.env(),
        &rig_folder,
        Duration::from_secs(120),
    ) {
        Ok(held) => held,
        Err(error) => return engine_unknown(error),
    };
    match held.wait_for_exit(Duration::from_secs(120)) {
        Ok(Some(0)) => {}
        Ok(other) => {
            return engine_unknown(format!("the child of the job ended with {other:?}; {}", said(&held)));
        }
        Err(error) => return engine_unknown(error),
    }
    let out = held.stdout();
    // The child and the two greeters it started are ordinary processes (each said its token).
    if let Err(error) = rig::judge_all(&out, 3) {
        return engine_unknown(format!("{error}; {}", said(&held)));
    }
    let greeted = out.lines().filter(|line| line.contains("GREET=ok")).count();
    let versions = out.lines().filter(|line| line.contains("VERSION=")).count();
    if greeted != 2 || versions != 2 {
        return engine_unknown(format!("{greeted} of the two processes got the version; {}", said(&held)));
    }
    // The engine goes away through the space, and nothing is killed by a number: the process handle the space holds
    // is signalled and the pipe's name is not found.
    drop(held);
    let before = space.engine_process_id();
    if let Err(error) = space.stop_engine() {
        return engine_unknown(format!("the space could not stop the engine: {error}"));
    }
    match (space.engine_has_ended(Duration::from_secs(10)), space.engine_pipe_gone()) {
        (Some(true), Some(Ok(true))) => {
            println!("{}", rig::ENGINE_REACHABLE);
            println!(
                "    two processes of the job greeted the engine; it was served by process {before:?} and is gone"
            );
        }
        (ended, gone) => engine_unknown(format!(
            "the engine was not seen to be gone: its process ended {ended:?}, its pipe gone {gone:?}; {:?}; {}",
            space.engine_note(),
            space.diagnosis()
        )),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
async fn rig_child_starts_two_greeters() {
    let scope = start_as_a_child(STARTS_TWO_GREETERS);
    let rig_folder = scope.root.join("rig");
    let program = std::env::current_exe().unwrap();
    // Two grandchildren of this child (same token, same job); each waits for the file `go` and then greets.
    let mut greeters = Vec::new();
    for _ in 0..2 {
        greeters.push(
            rig::grandchild_command(&program, GREETS)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn(),
        );
    }
    let ready = |count: usize| {
        std::fs::read_dir(&rig_folder)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with("greeter-ready-"))
                    .count()
                    >= count
            })
            .unwrap_or(false)
    };
    let began = Instant::now();
    while !ready(2) && began.elapsed() < Duration::from_secs(60) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    put(&rig_folder.join("go"), "go");
    for (number, greeter) in greeters.into_iter().enumerate() {
        match greeter.and_then(std::process::Child::wait_with_output) {
            Ok(output) => {
                for line in String::from_utf8_lossy(&output.stdout).lines() {
                    println!("G{}| {line}", number + 1);
                }
            }
            Err(error) => println!("G{}| GREET=did-not-run {error}", number + 1),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
async fn rig_child_greets_once() {
    let scope = start_as_a_child(GREETS);
    let session = scope.session().expect("the scratch folder of the rig names a session");
    let rig_folder = scope.root.join("rig");
    put(&rig_folder.join(format!("greeter-ready-{}", std::process::id())), "ready");
    let began = Instant::now();
    while !rig_folder.join("go").is_file() && began.elapsed() < Duration::from_secs(60) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let engine = SocketEngine::new(rig::engine_socket_pattern(&session))
        .with_connect_timeout(Duration::from_secs(10))
        .with_call_timeout(Duration::from_secs(10));
    match engine.hello().await {
        Ok(hello) => println!("GREET=ok\nVERSION={}", hello.version),
        Err(error) => println!("GREET=refused {error}"),
    }
}
