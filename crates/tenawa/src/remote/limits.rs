//! The bounds on what anyone who reaches the entrance can do without a
//! token. A flood must not grow memory or files without limit, and must not
//! take away the person's own waiting request.
//!
//! | What | Bound |
//! |---|---|
//! | Connections open at once | [`MAX_CONNECTIONS`] |
//! | One connection | [`CONNECTION_LIFE`], then the answer under way gets [`ANSWER_AFTER_LIFE`] more, then it is dropped |
//! | Request line and headers | [`MAX_HEAD_BYTES`], within [`HEAD_TIME`] |
//! | A request body | within [`BODY_TIME`] |
//! | Body of an app registration | [`MAX_REGISTER_BYTES`] |
//! | Body of a token request | [`MAX_TOKEN_BYTES`] |
//! | Body of an MCP request (a token is needed first) | [`MAX_MCP_BYTES`] |
//! | Registered apps | [`MAX_CLIENTS`]; the oldest without a login makes room |
//! | Registrations of apps that are new here | [`REGISTRATIONS_PER_HOUR`] an hour |
//! | Registrations that repeat a registered app (its name, its addresses) | [`REPEAT_REGISTRATIONS_PER_HOUR`] an hour, of all apps together |
//! | One app's addresses to return to | [`MAX_REDIRECTS`], each [`MAX_ADDRESS_CHARS`] characters |
//! | A name shown to a person | [`MAX_NAME_CHARS`] characters |
//! | Requests waiting for approval | [`MAX_WAITING`], of one app [`MAX_WAITING_PER_APP`] |
//! | Handled requests remembered | [`MAX_HANDLED`] |
//! | Token requests of one registered app | [`TOKEN_TRIES_PER_MINUTE`] a minute |
//! | Token requests naming no registered app | [`UNKNOWN_TOKEN_TRIES_PER_MINUTE`] a minute, all together |
//! | Body of a message that asks to join | [`MAX_JOIN_BYTES`] |
//! | Requests to join | [`JOIN_ASKS_PER_MINUTE`] a minute, [`MAX_WAITING_PER_APP`] waiting at once, all together |
//! | Body of a joined computer's message (its key is checked first) | `tenawa_link::MAX_PACKET_BYTES` |
//! | A file link (its address is its own key) lives | [`FILE_LINK_LIFE_S`] seconds, once |
//! | File links alive at once (waiting, or being used) | [`MAX_FILE_LINKS`] |
//! | A file that a link may send | [`MAX_FILE_BYTES`] |
//! | One transfer of a file | [`TRANSFER_TIME`] at most, from the moment its link is taken, whether or not anybody reads the answer |
//! | A transfer under way is asked whether it may go on (its link is kept, its session is not out of sight, its connection is still admitted) | every [`WATCH_EVERY`] |
//! | Transfers at once, of all file links together | [`MAX_TRANSFERS`] (a further one is answered 503) |
//! | Requests to `/file` with an address that opens nothing | [`WRONG_TICKETS_PER_MINUTE`] a minute, all together; an address that works is not counted |
//! | A file that an upload link receives | [`MAX_FILE_BYTES`]: declared above it, 413 before anything is written; passing it while it comes, 413 and nothing is kept. Its time is not [`BODY_TIME`]: it is the transfer's own [`TRANSFER_TIME`], and its body is read piece by piece, not collected |
//! | The record of an upload link (its result, for `status`) | kept [`RESULT_KEPT_S`] seconds after its end (the end of its transfer, or of its time when unused); records kept only for their result: [`MAX_RESULTS`] at most, the oldest forgotten first, and they do not count toward [`MAX_FILE_LINKS`] |
//! | The name a received file is saved under | the name sent, cleaned, at most [`MAX_UPLOAD_NAME_CHARS`] characters and [`MAX_UPLOAD_NAME_BYTES`] bytes; of one name saved in one second at most [`MAX_SAME_NAME`] |
//!
//! When the waiting list is full a new request is refused, and so is a
//! request of an app that already has its share waiting (the requests to
//! join share one place in this). A request that waits is never pushed out
//! or replaced: it ends by its approval, its denial or its own expiry.
//!
//! The two hours of registrations are fixed windows, and a fixed window
//! lets twice its bound through around its end. Both bounds together are
//! therefore kept so small that such a burst cannot push an app that has
//! just registered, and waits for its approval, out of the list of
//! registered apps while at most nine of them have logins (the test
//! `the_stated_bounds` holds the numbers to that).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};

/// How many connections the entrance serves at once.
pub const MAX_CONNECTIONS: usize = 64;
/// How long one connection is kept at most, however busy it is.
pub const CONNECTION_LIFE: Duration = Duration::from_secs(600);
/// How much longer the answer a connection is giving gets when the
/// connection's life is over, before the connection is dropped, whoever
/// reads it. It is at least the longest a tool call's answer can take through
/// the entrance (the time for its body to come, and the longest call) and at
/// least [`TRANSFER_TIME`]: a call or a transfer that is within its own
/// bounds is never cut by it (the test `the_stated_bounds` holds it to both).
pub const ANSWER_AFTER_LIFE: Duration = Duration::from_secs(480);
/// The longest request line and headers together, in bytes.
pub const MAX_HEAD_BYTES: usize = 16 * 1024;
/// How long a client has to send its request line and headers.
pub const HEAD_TIME: Duration = Duration::from_secs(10);
/// How long a client has to send its request body.
pub const BODY_TIME: Duration = Duration::from_secs(15);
/// The longest body of an app registration, in bytes.
pub const MAX_REGISTER_BYTES: usize = 16 * 1024;
/// The longest body of a token request, in bytes.
pub const MAX_TOKEN_BYTES: usize = 8 * 1024;
/// The longest body of an MCP request, in bytes.
pub const MAX_MCP_BYTES: usize = 1024 * 1024;
/// The longest bearer token that is looked at, in characters.
pub const MAX_BEARER_CHARS: usize = 256;

/// How long a file link lives, in seconds.
pub const FILE_LINK_LIFE_S: i64 = 600;
/// How many file links may be alive at once: waiting, or being used.
pub const MAX_FILE_LINKS: usize = 16;
/// The largest file a link sends, in bytes (64 MiB).
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// How long one transfer of a file may take.
pub const TRANSFER_TIME: Duration = Duration::from_secs(300);
/// How often a transfer under way is asked whether it may go on: its link is
/// still kept (the connection that made it is not revoked or removed), its
/// session is not out of sight, and the connection that made it is still
/// admitted (it is in the store's list, and the settings do not close the
/// entrance). A transfer is cut at most this long after the answer became no.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);
// The watch of a transfer of a joined computer (`tenawa-link`, `far.rs`) is the same two seconds: they are
// two constants (two crates, and the link crate does not know this one), pinned to each other here.
const _: () = assert!(tenawa_link::WATCH_EVERY.as_nanos() == WATCH_EVERY.as_nanos());
/// How many transfers of files run at once. Together with the links alive at
/// once this keeps a flood of downloads from taking the places of the 64
/// connections that the login and the tools share.
pub const MAX_TRANSFERS: usize = 4;
/// How long the record of an upload link is kept after its end (the end of its
/// transfer, or of its time when nobody used it), in seconds, so that an app
/// can still ask `status` after the upload.
pub const RESULT_KEPT_S: i64 = 600;
/// How many records are kept only for their result (an upload link that is
/// over); the oldest is forgotten first. They do not count toward
/// [`MAX_FILE_LINKS`].
pub const MAX_RESULTS: usize = 64;
/// The longest name an upload is saved under, in characters (after the time
/// that its name begins with).
pub const MAX_UPLOAD_NAME_CHARS: usize = 120;
/// The longest name an upload is saved under, in bytes of UTF-8: a file name
/// is at most 255 bytes long, and the time and a number come before the name.
pub const MAX_UPLOAD_NAME_BYTES: usize = 200;
/// How many files of one name may be saved in one second: `<time>-<name>`,
/// `<time>-2-<name>`, ... up to this many, then the upload fails.
pub const MAX_SAME_NAME: usize = 20;
/// How many requests with an address that opens nothing are answered in a
/// minute, all together. The requests whose address works are not counted:
/// nobody can fill this bound to lock the person out of their own link.
pub const WRONG_TICKETS_PER_MINUTE: u32 = 60;

/// How many registered apps are kept.
pub const MAX_CLIENTS: usize = 50;
/// How many apps that are new here may register in an hour.
pub const REGISTRATIONS_PER_HOUR: u32 = 10;
/// How many registrations that repeat a registered app (the same name, the
/// same addresses to return to) are taken in an hour, of all apps together.
/// Counted apart from [`REGISTRATIONS_PER_HOUR`]: an app that is added or
/// reconnected again and again does not use up what a first app needs.
pub const REPEAT_REGISTRATIONS_PER_HOUR: u32 = 10;
/// How many addresses to return to one app may register.
pub const MAX_REDIRECTS: usize = 8;
/// The longest address an app may register or ask for, in characters.
pub const MAX_ADDRESS_CHARS: usize = 512;
/// The longest name shown to a person, in characters.
pub const MAX_NAME_CHARS: usize = 64;
/// The longest `state` an app may ask to get back, in bytes (a `state` is plain
/// ASCII in practice). A chat app sent one of 1110 characters on 2026-12-20,
/// and RFC 6749 sets no limit on it, so 1024 was too small and this is four
/// times that. What bounds what it costs: a request that waits holds its `state`
/// in memory, and at most [`MAX_WAITING`] requests wait and [`MAX_HANDLED`]
/// handled ones are remembered, so at most about 88 times this number of bytes
/// is held. A `state` of this length also fits the request line and headers
/// ([`MAX_HEAD_BYTES`]) when every character has to be percent-encoded (the
/// test `a_state_of_the_longest_size_goes_through_the_real_entrance_and_comes_back_unchanged`).
pub const MAX_STATE_CHARS: usize = 4096;

/// How many requests may wait for approval at once.
pub const MAX_WAITING: usize = 24;
/// How many of them may be one app's.
pub const MAX_WAITING_PER_APP: usize = 3;
/// How many handled requests are remembered (for "already handled").
pub const MAX_HANDLED: usize = 64;
/// How long a handled request is remembered, in seconds.
pub const HANDLED_MEMORY_S: i64 = 600;
/// How long the browser page has to collect an approved login, in seconds.
pub const COLLECT_S: i64 = 120;
/// How long an authorization code can be exchanged, in seconds.
pub const CODE_S: i64 = 60;
/// How long after a renewal the replaced refresh token is taken once more.
pub const RETRY_GRACE_S: i64 = 60;

/// A number of seconds from the settings as a time span, without ever
/// panicking: `TimeDelta::seconds` panics above `i64::MAX / 1000`, so a
/// number that does not fit is the longest span there is (every sum with it
/// is then taken with `checked_add_signed`). The settings refuse the
/// lifetimes of a login above ten years in the first place; this is what
/// holds when a number gets here some other way.
pub fn seconds(count: u64) -> TimeDelta {
    i64::try_from(count).ok().and_then(TimeDelta::try_seconds).unwrap_or(TimeDelta::MAX)
}

/// The longest body of a message that asks to join (no key yet), in bytes.
pub const MAX_JOIN_BYTES: usize = 4 * 1024;
/// How many requests to join may be opened in a minute, all together.
pub const JOIN_ASKS_PER_MINUTE: u32 = 6;

/// How many token requests one registered app may make in a minute.
pub const TOKEN_TRIES_PER_MINUTE: u32 = 30;
/// How many token requests that name no registered app are answered in a
/// minute, all together.
pub const UNKNOWN_TOKEN_TRIES_PER_MINUTE: u32 = 60;

/// A count of what happened since a window began.
#[derive(Debug, Clone, Copy)]
struct Window {
    began: DateTime<Utc>,
    count: u32,
}

/// Count one more in the window of `length` that holds `now`. `Err` with
/// the seconds until the window ends when `most` are already counted.
fn count(window: &mut Option<Window>, most: u32, length: TimeDelta, now: DateTime<Utc>) -> Result<(), u64> {
    let current = window.filter(|window| {
        let age = now.signed_duration_since(window.began);
        age >= TimeDelta::zero() && age < length
    });
    let mut current = current.unwrap_or(Window { began: now, count: 0 });
    if current.count >= most {
        let left = (current.began + length).signed_duration_since(now).num_seconds();
        return Err(u64::try_from(left).unwrap_or(0).max(1));
    }
    current.count += 1;
    *window = Some(current);
    Ok(())
}

/// The counters behind the rates above.
#[derive(Debug, Default)]
pub struct Limits {
    registrations: Mutex<Option<Window>>,
    repeat_registrations: Mutex<Option<Window>>,
    join_asks: Mutex<Option<Window>>,
    unknown_token_tries: Mutex<Option<Window>>,
    token_tries: Mutex<HashMap<String, Option<Window>>>,
    wrong_tickets: Mutex<Option<Window>>,
}

impl Limits {
    pub fn new() -> Limits {
        Limits::default()
    }

    /// One more registration of an app that is new here. `Err`: seconds
    /// until the next may come.
    pub fn registration(&self, now: DateTime<Utc>) -> Result<(), u64> {
        let mut window = self.registrations.lock().unwrap_or_else(PoisonError::into_inner);
        count(&mut window, REGISTRATIONS_PER_HOUR, TimeDelta::hours(1), now)
    }

    /// One more registration that repeats a registered app, counted in an
    /// hour of its own. `Err`: seconds until the next may come.
    pub fn repeat_registration(&self, now: DateTime<Utc>) -> Result<(), u64> {
        let mut window = self.repeat_registrations.lock().unwrap_or_else(PoisonError::into_inner);
        count(&mut window, REPEAT_REGISTRATIONS_PER_HOUR, TimeDelta::hours(1), now)
    }

    /// One more request to join. `Err`: seconds until the next may come.
    pub fn join_ask(&self, now: DateTime<Utc>) -> Result<(), u64> {
        let mut window = self.join_asks.lock().unwrap_or_else(PoisonError::into_inner);
        count(&mut window, JOIN_ASKS_PER_MINUTE, TimeDelta::minutes(1), now)
    }

    /// One more token request. `app` is the registered app it names, if it
    /// names one: each app is counted by itself, so that a flood of
    /// requests naming nobody cannot use up a real app's share.
    pub fn token_try(&self, app: Option<&str>, now: DateTime<Utc>) -> Result<(), u64> {
        let minute = TimeDelta::minutes(1);
        let Some(app) = app else {
            let mut window = self.unknown_token_tries.lock().unwrap_or_else(PoisonError::into_inner);
            return count(&mut window, UNKNOWN_TOKEN_TRIES_PER_MINUTE, minute, now);
        };
        let mut windows = self.token_tries.lock().unwrap_or_else(PoisonError::into_inner);
        // Apps come and go; their counters must not pile up.
        if windows.len() >= MAX_CLIENTS * 2 && !windows.contains_key(app) {
            windows.clear();
        }
        count(windows.entry(app.to_string()).or_default(), TOKEN_TRIES_PER_MINUTE, minute, now)
    }

    /// One more request to `/file` whose address opens nothing. `Err`:
    /// seconds until the next may come.
    pub fn wrong_ticket(&self, now: DateTime<Utc>) -> Result<(), u64> {
        let mut window = self.wrong_tickets.lock().unwrap_or_else(PoisonError::into_inner);
        count(&mut window, WRONG_TICKETS_PER_MINUTE, TimeDelta::minutes(1), now)
    }

    #[cfg(test)]
    fn counted_apps(&self) -> usize {
        self.token_tries.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn a_number_of_seconds_never_panics_whatever_it_is() {
        assert_eq!(seconds(600), TimeDelta::seconds(600));
        let largest_that_fits = (i64::MAX / 1000) as u64;
        assert_eq!(seconds(largest_that_fits), TimeDelta::seconds(i64::MAX / 1000));
        for count in [largest_that_fits + 1, i64::MAX as u64, i64::MAX as u64 + 1, u64::MAX] {
            assert_eq!(seconds(count), TimeDelta::MAX, "{count}");
        }
    }

    #[test]
    fn registrations_stop_at_the_hourly_bound_and_come_back_with_the_next_hour() {
        let limits = Limits::new();
        let start = at("2026-03-01T10:00:00Z");
        for _ in 0..REGISTRATIONS_PER_HOUR {
            assert_eq!(limits.registration(start), Ok(()));
        }
        assert_eq!(limits.registration(start), Err(3600));
        assert_eq!(limits.registration(at("2026-03-01T10:59:30Z")), Err(30));
        assert_eq!(limits.registration(at("2026-03-01T11:00:00Z")), Ok(()), "a new hour");
    }

    // That the two hours of registrations do not count each other is not
    // tested here. Both bounds are 10, so through the entrance one hour for
    // both looks the same as a repeat counted as a new app, and the test
    // that sees either is in `tests/remote_bounds.rs`
    // (`an_app_that_registers_again_is_counted_apart_from_the_apps_that_are_new`).
    // A test of it here would fail together with that one.
    #[test]
    fn registrations_that_repeat_an_app_stop_at_their_hourly_bound_and_come_back_with_the_next_hour() {
        let limits = Limits::new();
        let start = at("2026-03-01T10:00:00Z");
        for _ in 0..REPEAT_REGISTRATIONS_PER_HOUR {
            assert_eq!(limits.repeat_registration(start), Ok(()));
        }
        assert_eq!(limits.repeat_registration(start), Err(3600));
        assert_eq!(limits.repeat_registration(at("2026-03-01T10:59:30Z")), Err(30));
        assert_eq!(limits.repeat_registration(at("2026-03-01T11:00:00Z")), Ok(()), "a new hour");
    }

    #[test]
    fn each_app_has_its_own_share_of_token_requests() {
        let limits = Limits::new();
        let now = at("2026-03-01T10:00:00Z");
        for _ in 0..TOKEN_TRIES_PER_MINUTE {
            assert_eq!(limits.token_try(Some("app_flood"), now), Ok(()));
        }
        assert_eq!(limits.token_try(Some("app_flood"), now), Err(60));
        // Neither another app nor the requests naming nobody are touched.
        assert_eq!(limits.token_try(Some("app_real"), now), Ok(()));
        assert_eq!(limits.token_try(None, now), Ok(()));
        assert_eq!(limits.token_try(Some("app_flood"), at("2026-03-01T10:01:00Z")), Ok(()));
    }

    #[test]
    fn requests_to_join_share_one_bound_a_minute() {
        let limits = Limits::new();
        let now = at("2026-03-01T10:00:00Z");
        for _ in 0..JOIN_ASKS_PER_MINUTE {
            assert_eq!(limits.join_ask(now), Ok(()));
        }
        assert_eq!(limits.join_ask(at("2026-03-01T10:00:45Z")), Err(15));
        assert_eq!(limits.join_ask(at("2026-03-01T10:01:00Z")), Ok(()));
        // Logins are not touched by it.
        assert_eq!(limits.registration(now), Ok(()));
    }

    #[test]
    fn requests_naming_nobody_share_one_bound() {
        let limits = Limits::new();
        let now = at("2026-03-01T10:00:00Z");
        for _ in 0..UNKNOWN_TOKEN_TRIES_PER_MINUTE {
            assert_eq!(limits.token_try(None, now), Ok(()));
        }
        assert_eq!(limits.token_try(None, at("2026-03-01T10:00:20Z")), Err(40));
        assert_eq!(limits.token_try(Some("app_real"), now), Ok(()), "a real app still gets through");
    }

    #[test]
    fn the_counters_of_apps_do_not_pile_up() {
        let limits = Limits::new();
        let now = at("2026-03-01T10:00:00Z");
        for index in 0..(MAX_CLIENTS * 10) {
            limits.token_try(Some(&format!("app_{index}")), now).unwrap();
            assert!(limits.counted_apps() <= MAX_CLIENTS * 2, "{}", limits.counted_apps());
        }
    }

    #[test]
    fn a_clock_that_went_back_starts_a_new_window() {
        let mut window = None;
        let minute = TimeDelta::minutes(1);
        assert_eq!(count(&mut window, 1, minute, at("2026-03-01T10:00:00Z")), Ok(()));
        assert_eq!(count(&mut window, 1, minute, at("2026-03-01T09:00:00Z")), Ok(()));
        assert_eq!(count(&mut window, 1, minute, at("2026-03-01T09:00:10Z")), Err(50));
    }

    #[test]
    fn the_stated_bounds() {
        // The numbers the documentation of the entrance states.
        assert_eq!((MAX_CONNECTIONS, MAX_HEAD_BYTES, MAX_MCP_BYTES), (64, 16 * 1024, 1024 * 1024));
        assert_eq!((MAX_REGISTER_BYTES, MAX_TOKEN_BYTES), (16 * 1024, 8 * 1024));
        assert_eq!((MAX_CLIENTS, REGISTRATIONS_PER_HOUR, REPEAT_REGISTRATIONS_PER_HOUR), (50, 10, 10));
        // Each of the two hours is a fixed window, which lets twice its
        // bound through around its end: a burst across that moment registers
        // this many apps at most. Each of them pushes the oldest app without
        // a login out of a full list. An app that has just registered and
        // waits for its approval stays in the list as long as the burst is
        // smaller than the places that apps with logins do not hold, and
        // with at most nine such apps that is what this keeps true. A bound
        // that is raised has to leave it true, or the list has to grow.
        let burst = usize::try_from(2 * (REGISTRATIONS_PER_HOUR + REPEAT_REGISTRATIONS_PER_HOUR)).unwrap();
        assert!(burst < MAX_CLIENTS - 9, "a burst of {burst} pushes a waiting app out of {MAX_CLIENTS}");
        assert_eq!((MAX_WAITING, MAX_WAITING_PER_APP, MAX_HANDLED), (24, 3, 64));
        assert_eq!((TOKEN_TRIES_PER_MINUTE, UNKNOWN_TOKEN_TRIES_PER_MINUTE), (30, 60));
        assert_eq!((FILE_LINK_LIFE_S, MAX_FILE_LINKS, MAX_FILE_BYTES), (600, 16, 64 * 1024 * 1024));
        assert_eq!(
            (TRANSFER_TIME, MAX_TRANSFERS, WRONG_TICKETS_PER_MINUTE),
            (Duration::from_secs(300), 4, 60)
        );
        assert_eq!(WATCH_EVERY, Duration::from_secs(2));
        assert_eq!((RESULT_KEPT_S, MAX_RESULTS), (600, 64));
        assert_eq!((MAX_UPLOAD_NAME_CHARS, MAX_UPLOAD_NAME_BYTES, MAX_SAME_NAME), (120, 200, 20));
        // What an answer under way gets after the life of its connection: more
        // than the longest a tool call's answer can take through the entrance
        // (its body comes within `BODY_TIME`, then the call takes at most
        // `longest_call`), and more than a transfer may take.
        assert_eq!(ANSWER_AFTER_LIFE, Duration::from_secs(480));
        assert!(
            ANSWER_AFTER_LIFE >= crate::assemble::longest_call() + BODY_TIME,
            "{ANSWER_AFTER_LIFE:?} is less than the longest call and the time for its body"
        );
        assert!(ANSWER_AFTER_LIFE >= TRANSFER_TIME, "{ANSWER_AFTER_LIFE:?} is less than a transfer takes");
    }

    #[test]
    fn requests_with_an_address_that_opens_nothing_stop_at_their_bound_a_minute() {
        let limits = Limits::new();
        let now = at("2026-03-01T10:00:00Z");
        for _ in 0..WRONG_TICKETS_PER_MINUTE {
            assert_eq!(limits.wrong_ticket(now), Ok(()));
        }
        // The counters of the logins are not the same: this one is full, and they are not.
        assert_eq!(limits.token_try(None, now), Ok(()));
        assert_eq!(limits.wrong_ticket(at("2026-03-01T10:00:20Z")), Err(40));
        assert_eq!(limits.wrong_ticket(at("2026-03-01T10:01:00Z")), Ok(()), "a new minute");
    }
}
