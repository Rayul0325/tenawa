//! What `serve --detach` and `serve --stop` wait for, and what they say of what they saw (decision 0119).
//!
//! Nothing here starts a process or opens a pipe of its own: the service, the lock of its data folder and the
//! process that was started are handed in ([`Service`], [`Launched`]), so that every limit and every sentence
//! is tested on every operating system, with a clock that the test moves.
//!
//! **Every wait on a service ends.** A service may take a connection and say nothing. One deadline, set when
//! the command begins, covers connecting, sending and reading of everything the command asks
//! ([`START_LIMIT`], [`STOP_LIMIT`]); the limit is put around each request here, and the client itself has
//! none (a tool call may take long).

#[cfg(windows)]
use crate::channel::Client;
use crate::channel::{Progress, ending};
use crate::lang::Lang;
use crate::ops::{OP_STATUS, OP_STOP};
use crate::service_body::LOCK_FILE;
use serde_json::Value;
#[cfg(windows)]
use serde_json::json;
use std::fs::{File, TryLockError};
use std::future::Future;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tokio::time::{Instant, sleep, timeout_at};

/// How long `--detach` takes at most. A service answers after its first look at the engine, which may take
/// the engine's own start limit.
pub(super) const START_LIMIT: Duration = Duration::from_secs(60);
/// How long `--stop` takes at most.
pub(super) const STOP_LIMIT: Duration = Duration::from_secs(30);
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// What the lock of the data folder says about a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lock {
    /// Nothing holds it (there may be no lock file at all).
    Free,
    /// Something holds it.
    Held,
    /// The file could not be asked.
    Unknown,
}

/// Ask the lock of the data folder `data`, making nothing.
pub(super) fn lock_of(data: &Path) -> Lock {
    let file = match File::options().read(true).write(true).open(data.join(LOCK_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Lock::Free,
        Err(_) => return Lock::Unknown,
    };
    // Taken only to be let go again, when `file` is dropped here.
    match file.try_lock() {
        Ok(()) => Lock::Free,
        Err(TryLockError::WouldBlock) => Lock::Held,
        Err(TryLockError::Error(_)) => Lock::Unknown,
    }
}

/// The service of one data folder, as a command line reaches it.
pub(super) trait Service {
    /// One request of the inside channel, with no limit of its own on the answer; `progress` is marked as
    /// [`Client::request_telling`] marks it.
    fn ask(&self, op: &str, progress: &Progress) -> impl Future<Output = ToolResult>;
    /// The lock of the data folder.
    fn lock(&self) -> Lock;
}

/// The service behind the inside channel of the folders whose data folder is `data`.
#[cfg(windows)]
pub(super) struct Reached {
    pub client: Client,
    pub data: PathBuf,
}

#[cfg(windows)]
impl Service for Reached {
    async fn ask(&self, op: &str, progress: &Progress) -> ToolResult {
        self.client.request_telling(op, json!({}), progress).await
    }

    fn lock(&self) -> Lock {
        lock_of(&self.data)
    }
}

/// The process that `--detach` started.
pub(super) trait Launched {
    fn number(&self) -> u32;
    /// Whether it has ended: `Some((well, how))`, `well` for an end with exit code 0.
    fn ended(&mut self) -> Result<Option<(bool, String)>, String>;
}

/// How `--detach` came out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Start {
    /// The process that was started answers.
    Started { number: u32 },
    /// Another service answers.
    Already { pid: Option<u64> },
    /// The first request was taken and not answered; nothing was started.
    Silent,
    /// The process that was started has not answered in time and still runs.
    Waiting { number: u32 },
    /// The process that was started ended well, something holds the service's lock and nothing answered.
    Held,
    /// The process that was started ended without a service that answers; what it ended with.
    Ended(String),
    /// It could not be started or looked at.
    Cannot(String),
}

/// How `--stop` came out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stop {
    /// The service let go of the data folder and its channel does not answer. `lost`: the answer to the
    /// request did not arrive.
    Gone { lost: bool },
    /// The request may have reached it, and it was not seen to be gone in time: what was seen last.
    StillThere { lost: bool, lock: Lock, answers: bool },
    /// The service that answers has no stop request.
    TakesNone,
    /// No service runs.
    Nothing,
    /// The request did not reach a service that ran it; why, when the client said.
    NotAsked(Option<String>),
}

fn pid_of(status: &Value) -> Option<u64> {
    status.get("pid").and_then(Value::as_u64)
}

/// What came of one request that was given until the deadline. **The service has said something only when a
/// whole answer was read.** Every other end of a request that was sent (the connection closed, the answer was
/// cut or cannot be read, the deadline came) is [`Reply::Lost`]: nothing is known of what the service did.
enum Reply {
    Answer(Value),
    /// The service refused in words because it is ending: the request was not run, and it is still there.
    Ending(String),
    /// The service answered with another error.
    Refused(ToolError),
    /// The request may have reached a service and no whole answer came.
    Lost,
    /// The request reached no service: why, when the client said so before the deadline.
    Unsent(Option<String>),
}

/// One request of `service`, connecting, sending and reading all within `deadline`.
async fn reply<S: Service>(service: &S, op: &str, deadline: Instant) -> Reply {
    let progress = Progress::default();
    let came = timeout_at(deadline, service.ask(op, &progress)).await;
    let (sent, whole) = (progress.sent.load(Ordering::SeqCst), progress.answered.load(Ordering::SeqCst));
    match came {
        Ok(Ok(answer)) if whole => Reply::Answer(answer),
        Ok(Err(error)) if whole && ending(&error).is_some() => Reply::Ending(error.message),
        Ok(Err(error)) if whole => Reply::Refused(error),
        Ok(Err(error)) if !sent => Reply::Unsent(Some(error.message)),
        Err(_) if !sent => Reply::Unsent(None),
        _ => Reply::Lost,
    }
}

/// Start the service: look whether one answers, and if none does, `launch` one and wait for an answer. All
/// of it within [`START_LIMIT`].
pub(super) async fn start<S: Service, L: Launched>(
    service: &S,
    launch: impl FnOnce() -> Result<L, String>,
) -> Start {
    let deadline = Instant::now() + START_LIMIT;
    match reply(service, OP_STATUS, deadline).await {
        Reply::Answer(status) => return Start::Already { pid: pid_of(&status) },
        // The whole time went into the first request: there is none left to start and hear a service in.
        _ if Instant::now() >= deadline => return Start::Silent,
        _ => {}
    }
    let mut child = match launch() {
        Ok(child) => child,
        Err(why) => return Start::Cannot(why),
    };
    // How the started process ended, when it ended well: a second service for the folder does. Whether a
    // service is behind the lock it left to is known only once something answers.
    let mut left: Option<String> = None;
    loop {
        if let Reply::Answer(status) = reply(service, OP_STATUS, deadline).await {
            let pid = pid_of(&status);
            return if pid == Some(u64::from(child.number())) {
                Start::Started { number: child.number() }
            } else {
                Start::Already { pid }
            };
        }
        match &left {
            Some(how) if service.lock() != Lock::Held => return Start::Ended(how.clone()),
            Some(_) => {}
            None => match child.ended() {
                Err(why) => return Start::Cannot(why),
                Ok(Some((true, how))) => left = Some(how),
                Ok(Some((false, how))) => return Start::Ended(how),
                Ok(None) => {}
            },
        }
        if Instant::now() >= deadline {
            return match left {
                Some(_) => Start::Held,
                None => Start::Waiting { number: child.number() },
            };
        }
        sleep(LOOK_EVERY).await;
    }
}

/// Stop the service that answers: ask it, and look until it is gone. All of it within [`STOP_LIMIT`].
pub(super) async fn stop<S: Service>(service: &S) -> Stop {
    let deadline = Instant::now() + STOP_LIMIT;
    let lost = match reply(service, OP_STOP, deadline).await {
        Reply::Answer(_) => false,
        Reply::Lost => true,
        Reply::Refused(error) if error.code == ErrorCode::InvalidInput => return Stop::TakesNone,
        Reply::Refused(error) => return Stop::NotAsked(Some(error.message)),
        Reply::Ending(why) => return Stop::NotAsked(Some(why)),
        Reply::Unsent(why) => {
            return if service.lock() == Lock::Free { Stop::Nothing } else { Stop::NotAsked(why) };
        }
    };
    // Gone is both: the lock is free and nothing answers on the channel.
    loop {
        let lock = service.lock();
        let mut answers = false;
        if lock == Lock::Free {
            match reply(service, OP_STATUS, deadline).await {
                Reply::Unsent(Some(_)) => return Stop::Gone { lost },
                Reply::Answer(_) | Reply::Ending(_) | Reply::Refused(_) => answers = true,
                Reply::Lost | Reply::Unsent(None) => {}
            }
        }
        if Instant::now() >= deadline {
            return Stop::StillThere { lost, lock, answers };
        }
        sleep(LOOK_EVERY).await;
    }
}

/// What `--detach` says of `came`: a success, or a failure. `log` is the service log, `lines` what the
/// started process added to it.
pub(super) fn start_said(
    came: &Start,
    lang: Lang,
    log: &Path,
    lines: impl FnOnce() -> String,
) -> Result<String, String> {
    let (log, seconds) = (log.display(), START_LIMIT.as_secs());
    let both = |en: String, ko: String| lang.pick(&en, &ko).to_string();
    match came {
        Start::Started { number } => Ok(both(
            format!(
                "The tenawa service runs without a window (pid {number}). Its log: {log}. `tenawa serve --stop` stops it."
            ),
            format!(
                "tenawa 서비스가 창 없이 돌고 있습니다(pid {number}). 기록: {log}. 멈추려면 `tenawa serve --stop`."
            ),
        )),
        Start::Already { pid } => {
            let number = pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default();
            Ok(both(
                format!("A tenawa service already runs for this data folder{number}. It is left running."),
                format!("이 자료 폴더의 tenawa 서비스가 이미 돌고 있습니다{number}. 그대로 둡니다."),
            ))
        }
        Start::Silent => Err(both(
            format!(
                "The service was not started: something took the request on the service's channel and sent no answer within {seconds} seconds. Nothing was started."
            ),
            format!(
                "서비스를 켜지 않았습니다: 서비스의 채널에서 무엇인가가 요청을 받고 {seconds}초 안에 답하지 않았습니다. 아무것도 켜지 않았습니다."
            ),
        )),
        Start::Waiting { number } => Err(both(
            format!(
                "The service (pid {number}) has not answered within {seconds} seconds. It was not ended and may still be starting; see {log}."
            ),
            format!(
                "서비스(pid {number})가 {seconds}초 안에 답하지 않았습니다. 끝내지 않았으며 아직 켜지는 중일 수 있습니다. {log} 를 보세요."
            ),
        )),
        Start::Held => Err(both(
            format!(
                "Something holds the service's lock and did not answer within {seconds} seconds. The process that was started ended and left it there; see {log}."
            ),
            format!(
                "무엇인가가 서비스의 잠금을 쥐고 있고 {seconds}초 안에 답하지 않았습니다. 새로 켠 프로세스는 그것을 그대로 두고 끝났습니다. {log} 를 보세요."
            ),
        )),
        Start::Ended(how) => {
            let lines = lines();
            Err(both(
                format!("The service did not start: it ended ({how}). Its log says:\n{lines}"),
                format!("서비스가 켜지지 않고 끝났습니다({how}). 기록에 남은 것:\n{lines}"),
            ))
        }
        Start::Cannot(why) => Err(both(
            format!("The service was not started: {why}"),
            format!("서비스를 켜지 못했습니다: {why}"),
        )),
    }
}

/// What `--stop` says of `came`: a success, or a failure.
pub(super) fn stop_said(came: &Stop, lang: Lang) -> Result<String, String> {
    let seconds = STOP_LIMIT.as_secs();
    let both = |en: &str, ko: &str| lang.pick(en, ko).to_string();
    match came {
        Stop::Gone { lost: false } => Ok(both(
            "The tenawa service was told to stop and has let go of its data folder. The engine and its sessions were not touched.",
            "tenawa 서비스에 멈추라고 했고 서비스가 자료 폴더를 놓았습니다. 엔진과 그 세션은 건드리지 않았습니다.",
        )),
        Stop::Gone { lost: true } => Ok(both(
            "The tenawa service was asked to stop and its answer did not arrive. It is gone now: it let go of its data folder and its channel does not answer.",
            "tenawa 서비스에 멈추라고 요청했고 답은 오지 않았습니다. 지금은 없습니다: 자료 폴더를 놓았고 채널도 답하지 않습니다.",
        )),
        Stop::StillThere { lost, lock, answers } => {
            let asked = if *lost {
                both(
                    "The tenawa service was asked to stop and its answer did not arrive.",
                    "tenawa 서비스에 멈추라고 요청했고 답은 오지 않았습니다.",
                )
            } else {
                both("The tenawa service was told to stop.", "tenawa 서비스에 멈추라고 했습니다.")
            };
            let seen = if *lock == Lock::Held {
                both("it still holds the data folder", "자료 폴더를 아직 쥐고 있습니다")
            } else if *answers {
                both("something still answers on its channel", "채널에서 아직 답이 옵니다")
            } else {
                both("it could not be seen whether it is gone", "없어졌는지 볼 수 없었습니다")
            };
            Err(both(
                &format!("{asked} After {seconds} seconds {seen}."),
                &format!("{asked} {seconds}초가 지난 지금 {seen}."),
            ))
        }
        Stop::TakesNone => Err(both(
            "The tenawa service that runs takes no stop request: only one started with `tenawa serve --detach` does. Stop it with Ctrl+C in the window it runs in.",
            "지금 도는 tenawa 서비스는 멈춤 요청을 받지 않습니다. `tenawa serve --detach` 로 켠 것만 받습니다. 그 서비스가 도는 창에서 Ctrl+C 로 멈추세요.",
        )),
        Stop::Nothing => Ok(both(
            "No tenawa service runs for this data folder. There was nothing to stop.",
            "이 자료 폴더의 tenawa 서비스는 돌고 있지 않습니다. 멈출 것이 없습니다.",
        )),
        Stop::NotAsked(Some(why)) => Err(both(
            &format!("Nothing was told to stop. {why}"),
            &format!("아무것도 멈추지 않았습니다. {why}"),
        )),
        Stop::NotAsked(None) => Err(both(
            &format!(
                "Nothing was told to stop: the service did not take the request within {seconds} seconds."
            ),
            &format!("아무것도 멈추지 않았습니다: 서비스가 {seconds}초 안에 요청을 받지 않았습니다."),
        )),
    }
}

#[cfg(test)]
#[path = "background_wait_tests.rs"]
mod tests;
