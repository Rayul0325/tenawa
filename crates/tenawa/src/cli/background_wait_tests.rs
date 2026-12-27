//! The waits of `serve --detach` and `serve --stop`, with a stand-in for the service and tokio's paused clock:
//! a limit passes at once, and a wait that has no limit fails the test instead of hanging it.

use super::*;
#[cfg(unix)]
use crate::channel::{Client, answer_line};
use crate::channel::{Ending, Progress, refusal};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
#[cfg(unix)]
use std::path::PathBuf;

/// What the stand-in does with one request.
#[derive(Debug, Clone, Copy)]
enum Says {
    /// The connection is taken and nothing is ever answered.
    Silent,
    /// An answer of the status request (the pid), or of the stop request.
    Answers(u64),
    /// The connection is taken and closed before an answer.
    Closes,
    /// No connection: nothing listens.
    Absent,
    /// The service has no such operation.
    NoSuchOperation,
    /// The service refuses in words: it is stopping and did not run the request.
    Stopping,
    /// The service answers, whole, that the operation failed.
    Fails,
    /// Something comes back that is no whole answer, and the client makes an error of it.
    Unreadable,
    /// Nothing listens, and the client says so after this many seconds.
    AbsentAfter(u64),
}

/// The stand-in: for each operation a list of what it does, the last of which it goes on doing.
struct StandIn {
    status: RefCell<VecDeque<Says>>,
    stop: RefCell<VecDeque<Says>>,
    locks: RefCell<VecDeque<Lock>>,
    stops_asked: Cell<u32>,
}

fn next<T: Clone>(list: &RefCell<VecDeque<T>>) -> T {
    let mut list = list.borrow_mut();
    if list.len() > 1 { list.pop_front().unwrap() } else { list.front().unwrap().clone() }
}

fn stand_in(status: &[Says], stop: &[Says], locks: &[Lock]) -> StandIn {
    StandIn {
        status: RefCell::new(status.iter().copied().collect()),
        stop: RefCell::new(stop.iter().copied().collect()),
        locks: RefCell::new(locks.iter().copied().collect()),
        stops_asked: Cell::new(0),
    }
}

impl Service for StandIn {
    async fn ask(&self, op: &str, progress: &Progress) -> ToolResult {
        let says = if op == OP_STOP {
            self.stops_asked.set(self.stops_asked.get() + 1);
            next(&self.stop)
        } else {
            next(&self.status)
        };
        progress.sent.store(!matches!(says, Says::Absent | Says::AbsentAfter(_)), Ordering::SeqCst);
        let whole = matches!(says, Says::Answers(_) | Says::NoSuchOperation | Says::Stopping | Says::Fails);
        progress.answered.store(whole, Ordering::SeqCst);
        match says {
            Says::Silent => std::future::pending().await,
            Says::Answers(pid) => Ok(json!({"pid": pid})),
            Says::Closes => Err(ToolError::new(ErrorCode::ServerUnreachable, "went away")),
            Says::Absent => Err(ToolError::new(ErrorCode::ServerUnreachable, "not running")),
            Says::NoSuchOperation => Err(ToolError::new(ErrorCode::InvalidInput, "no operation")),
            Says::Stopping => Err(refusal(Ending::Stopping)),
            Says::Fails => Err(ToolError::new(ErrorCode::Internal, "it could not")),
            Says::Unreadable => Err(ToolError::new(ErrorCode::Internal, "unreadable")),
            Says::AbsentAfter(seconds) => {
                tokio::time::sleep(Duration::from_secs(seconds)).await;
                Err(ToolError::new(ErrorCode::ServerUnreachable, "not running"))
            }
        }
    }

    fn lock(&self) -> Lock {
        next(&self.locks)
    }
}

/// A started process with the number 7: it goes on, or has ended.
struct Child(Option<(bool, &'static str)>);

impl Launched for Child {
    fn number(&self) -> u32 {
        7
    }
    fn ended(&mut self) -> Result<Option<(bool, String)>, String> {
        Ok(self.0.map(|(well, how)| (well, how.to_string())))
    }
}

fn goes_on() -> Result<Child, String> {
    Ok(Child(None))
}

/// What the work came to, or the failure of a wait that has no limit.
async fn within_ten_minutes<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(600), work).await.expect("a wait here has no limit")
}

/// The seconds of the test's clock that `work` took.
async fn timed<T>(work: impl Future<Output = T>) -> (T, u64) {
    let began = Instant::now();
    let came = within_ten_minutes(work).await;
    (came, began.elapsed().as_secs())
}

// ---- --stop

#[tokio::test(start_paused = true)]
async fn stop_of_a_silent_service_ends_at_its_limit() {
    let service = stand_in(&[Says::Silent], &[Says::Silent], &[Lock::Held]);
    let (came, seconds) = timed(stop(&service)).await;
    assert_eq!(came, Stop::StillThere { lost: true, lock: Lock::Held, answers: false });
    assert_eq!(seconds, 30);
}

#[tokio::test(start_paused = true)]
async fn a_lost_answer_of_a_service_that_is_gone_is_said_as_asked_and_gone() {
    let service = stand_in(&[Says::Absent], &[Says::Closes], &[Lock::Held, Lock::Held, Lock::Free]);
    let came = within_ten_minutes(stop(&service)).await;
    assert_eq!(came, Stop::Gone { lost: true });
    assert_eq!(service.stops_asked.get(), 1, "the request is not sent a second time");
}

#[tokio::test(start_paused = true)]
async fn a_lost_answer_of_a_service_that_stays_is_said_as_asked_and_still_there() {
    let service = stand_in(&[Says::Answers(7)], &[Says::Closes], &[Lock::Held]);
    let came = within_ten_minutes(stop(&service)).await;
    assert_eq!(came, Stop::StillThere { lost: true, lock: Lock::Held, answers: false });
}

#[test]
fn what_is_said_of_a_lost_answer_does_not_say_that_nothing_was_told() {
    let came = [Stop::Gone { lost: true }, Stop::StillThere { lost: true, lock: Lock::Held, answers: false }];
    for came in came {
        let english = stop_said(&came, Lang::En).unwrap_or_else(|said| said);
        assert!(english.contains("was asked to stop and its answer did not arrive"), "{english}");
        assert!(!english.contains("Nothing was told"), "{english}");
        let korean = stop_said(&came, Lang::Ko).unwrap_or_else(|said| said);
        assert!(korean.contains("멈추라고 요청했고 답은 오지 않았습니다"), "{korean}");
        assert!(!korean.contains("아무것도 멈추지 않았습니다"), "{korean}");
    }
    // Success when it is gone, failure when it is not.
    assert!(stop_said(&Stop::Gone { lost: true }, Lang::En).is_ok());
    let stays = Stop::StillThere { lost: true, lock: Lock::Held, answers: false };
    assert!(stop_said(&stays, Lang::En).is_err());
}

#[tokio::test(start_paused = true)]
async fn an_answered_stop_waits_until_the_lock_is_free_and_the_channel_does_not_answer() {
    let service = stand_in(&[Says::Absent], &[Says::Answers(7)], &[Lock::Held, Lock::Free]);
    assert_eq!(within_ten_minutes(stop(&service)).await, Stop::Gone { lost: false });
    // The lock is free and something still answers: that is not gone.
    let service = stand_in(&[Says::Answers(7)], &[Says::Answers(7)], &[Lock::Free]);
    assert_eq!(
        within_ten_minutes(stop(&service)).await,
        Stop::StillThere { lost: false, lock: Lock::Free, answers: true }
    );
}

#[tokio::test(start_paused = true)]
async fn stop_says_nothing_to_stop_takes_no_request_and_did_not_ask_apart() {
    let service = stand_in(&[Says::Absent], &[Says::Absent], &[Lock::Free]);
    assert_eq!(within_ten_minutes(stop(&service)).await, Stop::Nothing);
    let service = stand_in(&[Says::Answers(7)], &[Says::NoSuchOperation], &[Lock::Held]);
    assert_eq!(within_ten_minutes(stop(&service)).await, Stop::TakesNone);
    let service = stand_in(&[Says::Absent], &[Says::Absent], &[Lock::Held]);
    assert_eq!(within_ten_minutes(stop(&service)).await, Stop::NotAsked(Some("not running".to_string())));
}

#[tokio::test(start_paused = true)]
async fn a_refusal_in_words_is_not_a_lost_answer_and_the_one_who_refuses_is_still_there() {
    // The stop request was refused in words: it was not run, and that is what is said.
    let service = stand_in(&[Says::Absent], &[Says::Stopping], &[Lock::Held]);
    let came = within_ten_minutes(stop(&service)).await;
    assert!(matches!(came, Stop::NotAsked(Some(_))), "{came:?}");
    // After an answered stop, a service that still refuses is not gone, and one that closes without a word is
    // not seen to be gone.
    let service = stand_in(&[Says::Stopping], &[Says::Answers(7)], &[Lock::Free]);
    assert_eq!(
        within_ten_minutes(stop(&service)).await,
        Stop::StillThere { lost: false, lock: Lock::Free, answers: true }
    );
    let service = stand_in(&[Says::Closes], &[Says::Answers(7)], &[Lock::Free]);
    assert_eq!(
        within_ten_minutes(stop(&service)).await,
        Stop::StillThere { lost: false, lock: Lock::Free, answers: false }
    );
}

#[tokio::test(start_paused = true)]
async fn after_the_send_only_a_whole_answer_leads_to_not_asked() {
    // What is no whole answer: asked, and then what is seen.
    let service = stand_in(&[Says::Absent], &[Says::Unreadable], &[Lock::Free]);
    assert_eq!(within_ten_minutes(stop(&service)).await, Stop::Gone { lost: true });
    // A whole answer that says the operation failed: not asked, and not taken for a service without it.
    let service = stand_in(&[Says::Absent], &[Says::Fails], &[Lock::Held]);
    assert_eq!(within_ten_minutes(stop(&service)).await, Stop::NotAsked(Some("it could not".to_string())));
}

#[tokio::test(start_paused = true)]
async fn a_free_channel_with_a_held_lock_is_not_gone() {
    let service = stand_in(&[Says::Absent], &[Says::Answers(7)], &[Lock::Held]);
    assert_eq!(
        within_ten_minutes(stop(&service)).await,
        Stop::StillThere { lost: false, lock: Lock::Held, answers: false }
    );
}

#[test]
fn what_was_seen_is_what_is_said_of_a_service_that_is_still_there() {
    let said = |lost, lock, answers| {
        stop_said(&Stop::StillThere { lost, lock, answers }, Lang::En).expect_err("it is still there")
    };
    let told = said(false, Lock::Held, false);
    assert!(told.contains("was told to stop") && !told.contains("did not arrive"), "{told}");
    assert!(told.contains("it still holds the data folder"), "{told}");
    let answers = said(false, Lock::Free, true);
    assert!(answers.contains("something still answers on its channel"), "{answers}");
    let unseen = said(false, Lock::Unknown, false);
    assert!(unseen.contains("could not be seen whether it is gone"), "{unseen}");
}

// ---- --detach

#[tokio::test(start_paused = true)]
async fn one_deadline_covers_the_first_look_and_what_follows_the_launch() {
    let service = stand_in(&[Says::AbsentAfter(40), Says::Silent], &[Says::Absent], &[Lock::Held]);
    let (came, seconds) = timed(start(&service, goes_on)).await;
    assert_eq!((came, seconds), (Start::Waiting { number: 7 }, 60));
}

#[tokio::test(start_paused = true)]
async fn the_lock_is_looked_at_again_after_the_started_process_ended() {
    // Held when it ended, free a moment later, and nothing ever answered: there is no service.
    let service = stand_in(&[Says::Absent], &[Says::Absent], &[Lock::Held, Lock::Free]);
    let came = within_ten_minutes(start(&service, || Ok(Child(Some((true, "exit code: 0")))))).await;
    assert_eq!(came, Start::Ended("exit code: 0".to_string()));
}

#[tokio::test(start_paused = true)]
async fn detach_beside_a_silent_service_ends_at_its_limit_and_starts_nothing() {
    let service = stand_in(&[Says::Silent], &[Says::Absent], &[Lock::Held]);
    let launched = Cell::new(false);
    let (came, seconds) = timed(start(&service, || {
        launched.set(true);
        goes_on()
    }))
    .await;
    assert_eq!((came, launched.get(), seconds), (Start::Silent, false, 60));
}

#[tokio::test(start_paused = true)]
async fn detach_whose_service_falls_silent_ends_and_says_it_was_not_ended() {
    let service = stand_in(&[Says::Absent, Says::Silent], &[Says::Absent], &[Lock::Held]);
    assert_eq!(within_ten_minutes(start(&service, goes_on)).await, Start::Waiting { number: 7 });
    let service = stand_in(&[Says::Absent], &[Says::Absent], &[Lock::Free]);
    assert_eq!(within_ten_minutes(start(&service, goes_on)).await, Start::Waiting { number: 7 });
}

#[tokio::test(start_paused = true)]
async fn a_held_lock_with_no_answer_is_no_service_that_runs() {
    let service = stand_in(&[Says::Absent], &[Says::Absent], &[Lock::Held]);
    let came = within_ten_minutes(start(&service, || Ok(Child(Some((true, "exit code: 0")))))).await;
    assert_eq!(came, Start::Held);
    let said = start_said(&came, Lang::En, Path::new("service.log"), String::new);
    let said = said.expect_err("a held lock that answers nothing is not a success");
    assert!(said.contains("holds the service's lock and did not answer"), "{said}");
    assert!(!said.contains("already runs"), "{said}");
}

#[tokio::test(start_paused = true)]
async fn a_holder_of_the_lock_that_answers_after_a_while_is_a_service_that_already_runs() {
    let service = stand_in(&[Says::Absent, Says::Absent, Says::Answers(9)], &[Says::Absent], &[Lock::Held]);
    let came = within_ten_minutes(start(&service, || Ok(Child(Some((true, "exit code: 0")))))).await;
    assert_eq!(came, Start::Already { pid: Some(9) });
}

#[tokio::test(start_paused = true)]
async fn the_number_of_the_answer_says_whether_the_started_process_answers() {
    let service = stand_in(&[Says::Absent, Says::Answers(7)], &[Says::Absent], &[Lock::Held]);
    assert_eq!(within_ten_minutes(start(&service, goes_on)).await, Start::Started { number: 7 });
    let service = stand_in(&[Says::Absent, Says::Answers(8)], &[Says::Absent], &[Lock::Held]);
    assert_eq!(within_ten_minutes(start(&service, goes_on)).await, Start::Already { pid: Some(8) });
}

#[tokio::test(start_paused = true)]
async fn a_process_that_ends_without_a_service_did_not_start_one() {
    for (child, locks) in [((false, "exit code: 1"), Lock::Held), ((true, "exit code: 0"), Lock::Free)] {
        let service = stand_in(&[Says::Absent], &[Says::Absent], &[locks]);
        let came = within_ten_minutes(start(&service, || Ok(Child(Some(child))))).await;
        assert_eq!(came, Start::Ended(child.1.to_string()));
    }
}

// ---- the lock and the client

#[test]
fn the_lock_of_a_data_folder_is_asked_without_making_anything() {
    let folder = std::env::temp_dir().join(format!("tenawa-lock-of-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    assert_eq!(lock_of(&folder), Lock::Free);
    assert!(!folder.exists());
    std::fs::create_dir_all(&folder).unwrap();
    let holder = File::create(folder.join(LOCK_FILE)).unwrap();
    holder.try_lock().unwrap();
    assert_eq!(lock_of(&folder), Lock::Held);
    drop(holder);
    assert_eq!(lock_of(&folder), Lock::Free);
    // A lock file that cannot be opened for another reason than that it is not there.
    std::fs::remove_file(folder.join(LOCK_FILE)).unwrap();
    std::fs::create_dir(folder.join(LOCK_FILE)).unwrap();
    assert_eq!(lock_of(&folder), Lock::Unknown);
    let _ = std::fs::remove_dir_all(&folder);
}

/// The real client over a socket: what it says of a request that it is made to give up.
#[cfg(unix)]
#[tokio::test]
async fn the_client_says_whether_a_request_may_have_reached_a_service() {
    let folder = std::env::temp_dir().join(format!("tnw-sent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let asked = async |path: PathBuf| {
        let progress = Progress::default();
        progress.sent.store(true, Ordering::SeqCst);
        let client = Client::at(path);
        let answered = tokio::time::timeout(
            Duration::from_millis(500),
            client.request_telling(OP_STATUS, json!({}), &progress),
        )
        .await;
        (answered.map(|answer| answer.map_err(|error| error.code)), progress.sent.load(Ordering::SeqCst))
    };

    // Nothing listens: not sent.
    let (answered, sent) = asked(folder.join("none")).await;
    assert!(matches!(answered, Ok(Err(ErrorCode::ServerUnreachable))), "{answered:?}");
    assert!(!sent);

    // Taken and never answered: given up by the caller, and it was sent.
    let silent = tokio::net::UnixListener::bind(folder.join("silent")).unwrap();
    let held = tokio::spawn(async move {
        let taken = silent.accept().await;
        std::future::pending::<()>().await;
        drop(taken);
    });
    let (answered, sent) = asked(folder.join("silent")).await;
    assert!(answered.is_err(), "{answered:?}");
    assert!(sent);
    held.abort();

    // Taken and closed: an error, and it was sent.
    let closing = tokio::net::UnixListener::bind(folder.join("closing")).unwrap();
    let held = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let (mut taken, _) = closing.accept().await.unwrap();
        let _ = taken.read(&mut [0u8; 64]).await;
    });
    let (answered, sent) = asked(folder.join("closing")).await;
    assert!(matches!(answered, Ok(Err(ErrorCode::ServerUnreachable))), "{answered:?}");
    assert!(sent);
    held.await.unwrap();
    let _ = std::fs::remove_dir_all(&folder);
}

/// A request that was refused because the service starts over did not run: a caller that gives the call up
/// while the client waits to ask again has sent nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_request_refused_for_a_restart_counts_as_not_sent_while_the_client_waits() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let folder = std::env::temp_dir().join(format!("tnw-again-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let listener = tokio::net::UnixListener::bind(folder.join("s")).unwrap();
    let refusing = tokio::spawn(async move {
        let (mut taken, _) = listener.accept().await.unwrap();
        let _ = taken.read(&mut [0u8; 64]).await;
        let line = format!("{}\n", answer_line(Err(refusal(Ending::StartingOver))));
        taken.write_all(line.as_bytes()).await.unwrap();
    });
    let progress = Progress::default();
    let client = Client::at(folder.join("s")).waiting(Duration::from_secs(600));
    let answered = tokio::time::timeout(
        Duration::from_millis(500),
        client.request_telling(OP_STATUS, json!({}), &progress),
    )
    .await;
    assert!(answered.is_err(), "{answered:?}");
    assert!(!progress.sent.load(Ordering::SeqCst));
    refusing.await.unwrap();
    let _ = std::fs::remove_dir_all(&folder);
}

/// What the stand-in on a socket does after it has read the request.
#[cfg(unix)]
#[derive(Debug, Clone, Copy)]
enum Then {
    /// It writes these bytes and closes.
    Writes(&'static str),
    /// It says nothing and keeps the connection; the test lets the limit pass.
    SaysNothing,
}

/// The stop of a service on a socket that answers the one request with `then` and is gone: the lock is free and
/// nothing listens any more, so what is left to tell is what the answer was taken for.
#[cfg(unix)]
async fn stop_of_a_service_that(name: &str, then: Then) -> Stop {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    struct OnASocket(PathBuf);
    impl Service for OnASocket {
        async fn ask(&self, op: &str, progress: &Progress) -> ToolResult {
            Client::at(self.0.clone()).request_telling(op, json!({}), progress).await
        }
        fn lock(&self) -> Lock {
            Lock::Free
        }
    }
    let folder = std::env::temp_dir().join(format!("tnw-end-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("s");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let (heard, hears) = tokio::sync::oneshot::channel();
    let socket = path.clone();
    let server = tokio::spawn(async move {
        let (taken, _) = listener.accept().await.unwrap();
        // Nothing listens from here on.
        drop(listener);
        std::fs::remove_file(socket).unwrap();
        let mut taken = BufReader::new(taken);
        let mut request = String::new();
        taken.read_line(&mut request).await.unwrap();
        match then {
            Then::Writes(bytes) => taken.get_mut().write_all(bytes.as_bytes()).await.unwrap(),
            Then::SaysNothing => {
                heard.send(()).unwrap();
                std::future::pending::<()>().await;
            }
        }
    });
    let service = OnASocket(path);
    let came = if matches!(then, Then::SaysNothing) {
        // The request is at the other end: the clock is stopped and moved past the limit.
        let late = async {
            hears.await.unwrap();
            tokio::time::pause();
            tokio::time::advance(STOP_LIMIT + Duration::from_secs(1)).await;
        };
        // The outer limit is set before the clock stops: a stop that has no limit of its own leaves the clock
        // nothing else to run to, so it runs to this one.
        let both = async { tokio::join!(stop(&service), late).0 };
        let came = within_ten_minutes(both).await;
        tokio::time::resume();
        came
    } else {
        tokio::time::timeout(Duration::from_secs(20), stop(&service)).await.expect("no end")
    };
    server.abort();
    let _ = std::fs::remove_dir_all(&folder);
    came
}

/// Every way in which a request that was sent can end, through the real client. Only an answer that was read
/// whole and says so leads to "not asked"; everything else is "asked, its answer did not arrive".
#[cfg(unix)]
#[tokio::test]
async fn every_ending_of_a_sent_stop_request() {
    use Then::{SaysNothing, Writes};
    const TOLD: &str = "{\"ok\":true,\"result\":{}}\n";
    const NO_SUCH: &str = "{\"ok\":false,\"error\":{\"error\":\"invalid_input\",\"message\":\"no such\"}}\n";
    const FAILED: &str = "{\"ok\":false,\"error\":{\"error\":\"internal\",\"message\":\"it could not\"}}\n";
    let lost = Stop::Gone { lost: true };
    let endings: [(&str, Then, Stop); 12] = [
        ("closed", Writes(""), lost.clone()),
        ("cut", Writes("{\"ok\":true,\"resu"), lost.clone()),
        ("cut-error", Writes("{\"ok\":false,\"error\":{\"error\":\"invalid_in"), lost.clone()),
        // A whole text without its line break is not a whole line.
        ("no-break", Writes(NO_SUCH.trim_ascii_end()), lost.clone()),
        ("unreadable", Writes("nonsense\n"), lost.clone()),
        ("no-verdict", Writes("{}\n"), lost.clone()),
        ("no-result", Writes("{\"ok\":true}\n"), lost.clone()),
        ("no-error", Writes("{\"ok\":false}\n"), lost.clone()),
        ("late", SaysNothing, lost.clone()),
        ("told", Writes(TOLD), Stop::Gone { lost: false }),
        ("takes-none", Writes(NO_SUCH), Stop::TakesNone),
        ("failed", Writes(FAILED), Stop::NotAsked(Some("it could not".to_string()))),
    ];
    let mut wrong = Vec::new();
    for (name, then, expected) in endings {
        let came = stop_of_a_service_that(name, then).await;
        if came != expected {
            wrong.push(format!("{name}: {came:?}, not {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
