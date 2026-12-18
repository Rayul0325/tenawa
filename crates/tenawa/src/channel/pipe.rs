//! The Windows client of the inside channel: how the command line reaches the service over its
//! named pipe (decisions 0102 and 0103).
//!
//! The name of the pipe is a random value in the data folder (`service-pipe`), read with
//! [`tenawa_store::read_service_pipe`], which makes nothing and repairs nothing. The pipe is opened
//! as a client that lets the server learn who the client is and nothing more
//! (`SECURITY_IDENTIFICATION`), and **before the first byte is written** the security of the OPEN
//! handle is read and judged ([`tenawa_core::service_pipe::judge_service_pipe`]): the account owns
//! it, its list is protected, and it holds exactly SYSTEM and the account with full control. A pipe
//! that is not that is closed unwritten ([`admit`]).
//!
//! Every way in which the service cannot be reached is `server_unreachable`, which promises that
//! nothing was run, and each says its own thing: the name is not known (no folder, no value file,
//! not this account's alone, not readable), no pipe has the name, the pipe is busy, another account
//! holds the name, the pipe is not the service's. The sentences say what the code knows.
//!
//! The client does not look at its own integrity level: a command typed in an elevated window may
//! talk to a service that runs at the ordinary level (decision 0102 decided it; it has not been
//! seen yet).
//!
//! The parts that do not open anything are here for every operating system and are tested on all of
//! them; what opens the pipe is Windows only.

// Outside Windows nothing opens the pipe, so only the tests use what is below (they run on every
// system, so that the sentences and the check before the first byte are tested wherever the tests run).
#![cfg_attr(not(windows), allow(dead_code))]

use std::time::Duration;
use tenawa_core::descriptor::{Caller, read_descriptor};
use tenawa_core::service_pipe::{Verdict, judge_service_pipe};
use tenawa_core::{ErrorCode, ToolError};
use tenawa_store::ServicePipeError;

/// What to do when a pipe with the service's name is not the service of this account, or may not
/// be opened: the name is a value in the data folder, and it is made again by the next service.
const WHEN_THE_NAME_IS_TAKEN: &str = "If something else holds the name, stop it, delete the `service-pipe` file in the data folder while no service runs, and start `tenawa serve` again: the service then makes a new name.";

fn unreachable(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ServerUnreachable, message)
}

/// The service cannot be reached because the name of its pipe cannot be had.
pub(super) fn no_name(error: &ServicePipeError) -> ToolError {
    match error {
        ServicePipeError::NoFolder(_) => unreachable(
            "The tenawa service cannot be reached: the data folder is not there, so the name of its pipe is not known. Start the service with `tenawa serve`.",
        ),
        ServicePipeError::NoValueFile(_) => unreachable(
            "The tenawa service cannot be reached: the data folder has no `service-pipe` file, so the name of its pipe is not known. The service makes it when it starts: start it with `tenawa serve`.",
        ),
        ServicePipeError::NotTheAccountsAlone(_) => unreachable(
            "The tenawa service cannot be reached: the data folder or its `service-pipe` file is not this account's alone, so nothing was read from it and nothing was changed. The service puts what is this account's own right when it starts (`tenawa serve`); what another account owns has to be moved away.",
        ),
        ServicePipeError::Unreadable(why) => unreachable(format!(
            "The tenawa service cannot be reached: the file that holds the name of its pipe could not be read ({why}). Nothing was sent."
        )),
    }
}

/// No pipe has the service's name.
pub(super) fn not_running() -> ToolError {
    unreachable(
        "The tenawa service is not running: no pipe with its name exists. Start it with `tenawa serve`.",
    )
}

/// Every instance of the pipe stayed in use for the whole limit.
pub(super) fn busy(limit: Duration) -> ToolError {
    unreachable(format!(
        "The tenawa service is busy: every instance of its pipe stayed in use for {} seconds. Nothing was sent; try again in a moment.",
        limit.as_secs()
    ))
}

/// Windows refused to open the pipe for this account.
pub(super) fn may_not_open() -> ToolError {
    unreachable(format!(
        "A pipe with the name of the tenawa service exists and this account may not open it. Nothing was sent. {WHEN_THE_NAME_IS_TAKEN}"
    ))
}

/// The pipe could not be opened for a reason of the system.
pub(super) fn could_not_open(error: &std::io::Error) -> ToolError {
    unreachable(format!("The pipe of the tenawa service could not be opened: {error}. Nothing was sent."))
}

/// A pipe with the service's name exists and is not this account's alone.
fn not_the_service(reason: &str) -> ToolError {
    unreachable(format!(
        "A pipe with the name of the tenawa service exists, but it is not this account's alone ({reason}). Nothing was sent to it. {WHEN_THE_NAME_IS_TAKEN}"
    ))
}

/// A pipe with the service's name exists and its security could not be read.
fn not_checked(why: &str) -> ToolError {
    unreachable(format!(
        "A pipe with the name of the tenawa service exists, but its security could not be checked ({why}). Nothing was sent to it."
    ))
}

/// The pipe that is open, only when it is the service of this account: the security that was read
/// from the open handle (`descriptor`, or why it could not be read) is judged, and a pipe that
/// fails is dropped here, closed, **with no byte written to it**. Nothing writes to `stream` in this
/// function: whatever it holds when it is handed over is what the caller wrote, which is nothing.
pub(super) fn admit<S>(
    stream: S,
    descriptor: Result<Vec<u8>, String>,
    caller: &Caller,
) -> Result<S, ToolError> {
    let bytes = descriptor.map_err(|why| not_checked(&why))?;
    let descriptor = read_descriptor(&bytes, caller).map_err(|why| not_checked(&why))?;
    match judge_service_pipe(&descriptor) {
        Verdict::Trust => Ok(stream),
        Verdict::Refuse(reason) => Err(not_the_service(reason.describe())),
    }
}

#[cfg(windows)]
pub(super) use windows::connect;

#[cfg(windows)]
mod windows {
    use super::{admit, busy, could_not_open, may_not_open, no_name, not_running, unreachable};
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, IntoRawHandle};
    use std::path::Path;
    use std::time::{Duration, Instant};
    use tenawa_core::ToolResult;
    use tenawa_core::service_pipe::service_pipe_name;
    use tenawa_store::read_service_pipe;
    use tokio::net::windows::named_pipe::NamedPipeClient;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OVERLAPPED, READ_CONTROL, SECURITY_IDENTIFICATION,
    };

    /// How long to wait between two tries of a busy pipe.
    const BUSY_PAUSE: Duration = Duration::from_millis(10);

    /// The words of a failed reading of the pipe's security: no first bytes, which hold SIDs.
    const WORDING: tenawa_win::Wording =
        tenawa_win::Wording { what: "the security of the pipe", first_bytes: false };

    /// The user id that [`read_service_pipe`] asks for: Windows has none, and the reader ignores it.
    const NO_UNIX_UID: u32 = u32::MAX;

    /// Open the pipe of the service of the data folder `data_dir`, check it, and hand it to tokio.
    /// The whole of it (reading the name, waiting while the pipe is busy, checking) takes at most
    /// `limit`, as the Unix client's connecting does. Nothing is made, repaired or written.
    pub(in crate::channel) async fn connect(data_dir: &Path, limit: Duration) -> ToolResult<NamedPipeClient> {
        let started = Instant::now();
        let value = read_service_pipe(data_dir, NO_UNIX_UID).map_err(|error| no_name(&error))?;
        let name = service_pipe_name(value.expose()).ok_or_else(|| {
            unreachable("The tenawa service cannot be reached: the name value in the data folder is not one that a pipe can be named with. Nothing was sent.")
        })?;
        let caller = tenawa_win::caller().map_err(|why| {
            unreachable(format!(
                "The tenawa service cannot be reached: the account of this process could not be read ({why}). Nothing was sent."
            ))
        })?;
        let file = loop {
            // The same flags as the engine's client: the server may learn who the client is
            // (`SECURITY_IDENTIFICATION`) and cannot act as it; nothing is created (open, never create).
            let opened = OpenOptions::new()
                .access_mode(GENERIC_READ | GENERIC_WRITE | READ_CONTROL)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(name.expose());
            match opened {
                Ok(file) => break file,
                Err(error) => match error.raw_os_error().map(|code| code as u32) {
                    Some(ERROR_PIPE_BUSY) if started.elapsed() < limit => {
                        tokio::time::sleep(BUSY_PAUSE).await
                    }
                    Some(ERROR_PIPE_BUSY) => return Err(busy(limit)),
                    Some(ERROR_FILE_NOT_FOUND) => return Err(not_running()),
                    Some(ERROR_ACCESS_DENIED) => return Err(may_not_open()),
                    _ => return Err(could_not_open(&error)),
                },
            }
        };
        // BEFORE the first byte: the security of the open handle, judged.
        let descriptor =
            tenawa_win::security_descriptor(file.as_raw_handle(), WORDING).map(|(bytes, _)| bytes);
        let file = admit(file, descriptor, caller)?;
        let raw = file.into_raw_handle();
        // SAFETY: `raw` is the open, overlapped handle of a pipe that has just been taken out of `file`, so
        // nothing else owns or closes it; tokio takes it over (the call is made inside a runtime).
        #[allow(unsafe_code)]
        let client = unsafe { NamedPipeClient::from_raw_handle(raw) };
        client.map_err(|error| {
            unreachable(format!("The pipe of the tenawa service could not be given to the runtime: {error}."))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tenawa_store::StoreError;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const ME: [u8; 28] =
        [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0, 244, 1, 0, 0];
    const OTHER: [u8; 28] =
        [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0, 245, 1, 0, 0];
    const SYSTEM: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
    const ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    const FULL: u32 = 0x001f_01ff;

    fn caller() -> Caller {
        Caller { sid: ME.to_vec(), elevated: false }
    }

    /// A self-relative descriptor made byte by byte: an owner and a protected list of allow
    /// entries (mask, SID).
    fn descriptor(owner: &[u8], protected: bool, entries: &[(u32, &[u8])]) -> Vec<u8> {
        let mut acl = vec![2, 0, 0, 0];
        acl.extend_from_slice(&u16::try_from(entries.len()).unwrap().to_le_bytes());
        acl.extend_from_slice(&[0, 0]);
        for (mask, sid) in entries {
            acl.extend_from_slice(&[0, 0]);
            acl.extend_from_slice(&u16::try_from(8 + sid.len()).unwrap().to_le_bytes());
            acl.extend_from_slice(&mask.to_le_bytes());
            acl.extend_from_slice(sid);
        }
        let size = u16::try_from(acl.len()).unwrap().to_le_bytes();
        acl[2] = size[0];
        acl[3] = size[1];
        let control: u16 = 0x8000 | 0x0004 | if protected { 0x1000 } else { 0 };
        let owner_at = 20u32;
        let dacl_at = owner_at + u32::try_from(owner.len()).unwrap();
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&control.to_le_bytes());
        bytes.extend_from_slice(&owner_at.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&dacl_at.to_le_bytes());
        bytes.extend_from_slice(owner);
        bytes.extend_from_slice(&acl);
        bytes
    }

    fn the_service() -> Vec<u8> {
        descriptor(&ME, true, &[(FULL, &SYSTEM), (FULL, &ME)])
    }

    /// What the far end of a pipe that is dropped unwritten sees: how many bytes came before it
    /// closed.
    async fn bytes_seen(mut far: tokio::io::DuplexStream) -> usize {
        let mut seen = Vec::new();
        far.read_to_end(&mut seen).await.unwrap();
        seen.len()
    }

    #[tokio::test]
    async fn a_pipe_that_is_the_accounts_alone_is_handed_on_and_can_be_written_to() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut near = admit(near, Ok(the_service()), &caller()).unwrap();
        near.write_all(b"{\"op\":\"status\"}\n").await.unwrap();
        drop(near);
        let mut seen = String::new();
        far.read_to_string(&mut seen).await.unwrap();
        assert_eq!(seen, "{\"op\":\"status\"}\n");
    }

    #[tokio::test]
    async fn a_pipe_that_is_not_the_accounts_alone_is_closed_with_nothing_written_to_it() {
        let wide = descriptor(&ME, true, &[(FULL, &SYSTEM), (FULL, &ME), (FULL, &OTHER)]);
        let unprotected = descriptor(&ME, false, &[(FULL, &SYSTEM), (FULL, &ME)]);
        let administrators = descriptor(&ADMINISTRATORS, true, &[(FULL, &SYSTEM), (FULL, &ME)]);
        let another = descriptor(&OTHER, true, &[(FULL, &SYSTEM), (FULL, &ME)]);
        let narrower = descriptor(&ME, true, &[(FULL, &SYSTEM), (0x0012_019f, &ME)]);
        for (what, bytes) in [
            ("a third entry", wide),
            ("not protected", unprotected),
            ("owned by the Administrators group", administrators),
            ("owned by another account", another),
            ("an entry that is narrower", narrower),
        ] {
            let (near, far) = tokio::io::duplex(64);
            let refused = admit(near, Ok(bytes), &caller()).unwrap_err();
            assert_eq!(refused.code, ErrorCode::ServerUnreachable, "{what}");
            assert!(refused.message.contains("Nothing was sent to it"), "{what}: {}", refused.message);
            assert!(refused.message.contains("`service-pipe`"), "{what}: it says how to recover");
            assert_eq!(bytes_seen(far).await, 0, "{what}: not one byte was written");
        }
    }

    #[tokio::test]
    async fn a_pipe_whose_security_cannot_be_read_is_closed_with_nothing_written_to_it() {
        for descriptor in [
            Err("the security of the pipe cannot be read: nope".to_string()),
            Ok(vec![0u8; 8]),
            Ok(Vec::new()),
        ] {
            let (near, far) = tokio::io::duplex(64);
            let refused = admit(near, descriptor, &caller()).unwrap_err();
            assert_eq!(refused.code, ErrorCode::ServerUnreachable);
            assert!(refused.message.contains("could not be checked"), "{}", refused.message);
            assert_eq!(bytes_seen(far).await, 0);
        }
    }

    /// The judge of the test kit (`serve_judge`, which the tests of the real service on Windows use) looks for words in
    /// the sentences of this file. The kit cannot depend on this crate, so the words are pinned here, where both are
    /// visible: if a sentence is reworded, this test fails on the Mac instead of the runner test failing for a
    /// reason that is only the wording.
    #[test]
    fn the_words_that_the_judge_of_the_test_kit_looks_for_are_in_the_sentences_of_the_command_line() {
        use tenawa_testkit::serve_judge::{
            SAID_MAY_NOT_OPEN, SAID_NOT_THE_ACCOUNTS_ALONE, judge_planted_pipe, kind_of_sentence,
        };
        let opened_not = may_not_open().message;
        let refused = not_the_service("its access list is wider").message;
        assert!(opened_not.contains(SAID_MAY_NOT_OPEN), "{opened_not}");
        assert!(
            refused.contains(SAID_NOT_THE_ACCOUNTS_ALONE) && refused.contains("Nothing was sent to it"),
            "{refused}"
        );
        let server_unreachable = Some("server_unreachable");
        assert_eq!(
            judge_planted_pipe(false, 0, 1, server_unreachable, &opened_not),
            Ok("planted=not-opened")
        );
        assert_eq!(
            judge_planted_pipe(true, 0, 1, server_unreachable, &refused),
            Ok("planted=refused-after-check")
        );
        // The kind word of every sentence of this file is the one that says what it is.
        let path = PathBuf::from("/data");
        let damaged = StoreError::Damaged { path: path.clone(), problem: "x".into() };
        let kinds = [
            (no_name(&ServicePipeError::NoFolder(path.clone())).message, "no-data-folder"),
            (no_name(&ServicePipeError::NoValueFile(path.clone())).message, "no-value-file"),
            (
                no_name(&ServicePipeError::NotTheAccountsAlone(path)).message,
                "value-file-or-folder-not-the-accounts-alone",
            ),
            (no_name(&ServicePipeError::Unreadable(damaged)).message, "value-file-unreadable"),
            (not_running().message, "no-pipe-with-the-name"),
            (busy(Duration::from_secs(3)).message, "busy"),
            (could_not_open(&std::io::Error::other("boom")).message, "open-failed"),
            (not_checked("why").message, "check-failed"),
            (opened_not, "may-not-open"),
            (refused, "pipe-not-the-accounts-alone"),
        ];
        for (sentence, word) in kinds {
            assert_eq!(kind_of_sentence(&sentence), word, "{word}");
        }
    }

    #[test]
    fn each_way_of_not_having_the_name_is_server_unreachable_with_words_of_its_own() {
        let path = PathBuf::from("/data");
        let damaged =
            StoreError::Damaged { path: path.clone(), problem: "it does not hold the name value".into() };
        let errors = [
            ServicePipeError::NoFolder(path.clone()),
            ServicePipeError::NoValueFile(path.clone()),
            ServicePipeError::NotTheAccountsAlone(path),
            ServicePipeError::Unreadable(damaged),
        ];
        let words: Vec<String> = errors.iter().map(|error| no_name(error).message).collect();
        for (error, message) in errors.iter().zip(&words) {
            assert_eq!(no_name(error).code, ErrorCode::ServerUnreachable);
            assert!(message.starts_with("The tenawa service cannot be reached"), "{message}");
        }
        let distinct: std::collections::BTreeSet<&String> = words.iter().collect();
        assert_eq!(distinct.len(), words.len(), "{words:?}");
        assert!(words[0].contains("data folder is not there") && words[0].contains("`tenawa serve`"));
        assert!(words[1].contains("no `service-pipe` file") && words[1].contains("`tenawa serve`"));
        assert!(words[2].contains("not this account's alone") && words[2].contains("nothing was changed"));
        assert!(words[3].contains("could not be read"));
    }

    #[test]
    fn the_other_ways_of_not_reaching_the_pipe_are_server_unreachable_and_say_nothing_was_sent() {
        let limit = Duration::from_secs(3);
        let denied = may_not_open();
        let others = [
            ("not running", not_running(), "no pipe with its name exists"),
            ("busy", busy(limit), "every instance of its pipe stayed in use for 3 seconds"),
            ("may not open", denied, "this account may not open it"),
            ("could not open", could_not_open(&std::io::Error::other("boom")), "could not be opened: boom"),
        ];
        let mut all = std::collections::BTreeSet::new();
        for (what, error, says) in others {
            assert_eq!(error.code, ErrorCode::ServerUnreachable, "{what}");
            assert!(error.message.contains(says), "{what}: {}", error.message);
            assert!(all.insert(error.message), "{what}: its words are its own");
        }
        assert!(may_not_open().message.contains("delete the `service-pipe` file"));
        // It says what Windows said and not whose pipe it is: the same refusal is what a pipe of this
        // very account gives to a process at a lower integrity level than its label.
        let denied = may_not_open().message;
        assert!(denied.contains("this account may not open it. Nothing was sent."), "{denied}");
        assert!(!denied.contains("not this account's service"), "{denied}");
        assert!(busy(limit).message.contains("Nothing was sent"));
    }

    #[test]
    fn no_sentence_of_the_client_carries_a_pipe_name_or_a_value() {
        let samples = [
            no_name(&ServicePipeError::NoValueFile(PathBuf::from("/d"))).message,
            not_running().message,
            busy(Duration::from_secs(3)).message,
            may_not_open().message,
            not_the_service("it is not owned by this account").message,
            not_checked("nope").message,
        ];
        for text in samples {
            assert!(!text.contains("tnw_pipe_") && !text.contains(r"\\.\pipe"), "{text}");
        }
    }
}
