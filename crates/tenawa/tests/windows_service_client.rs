#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! The command line's client of the service on Windows (decision 0103): it reads the name of the
//! pipe from the data folder and makes and repairs nothing, opens the pipe, checks the OPEN handle
//! before the first byte, and only then talks. None of these tests needs a running service: each
//! makes a pipe server of its own, in this process, with the security descriptor it wants, under
//! the name that the client will compute from a value in a data folder of the test.
//!
//! **The test process on the GitHub runner is elevated** (a high integrity level, the
//! Administrators group enabled), so a pipe that it makes without saying who owns it is owned by the
//! Administrators group. Every pipe here says its owner in its descriptor. A case that cannot be
//! built on the computer it runs on prints `CASE-NOT-BUILT <what>: <why>` and the test ends there
//! (a line of the summary shows it). The `unsafe` calls are single calls with a comment, each
//! allowed on its own statement.
//!
//! Every test prints at least one fixed line that says what it showed, so that a test that ran to
//! `ok` and showed nothing can be told from one that showed something: `CLIENT-TALKS `,
//! `MASKS=client `, `CLIENT-REFUSES `, `NO-VALUE `, `NO-PIPE `, `BUSY-FREED `, `BUSY-STAYS `, and
//! `CASE-NOT-BUILT <case>: <reason>` for a case that could not be made here.

use serde_json::json;
use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tenawa::channel::Client;
use tenawa_core::ErrorCode;
use tenawa_core::descriptor::{Who, read_descriptor, sid_to_string};
use tenawa_core::names::Dirs;
use tenawa_core::service_pipe::service_pipe_name;
use tenawa_store::Store;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

const PATIENCE: Duration = Duration::from_secs(20);

/// A data folder of this test, with a store opened in it.
struct Place {
    root: PathBuf,
    dirs: Dirs,
}

impl Place {
    fn new(what: &str) -> Place {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let root = std::env::temp_dir().join(format!("tnw-client-{what}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let dirs = Dirs { config: root.join("config"), data: root.join("data") };
        Place { root, dirs }
    }

    /// The store, opened (the folders are made the account's alone), and the value it keeps for the
    /// service's pipe, made now.
    fn with_a_value(&self) -> String {
        let store = Store::open(&self.dirs).unwrap();
        store.service_pipe().unwrap().expose().to_string()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn me() -> String {
    sid_to_string(&tenawa_win::caller().unwrap().sid).unwrap()
}

/// A pipe server made with a security descriptor given as text, under the name that the client
/// computes for `value`. `Err` carries the error of Windows.
fn make_server(value: &str, sddl: &str, instances: usize) -> std::io::Result<NamedPipeServer> {
    let name = service_pipe_name(value).unwrap();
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
        options.create_with_security_attributes_raw(name.expose(), std::ptr::addr_of_mut!(attributes).cast())
    };
    // SAFETY: `descriptor` was allocated by the conversion above and nothing uses it after the pipe is made.
    #[allow(unsafe_code)]
    let _ = unsafe { LocalFree(descriptor) };
    created
}

/// What the service's own pipe looks like: this account owns it, protected, SYSTEM and this
/// account with full control.
fn the_service() -> String {
    format!("O:{me}D:P(A;;FA;;;SY)(A;;FA;;;{me})", me = me())
}

/// What the first client that connects to `server` sent before it went away: the lines, and the
/// number of bytes.
async fn lines_received(mut server: NamedPipeServer) -> (Vec<String>, usize) {
    if tokio::time::timeout(PATIENCE, server.connect()).await.is_err() {
        return (Vec::new(), 0);
    }
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 512];
    while let Ok(Ok(read)) = tokio::time::timeout(Duration::from_secs(5), server.read(&mut buffer)).await {
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
    let lines = String::from_utf8_lossy(&bytes).lines().map(str::to_string).collect();
    (lines, bytes.len())
}

/// The masks that the access list of the pipe's open handle holds for SYSTEM and for this account,
/// as the descriptor reads back (what an SDDL `FA` becomes on a pipe). `None` for one that is not
/// there.
fn masks_of(server: &NamedPipeServer) -> Result<(Option<u32>, Option<u32>), String> {
    let wording = tenawa_win::Wording { what: "the security of the pipe", first_bytes: false };
    let (bytes, _) = tenawa_win::security_descriptor(server.as_raw_handle(), wording)?;
    let read = read_descriptor(&bytes, tenawa_win::caller()?)?;
    let mask_of = |who: Who| read.entries.iter().find(|entry| entry.who == who).map(|entry| entry.mask);
    Ok((mask_of(Who::System), mask_of(Who::Me)))
}

fn shown(mask: Option<u32>) -> String {
    mask.map_or_else(|| "none".to_string(), |mask| format!("0x{mask:08X}"))
}

/// The service in the small: it reads one request line, answers it, and returns the line it read
/// and the masks of its own pipe (read from its own handle, before anyone connects).
async fn answer_one(
    mut server: NamedPipeServer,
) -> (Option<String>, Result<(Option<u32>, Option<u32>), String>) {
    let masks = masks_of(&server);
    (answer_the_first(&mut server).await, masks)
}

async fn answer_the_first(server: &mut NamedPipeServer) -> Option<String> {
    tokio::time::timeout(PATIENCE, server.connect()).await.ok()?.ok()?;
    let (read, mut write) = tokio::io::split(&mut *server);
    let mut line = String::new();
    BufReader::new(read).read_line(&mut line).await.ok()?;
    write.write_all(b"{\"ok\":true,\"result\":{\"pong\":1}}\n").await.ok()?;
    write.flush().await.ok()?;
    Some(line.trim().to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_client_talks_to_a_pipe_that_is_the_accounts_alone() {
    let place = Place::new("talks");
    let value = place.with_a_value();
    let server = match make_server(&value, &the_service(), 1) {
        Ok(server) => server,
        Err(error) => {
            println!("CASE-NOT-BUILT the-service-pipe: {error}");
            return;
        }
    };
    let served = tokio::spawn(answer_one(server));
    let answer = Client::new(&place.dirs).request("status", json!({})).await;
    let (seen, masks) = served.await.unwrap();
    println!("CLIENT-TALKS answered={} request_seen={}", answer.is_ok(), seen.is_some());
    // What the system holds in the list of that pipe, after the client opened it and judged it (one
    // line, no SID and no name): an SDDL `FA` is meant to read back as 0x001F01FF.
    match masks {
        Ok((system, account)) => println!("MASKS=client system={} account={}", shown(system), shown(account)),
        Err(why) => println!("MASKS=client unreadable: {why}"),
    }
    assert_eq!(answer.unwrap(), json!({"pong": 1}));
    assert_eq!(seen.as_deref(), Some(r#"{"op":"status","params":{}}"#), "one request line arrived");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_client_sends_nothing_to_a_pipe_that_is_not_the_accounts_alone() {
    // Each case is a pipe under the service's name that is not this account's alone. The server
    // counts what it receives; the client must refuse before the first byte.
    let me = me();
    let mut built = 0;
    let cases = [
        ("a third entry (an entry for everyone)", format!("O:{me}D:P(A;;FA;;;SY)(A;;FA;;;{me})(A;;GR;;;WD)")),
        ("a list that does not stand alone (it inherits)", format!("O:{me}D:(A;;FA;;;SY)(A;;FA;;;{me})")),
        ("an Administrators owner", format!("O:BAD:P(A;;FA;;;SY)(A;;FA;;;{me})")),
        ("an entry of the account that is narrower", format!("O:{me}D:P(A;;FA;;;SY)(A;;GRGW;;;{me})")),
    ];
    for (what, sddl) in cases {
        let place = Place::new("sends-nothing");
        let value = place.with_a_value();
        let server = match make_server(&value, &sddl, 1) {
            Ok(server) => server,
            Err(error) => {
                println!("CASE-NOT-BUILT {what}: {error}");
                continue;
            }
        };
        let received = tokio::spawn(lines_received(server));
        let answer = Client::new(&place.dirs).request("status", json!({})).await;
        let (lines, bytes) = received.await.unwrap();
        built += 1;
        println!("CLIENT-REFUSES case=\"{what}\" refused={} bytes_received={bytes}", answer.is_err());
        let error = answer.unwrap_err();
        assert_eq!(error.code, ErrorCode::ServerUnreachable, "{what}: {}", error.message);
        assert!(error.message.contains("Nothing was sent to it"), "{what}: {}", error.message);
        assert_eq!(bytes, 0, "{what}: the server received {lines:?}");
    }
    println!("CLIENT-REFUSES built={built} of 4 cases");
    assert!(
        built > 0,
        "no case of refusal could be built here, so nothing was shown (see the CASE-NOT-BUILT lines)"
    );
}

#[tokio::test]
async fn no_value_file_is_server_unreachable_and_the_client_makes_nothing() {
    let place = Place::new("novalue");
    // No data folder at all: it stays absent.
    let error = Client::new(&place.dirs).request("status", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ServerUnreachable, "{}", error.message);
    assert!(error.message.contains("data folder is not there"), "{}", error.message);
    assert!(!place.dirs.data.exists(), "the client made the data folder");
    assert!(!place.dirs.config.exists(), "the client made the config folder");
    // A data folder without the value file: the file is not made.
    Store::open(&place.dirs).unwrap();
    let error = Client::new(&place.dirs).request("status", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ServerUnreachable, "{}", error.message);
    assert!(error.message.contains("no `service-pipe` file"), "{}", error.message);
    assert!(!place.dirs.data.join("service-pipe").exists(), "the client made the value file");
    println!("NO-VALUE unreachable=true folder_made=false value_file_made=false");
}

#[tokio::test]
async fn no_pipe_under_the_name_is_server_unreachable() {
    let place = Place::new("nopipe");
    place.with_a_value();
    let error = Client::new(&place.dirs).request("status", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ServerUnreachable, "{}", error.message);
    assert!(error.message.contains("no pipe with its name exists"), "{}", error.message);
    assert!(!Client::new(&place.dirs).reachable().await);
    println!("NO-PIPE unreachable=true reachable=false");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_busy_pipe_is_waited_for_within_the_limit() {
    busy_and_freed().await;
    busy_and_staying().await;
}

/// The only instance is in use and is let go again: the client waits while it is busy, gets in after
/// the release, and does so inside the limit. The wait is tied to an event (the holder says
/// "released" just before it lets go), not to a length of time.
async fn busy_and_freed() {
    let place = Place::new("busy-freed");
    let value = place.with_a_value();
    let Ok(mut server) = make_server(&value, &the_service(), 1) else {
        println!("CASE-NOT-BUILT busy-freed: the service's pipe could not be made");
        return;
    };
    let name = service_pipe_name(&value).unwrap();
    let holder = ClientOptions::new().open(name.expose());
    server.connect().await.unwrap();
    let held = holder.unwrap();
    let released = Arc::new(AtomicBool::new(false));
    let marks = Arc::clone(&released);
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        marks.store(true, Ordering::SeqCst);
        drop(held);
        server.disconnect().unwrap();
        let mut buffer = [0u8; 64];
        server.connect().await.unwrap();
        let read = server.read(&mut buffer).await.unwrap();
        server.write_all(b"{\"ok\":true,\"result\":{\"pong\":2}}\n").await.unwrap();
        server.flush().await.unwrap();
        read
    });
    let started = Instant::now();
    let answer = Client::new(&place.dirs).request("status", json!({})).await;
    let took = started.elapsed();
    // Taken at once, before anything else: was the holder gone when the client's answer came?
    let after_the_release = released.load(Ordering::SeqCst);
    println!(
        "BUSY-FREED answered={} after_the_release={after_the_release} took_ms={}",
        answer.is_ok(),
        took.as_millis()
    );
    assert_eq!(answer.unwrap(), json!({"pong": 2}));
    assert!(
        after_the_release,
        "the client got an answer while the pipe was still held: it did not wait for it"
    );
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert!(release.await.unwrap() > 0, "the request reached the server once the pipe was free");
}

/// The only instance stays in use: after the three seconds the answer is `server_unreachable` and
/// says the pipe is busy, and nothing was sent.
async fn busy_and_staying() {
    let place = Place::new("busy-stays");
    let value = place.with_a_value();
    let Ok(mut server) = make_server(&value, &the_service(), 1) else {
        println!("CASE-NOT-BUILT busy-stays: the service's pipe could not be made");
        return;
    };
    let name = service_pipe_name(&value).unwrap();
    let holder = ClientOptions::new().open(name.expose());
    server.connect().await.unwrap();
    let _holder = holder.unwrap();
    let started = Instant::now();
    let error = Client::new(&place.dirs).request("status", json!({})).await.unwrap_err();
    let took = started.elapsed();
    println!(
        "BUSY-STAYS unreachable={} took_ms={}",
        error.code == ErrorCode::ServerUnreachable,
        took.as_millis()
    );
    assert_eq!(error.code, ErrorCode::ServerUnreachable, "{}", error.message);
    assert!(error.message.contains("busy") && error.message.contains("3 seconds"), "{}", error.message);
    // The client gave up only at its own limit (it measures the three seconds with its own clock,
    // started before the test's, so this lower bound cannot fail on a slow runner) and not much later.
    assert!(took >= Duration::from_secs(3) && took < Duration::from_secs(8), "{took:?}");
    // The held instance never received a request line from the waiting client.
    let mut buffer = [0u8; 64];
    let read = tokio::time::timeout(Duration::from_millis(200), server.read(&mut buffer)).await;
    assert!(!matches!(read, Ok(Ok(count)) if count > 0), "the waiting client wrote to a busy pipe");
}
