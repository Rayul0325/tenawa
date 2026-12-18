//! Joining: what the computer that wants to join does, and the desk on the
//! main computer where its request waits for a person.
//!
//! 1. The joining computer asks ([`ask_to_join`]) and is given a
//!    confirmation number, which it shows, and a ticket, which it keeps.
//! 2. A person at the main computer approves or denies the number.
//! 3. The joining computer collects the outcome with its ticket
//!    ([`collect`]). After an approval that is the join key: it is handed
//!    out once, and the main computer keeps only its non-reversible form.
//!
//! Nothing else crosses before the approval, and everything after it is
//! tied to that key.

use crate::wire::{Down, JoinAnswer, MAX_HOST_CHARS, Up, unwrap_answer};
use crate::{Packet, Transport, TransportError};
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError};
use tenawa_store::Secret;

/// How long one question of the joining computer may take.
pub const JOIN_STEP_LIMIT: Duration = Duration::from_secs(15);

/// A request to join that waits for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinTicket {
    /// The confirmation number, as it is shown (`123-456`).
    pub number: String,
    /// What collects the outcome, the join key after an approval. For the
    /// joining computer only, and never printed.
    pub ticket: Secret,
    /// Until when the request waits (RFC 3339).
    pub expires_at: String,
}

/// The desk on the main computer where requests to join wait.
pub trait JoinDesk: Send + Sync {
    /// Open a request of a computer that wants to be called `host`. A name
    /// that cannot be one, or that the main computer or a joined computer
    /// has, is refused here.
    fn ask(&self, host: &str) -> Result<JoinTicket, ToolError>;

    /// Where the request with this ticket stands. After an approval the
    /// key is handed to this ticket, and again when it asks again within
    /// the short time the key is kept (an answer can be lost on its way).
    fn collect(&self, ticket: &Secret) -> Result<JoinAnswer, ToolError>;
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

/// The main computer's address as it is used, or `invalid_input`: only an
/// encrypted address (`https://`) with a host is one. Nothing is sent to
/// anything else, also not inside one network.
pub fn main_address(text: &str) -> Result<String, ToolError> {
    let text = text.trim();
    let refuse = || {
        invalid(
            "The main computer's address must be an encrypted one (https://...). An address that is not encrypted is not joined, also not inside one network.",
        )
    };
    let address = reqwest::Url::parse(text).map_err(|_| refuse())?;
    if address.scheme() != "https" || address.host_str().is_none_or(str::is_empty) {
        return Err(refuse());
    }
    if !address.username().is_empty() || address.password().is_some() {
        return Err(invalid("The main computer's address must not carry a user name or a password."));
    }
    if address.query().is_some() || address.fragment().is_some() {
        return Err(invalid("The main computer's address is the address alone, without `?` or `#`."));
    }
    Ok(address.as_str().trim_end_matches('/').to_string())
}

/// Whether `name` can be a computer's name: 1 to 64 characters, letters,
/// digits, `-`, `_` and `.`, starting with a letter or a digit. (No `/`:
/// it separates the computer from the session in an id. No `:`: it
/// separates the computer from the caller in the history.)
pub fn host_name(name: &str) -> Result<&str, ToolError> {
    let fits = !name.is_empty()
        && name.chars().count() <= MAX_HOST_CHARS
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && name.chars().next().is_some_and(char::is_alphanumeric);
    if fits {
        Ok(name)
    } else {
        Err(invalid(
            "A computer's name is 1 to 64 letters, digits, `-`, `_` or `.`, and starts with a letter or a digit.",
        ))
    }
}

/// What went wrong on the way, in words for the person who is joining.
fn on_the_way(problem: &TransportError) -> ToolError {
    let code = match problem {
        TransportError::Untrusted => ErrorCode::Unauthorized,
        _ => ErrorCode::MainUnreachable,
    };
    ToolError::new(code, format!("Nothing was joined: {problem}."))
}

async fn carried(transport: &dyn Transport, up: &Up) -> Result<Down, ToolError> {
    let body = serde_json::to_value(up)
        .map_err(|_| ToolError::new(ErrorCode::Internal, "The request could not be written."))?;
    let answer = transport
        .carry(Packet { key: None, body }, JOIN_STEP_LIMIT)
        .await
        .map_err(|problem| on_the_way(&problem))?;
    unwrap_answer(&answer)
}

fn unexpected() -> ToolError {
    ToolError::new(ErrorCode::Internal, "The main computer answered something else than was asked.")
}

/// Ask the main computer behind `transport` to let this computer join as
/// `host`.
pub async fn ask_to_join(transport: &dyn Transport, host: &str) -> Result<JoinTicket, ToolError> {
    let host = host_name(host)?.to_string();
    match carried(transport, &Up::JoinAsk { host }).await? {
        Down::JoinWaits { number, ticket, expires_at } => Ok(JoinTicket { number, ticket, expires_at }),
        _ => Err(unexpected()),
    }
}

/// Ask where the request with `ticket` stands.
pub async fn collect(transport: &dyn Transport, ticket: &Secret) -> Result<JoinAnswer, ToolError> {
    match carried(transport, &Up::JoinCollect { ticket: ticket.clone() }).await? {
        Down::Join(answer) => Ok(answer),
        _ => Err(unexpected()),
    }
}

/// How often the outcome is asked for while the request is fresh, and later.
const ASK_FAST: Duration = Duration::from_millis(500);
const ASK_SLOW: Duration = Duration::from_secs(2);
/// How many questions are asked at the fast pace.
const FAST_QUESTIONS: u32 = 40;
/// For how long a line that fails is tried again while the outcome is
/// awaited: as long as the main computer keeps an approved key for the
/// ticket to collect, so that one lost answer does not lose the join.
pub const COLLECT_RETRY: Duration = Duration::from_secs(120);

/// Wait until the request with `ticket` is decided (or has run out): ask
/// again and again. A line that fails is tried again for
/// [`COLLECT_RETRY`]; a refusal ends the wait at once.
pub async fn await_outcome(transport: &dyn Transport, ticket: &Secret) -> Result<JoinAnswer, ToolError> {
    let mut asked = 0u32;
    let mut failing_since: Option<tokio::time::Instant> = None;
    loop {
        tokio::time::sleep(if asked < FAST_QUESTIONS { ASK_FAST } else { ASK_SLOW }).await;
        asked += 1;
        match collect(transport, ticket).await {
            Ok(JoinAnswer::Waiting) => failing_since = None,
            Ok(answer) => return Ok(answer),
            // Nobody answered: the answer, or the question, was lost.
            Err(error) if error.code == ErrorCode::MainUnreachable => {
                let since = *failing_since.get_or_insert_with(tokio::time::Instant::now);
                if since.elapsed() >= COLLECT_RETRY {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

/// Tell the main computer behind `transport` that the computer with the
/// join key `key` leaves (for a computer whose service is not running;
/// the running service does it over its line).
pub async fn tell_leaving(transport: &dyn Transport, key: &Secret) -> Result<(), ToolError> {
    let body = serde_json::to_value(Up::Leave)
        .map_err(|_| ToolError::new(ErrorCode::Internal, "The message could not be written."))?;
    let answer = transport
        .carry(Packet { key: Some(key.clone()), body }, JOIN_STEP_LIMIT)
        .await
        .map_err(|problem| ToolError::new(ErrorCode::MainUnreachable, format!("{problem}.")))?;
    unwrap_answer(&answer).map(|_| ())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::wire::accepted;
    use serde_json::Value;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use tenawa_tools::BoxFuture;

    /// A line that answers what the test wrote down, one answer a question.
    struct Scripted(Mutex<VecDeque<Result<Value, TransportError>>>);

    impl Scripted {
        fn of(answers: Vec<Result<JoinAnswer, TransportError>>) -> Scripted {
            Scripted(Mutex::new(
                answers.into_iter().map(|answer| answer.map(|join| accepted(&Down::Join(join)))).collect(),
            ))
        }
    }

    impl Transport for Scripted {
        fn carry(&self, _packet: Packet, _limit: Duration) -> BoxFuture<'_, Result<Value, TransportError>> {
            let next = self.0.lock().unwrap().pop_front().unwrap_or(Err(TransportError::Unreachable));
            Box::pin(async move { next })
        }
    }

    fn approved() -> JoinAnswer {
        JoinAnswer::Approved { key: Secret::new("tnw_key"), main_host: "studio".to_string() }
    }

    fn ticket() -> Secret {
        Secret::new("ticket")
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_that_was_lost_on_its_way_is_asked_for_again() {
        // Waiting; then the approval's answer is lost (twice); then it gets through.
        let line = Scripted::of(vec![
            Ok(JoinAnswer::Waiting),
            Err(TransportError::Unreachable),
            Err(TransportError::Silent),
            Ok(approved()),
        ]);
        assert_eq!(await_outcome(&line, &ticket()).await, Ok(approved()));
        // A decision ends the wait whatever it is.
        let denied = Scripted::of(vec![Ok(JoinAnswer::Waiting), Ok(JoinAnswer::Denied)]);
        assert_eq!(await_outcome(&denied, &ticket()).await, Ok(JoinAnswer::Denied));
    }

    #[tokio::test(start_paused = true)]
    async fn a_line_that_stays_down_is_given_up_after_the_time_a_key_is_kept() {
        let started = tokio::time::Instant::now();
        let error = await_outcome(&Scripted::of(Vec::new()), &ticket()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::MainUnreachable);
        let waited = started.elapsed();
        assert!(waited >= COLLECT_RETRY && waited < COLLECT_RETRY + Duration::from_secs(5), "{waited:?}");
        // A certificate that is not trusted is no line to try again.
        let started = tokio::time::Instant::now();
        let untrusted = Scripted(Mutex::new(VecDeque::from([Err(TransportError::Untrusted)])));
        let error = await_outcome(&untrusted, &ticket()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unauthorized);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_ticket_is_never_printed() {
        let ticket = JoinTicket {
            number: "123-456".to_string(),
            ticket: Secret::new("tk_3f9a1c77e2"),
            expires_at: "2026-03-01T10:10:00Z".to_string(),
        };
        let printed = format!("{ticket:?} {:#?}", Some(&ticket));
        assert!(!printed.contains("3f9a1c77e2"), "{printed}");
        assert!(printed.contains("123-456"), "the number is what a person is shown: {printed}");
    }

    #[test]
    fn only_an_encrypted_address_is_a_main_address() {
        assert_eq!(main_address("https://main.example").unwrap(), "https://main.example");
        assert_eq!(main_address(" https://main.example/ ").unwrap(), "https://main.example");
        assert_eq!(
            main_address("https://main.example:8443/tenawa/").unwrap(),
            "https://main.example:8443/tenawa"
        );
        for refused in [
            "http://main.example",
            "http://192.168.0.10:8362",
            "http://localhost:8362",
            "main.example",
            "ws://main.example",
            "wss://main.example",
            "ftp://main.example",
            "https://",
            "",
            "HTTP://MAIN.EXAMPLE",
        ] {
            let error = main_address(refused).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{refused}");
            assert!(error.message.contains("https://"), "{refused}: {}", error.message);
        }
        // Nothing that could hide a secret or point somewhere else.
        for refused in
            ["https://user:pw@main.example", "https://main.example/?x=1", "https://main.example/#frag"]
        {
            assert_eq!(main_address(refused).unwrap_err().code, ErrorCode::InvalidInput, "{refused}");
        }
    }

    #[test]
    fn a_computers_name_holds_nothing_that_separates() {
        for fine in ["studio", "mac-book_2", "서재", "a", "box.local", &"x".repeat(64)] {
            assert_eq!(host_name(fine), Ok(fine), "{fine}");
        }
        for refused in ["", "mb/t1", "mb:cli", "two words", "-dash", ".dot", "tab\tbed", &"x".repeat(65)] {
            assert_eq!(host_name(refused).unwrap_err().code, ErrorCode::InvalidInput, "{refused}");
        }
    }
}
