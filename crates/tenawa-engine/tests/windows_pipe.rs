#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! The engine's named pipe on Windows (decision 0100): a real engine in a test space answers,
//! a terminal runs a program, and the client sends nothing to a pipe that is not its own
//! engine's. The rule itself (`pipe_trust::judge`) is tested on every platform; here the facts
//! come from real handles.
//!
//! Every pipe a test makes has a name of its own and lives only as long as the test. The
//! `unsafe` calls are single calls, each with a comment, and each one allowed on its own
//! statement.

use std::ffi::c_void;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::time::{Duration, Instant};
use tenawa_engine::pipe::{caller, facts_of_handle, verdict_of_handle};
use tenawa_engine::pipe_trust::{Verdict, Who, judge, session_pipe_path, sid_to_string};
use tenawa_engine::{EngineError, EngineExt, RunRequest, SocketEngine};
use tenawa_testkit::EngineSpace;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME,
    SECURITY_ATTRIBUTES, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const PATIENCE: Duration = Duration::from_secs(20);

/// A name for a pipe of this test: no engine, no other test, no other run has it.
fn unique_name(what: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("tnw-test-{what}-{}-{nanos}", std::process::id())
}

fn path_of(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

fn me() -> String {
    sid_to_string(&caller().unwrap().sid).unwrap()
}

/// The access list that the engine's own pipes have: SYSTEM and this account, protected.
fn engine_like_list() -> String {
    format!("D:P(A;;FA;;;SY)(A;;FA;;;{})", me())
}

/// A pipe made with a security descriptor given as text. `Err` carries the error of Windows.
fn make_pipe(name: &str, sddl: &str, instances: usize) -> std::io::Result<NamedPipeServer> {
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
    options.pipe_mode(PipeMode::Byte).max_instances(instances).reject_remote_clients(true);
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

/// Turn the privilege on in the token `token`; whether it is on.
fn enable_on(token: HANDLE) -> bool {
    let mut luid = LUID { LowPart: 0, HighPart: 0 };
    // SAFETY: a null system name means this computer; `luid` is a valid place for the identifier.
    #[allow(unsafe_code)]
    let found = unsafe { LookupPrivilegeValueW(std::ptr::null(), SE_RESTORE_NAME, &mut luid) };
    if found == 0 {
        eprintln!("SeRestorePrivilege has no identifier: {}", std::io::Error::last_os_error());
        return false;
    }
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
    };
    // SAFETY: `privileges` is a valid TOKEN_PRIVILEGES of one entry; the previous state is not asked for.
    #[allow(unsafe_code)]
    let adjusted = unsafe {
        AdjustTokenPrivileges(token, 0, &privileges, 0, std::ptr::null_mut(), std::ptr::null_mut())
    };
    // SAFETY: nothing but this function holds the answer of the last call.
    #[allow(unsafe_code)]
    let left = unsafe { GetLastError() };
    adjusted != 0 && left != ERROR_NOT_ALL_ASSIGNED
}

/// Try to turn on the privilege that lets a pipe be made with another owner. Whether it is on.
fn enable_restore_privilege() -> bool {
    // SAFETY: no arguments; it gives a pseudo handle that needs no closing.
    #[allow(unsafe_code)]
    let process = unsafe { GetCurrentProcess() };
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is a valid place for the handle that is made.
    #[allow(unsafe_code)]
    let opened = unsafe { OpenProcessToken(process, TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) };
    if opened == 0 {
        eprintln!(
            "the token could not be opened to turn on SeRestorePrivilege: {}",
            std::io::Error::last_os_error()
        );
        return false;
    }
    let on = enable_on(token);
    // SAFETY: `token` is the handle that OpenProcessToken made; nothing else closes it.
    #[allow(unsafe_code)]
    let _ = unsafe { CloseHandle(token) };
    on
}

/// What the server side of a pipe received from the first client that connects (at most
/// `PATIENCE`): the number of bytes before the client went away.
async fn bytes_received(mut server: NamedPipeServer) -> usize {
    if tokio::time::timeout(PATIENCE, server.connect()).await.is_err() {
        return 0;
    }
    let mut total = 0;
    let mut buffer = [0u8; 512];
    while let Ok(Ok(read)) = tokio::time::timeout(Duration::from_secs(5), server.read(&mut buffer)).await {
        if read == 0 {
            break;
        }
        total += read;
    }
    total
}

/// An engine that is not one: it answers every `hello` as an engine would, over the pipe it listens
/// on, until the client goes away. (A call of the client greets the engine first and then makes the
/// call: `hello` is two requests.) What it received is returned: one line per request.
async fn serve_hellos(server: &mut NamedPipeServer) -> Vec<String> {
    let (reader, mut writer) = tokio::io::split(server);
    let mut lines = BufReader::new(reader);
    let mut seen = Vec::new();
    loop {
        let mut line = String::new();
        match tokio::time::timeout(Duration::from_secs(10), lines.read_line(&mut line)).await {
            Ok(Ok(read)) if read > 0 => {}
            _ => return seen,
        }
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        let reply = serde_json::json!({"jsonrpc": "2.0", "id": request["id"], "result": {
            "version": tenawa_core::engine::TESTED_VERSION, "generation": 1, "framed": false,
            "core": {"id": "x", "name": "test"}, "methods": ["hello"], "features": []}});
        seen.push(line.trim().to_string());
        writer.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
        writer.flush().await.unwrap();
    }
}

/// A client of the engine at `path`: the greeting must be answered within `connect`, and a call
/// within ten seconds (not the 75 of the default: a test that waits for an answer that does not
/// come ends in seconds).
fn client_of(path: impl Into<std::path::PathBuf>, connect: Duration) -> SocketEngine {
    SocketEngine::new(path.into()).with_connect_timeout(connect).with_call_timeout(Duration::from_secs(10))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hello_is_answered_over_the_pipe() {
    let space = EngineSpace::start().unwrap_or_else(|error| panic!("{error}"));
    let engine = client_of(space.socket_path(), Duration::from_secs(10));
    let hello = engine.hello().await.unwrap_or_else(|error| panic!("{error}\n{}", space.diagnosis()));
    assert!(tenawa_core::engine::version_supported(&hello.version), "{}", hello.version);
    assert!(hello.methods.iter().any(|method| method == "terminal.run"));
    assert_eq!(hello.raw()["version"], serde_json::json!(hello.version));
    // What the verdict saw for the real engine's pipe: the first Windows run records which branch passed.
    let session = space.session().to_string();
    let name = tenawa_testkit::pipe_names()
        .into_iter()
        .find(|name| tenawa_testkit::guard::is_engine_pipe_of(name, &session))
        .expect("the engine of the space has its pipe");
    // Only the right to read the security: the engine sees a client that connects and says nothing.
    let pipe = std::fs::OpenOptions::new().access_mode(READ_CONTROL).open(path_of(&name)).unwrap();
    let facts = facts_of_handle(pipe.as_raw_handle()).unwrap();
    let caller = caller().unwrap();
    println!(
        "WINDOWS-VERDICT-FACTS owner={:?} entries={} protected={} caller_elevated={} verdict={:?}",
        facts.owner,
        facts.entries.len(),
        facts.protected,
        caller.elevated,
        judge(&facts, caller.elevated)
    );
    assert_eq!(judge(&facts, caller.elevated), Verdict::Trust, "{facts:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_run_in_a_terminal_shows_its_output() {
    let space = EngineSpace::start().unwrap_or_else(|error| panic!("{error}"));
    let engine = client_of(space.socket_path(), Duration::from_secs(10));
    // The program is `cmd.exe` with an argument line, not the engine's own shell. It waits a few
    // seconds after the sum so that the terminal is still there when its screen is read.
    let mut request = RunRequest::new(["cmd.exe", "/c", "set /a 6*7 & ping -n 8 127.0.0.1 > nul"]);
    request.no_parent = true;
    request.name = Some("calc".to_string());
    let started = engine.run(&request).await.unwrap_or_else(|error| panic!("{error}\n{}", space.diagnosis()));
    let address = started.address.clone();
    let deadline = Instant::now() + PATIENCE;
    let mut last = String::new();
    loop {
        if let Ok(screen) = engine.read(&address, 0).await {
            last = screen.text.clone();
            if last.contains("42") {
                return;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the screen never showed 42; it showed: {last:?}\n{}",
            space.diagnosis()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_pipe_is_engine_down_and_nothing_is_sent() {
    // A pipe named outright that does not exist, and a look for a session that has no pipe.
    let missing = client_of(path_of(&unique_name("missing")), Duration::from_secs(2));
    let error = missing.hello().await.unwrap_err();
    assert!(error.is_down(), "{error}");
    let none =
        client_of(session_pipe_path(&unique_name("nosession").replace('-', "x")), Duration::from_secs(2));
    let error = none.hello().await.unwrap_err();
    assert!(error.is_down(), "{error}");
    assert!(error.to_string().contains("no pipe of the engine's name shape"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_busy_pipe_is_tried_again_until_the_limit() {
    let name = unique_name("busy");
    // One instance, taken by another client: the pipe is busy for everybody else.
    let mut server = make_pipe(&name, &engine_like_list(), 1).unwrap();
    let occupier = ClientOptions::new().open(path_of(&name)).unwrap();
    server.connect().await.unwrap();

    // Until the limit: the client keeps trying and then says the engine is down.
    let started = Instant::now();
    let patient = client_of(path_of(&name), Duration::from_millis(600));
    let error = patient.hello().await.unwrap_err();
    assert!(error.is_down(), "{error}");
    assert!(started.elapsed() >= Duration::from_millis(500), "gave up at once: {:?}", started.elapsed());

    // And it gets in when the pipe is freed meanwhile: the pipe passes the check, the greeting and
    // the call arrive, and the answers come back.
    let freed = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        drop(occupier);
        server.disconnect().unwrap();
        server.connect().await.unwrap();
        let seen = serve_hellos(&mut server).await;
        (server, seen)
    });
    let started = Instant::now();
    let hello = client_of(path_of(&name), Duration::from_secs(10)).hello().await.unwrap();
    assert!(tenawa_core::engine::version_supported(&hello.version));
    assert!(started.elapsed() < Duration::from_secs(8), "took {:?}", started.elapsed());
    let (_server, seen) = freed.await.unwrap();
    assert_eq!(seen.len(), 2, "the greeting and the call: {seen:?}");
    for line in &seen {
        let request: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(request["method"], "hello", "{line}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pipe_with_a_wider_access_list_gets_no_byte() {
    let name = unique_name("wide");
    // SYSTEM, this account and Everyone.
    let server = make_pipe(&name, &format!("D:P(A;;FA;;;SY)(A;;FA;;;{})(A;;FA;;;WD)", me()), 1).unwrap();
    let received = tokio::spawn(bytes_received(server));
    let error = client_of(path_of(&name), Duration::from_secs(5)).hello().await.unwrap_err();
    assert!(error.is_down(), "{error}");
    assert!(error.to_string().contains("names somebody besides SYSTEM and this account"), "{error}");
    assert_eq!(received.await.unwrap(), 0, "a byte reached a pipe with a wider access list");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pipe_owned_by_another_identity_gets_no_byte() {
    let name = unique_name("owner");
    let privileged = enable_restore_privilege();
    eprintln!("SeRestorePrivilege turned on: {privileged}");
    let made = if privileged {
        make_pipe(&name, &format!("O:SY{}", engine_like_list()), 1)
    } else {
        Err(std::io::Error::other("no privilege"))
    };
    match made {
        Ok(server) => {
            // The pipe's owner is SYSTEM: not this account, not Administrators.
            let facts = facts_of_handle(server.as_raw_handle()).unwrap();
            assert_eq!(facts.owner, Who::System, "{facts:?}");
            let received = tokio::spawn(bytes_received(server));
            let error = client_of(path_of(&name), Duration::from_secs(5)).hello().await.unwrap_err();
            assert!(matches!(error, EngineError::Down { .. }), "{error}");
            assert!(error.to_string().contains("is not owned by this account"), "{error}");
            assert_eq!(received.await.unwrap(), 0, "a byte reached a pipe owned by another identity");
        }
        Err(error) => {
            // The owner could not be changed here: what is shown is that the facts of a real handle
            // are the ones the rule is given, and that the rule says what the unit tests say it does.
            eprintln!(
                "a pipe owned by SYSTEM could not be made ({error}): the rule is run on the facts of a pipe of this account instead"
            );
            let server = make_pipe(&name, &engine_like_list(), 1).unwrap();
            let handle = server.as_raw_handle();
            let facts = facts_of_handle(handle).unwrap();
            let elevated = caller().unwrap().elevated;
            assert_eq!(facts.entries.len(), 2, "{facts:?}");
            assert!(facts.protected && facts.has_access_list, "{facts:?}");
            assert!(matches!(facts.owner, Who::Me | Who::Administrators), "{facts:?}");
            assert_eq!(verdict_of_handle(handle).unwrap(), judge(&facts, elevated));
            // Another owner in the same facts is refused.
            let mut other = facts.clone();
            other.owner = Who::Other;
            assert!(matches!(judge(&other, elevated), Verdict::Refuse(_)));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_trusted_pipe_and_one_busy_one_is_not_decided_and_gets_no_byte() {
    // Two pipes of the engine's name shape for one session: one is free and passes the rule, the other
    // is in use (so it cannot be judged). Which one is the engine's is not known, so the client
    // does not use the one that passes: it waits as for a busy pipe and then says the engine is down.
    let session = format!("tnwbusy{}", std::process::id());
    let free_name = format!("herdr-core-testfree-{session}.sock");
    let busy_name = format!("herdr-core-testbusy-{session}.sock");
    let free = make_pipe(&free_name, &engine_like_list(), 1).unwrap();
    let busy = make_pipe(&busy_name, &engine_like_list(), 1).unwrap();
    let occupier = ClientOptions::new().open(path_of(&busy_name)).unwrap();
    busy.connect().await.unwrap();
    let received = tokio::spawn(bytes_received(free));
    let started = Instant::now();
    let error = client_of(session_pipe_path(&session), Duration::from_millis(800)).hello().await.unwrap_err();
    assert!(error.is_down(), "{error}");
    assert!(started.elapsed() >= Duration::from_millis(700), "decided at once: {:?}", started.elapsed());
    drop(occupier);
    // The pipe that passed the rule got no byte: the client had not decided.
    assert_eq!(received.await.unwrap(), 0, "a byte reached a pipe while another candidate was undecided");
}
