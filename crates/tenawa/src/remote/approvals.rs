//! The requests that wait for a person at the main computer, each under a
//! confirmation number.
//!
//! A request is opened from outside (an app starting a login), shown to the
//! person asking as a number, and decided on the main computer:
//! `tenawa approve <number>` or `tenawa deny <number>`. Nothing here
//! decides by itself.
//!
//! # The life of a login request
//!
//! 1. **Waiting**, from the moment the app's browser page opens until the
//!    lifetime of the settings is over. Then it is gone.
//! 2. **Approved**: the connection exists. The browser page has
//!    [`COLLECT_S`] seconds to come by; it is then sent back to the app
//!    with an authorization code, which the app has [`CODE_S`] seconds to
//!    exchange, once. A login nobody collected, or whose code was never
//!    exchanged, is reported by [`Approvals::sweep`] so that its connection
//!    is removed again.
//! 3. **Denied**: the page is sent back to the app with a refusal.
//!
//! A handled request is remembered for a while, so that the same number
//! approved a second time answers "already handled".
//!
//! # What is kept
//!
//! All of it lives in memory only and ends with the service. Of the page
//! ticket and of the authorization code only a non-reversible form is kept
//! ([`secret::form_of`]); the code verifier is never kept at all, only the
//! challenge the app sent first.
//!
//! # Other kinds of request
//!
//! [`Ask`] has one variant per kind. A computer asking to join
//! ([`Ask::Join`]) gets a number from the same range, is listed by the
//! same [`Approvals::waiting`] and is decided by the same
//! [`Approvals::approve`] and [`Approvals::deny`]. It has no browser page:
//! the computer that asked comes by with its ticket
//! ([`Approvals::collect_join`]) and, after an approval, is handed the
//! join key. The key is held in memory only, for [`COLLECT_S`] seconds
//! after the approval: within that time the same ticket may collect it
//! again (an answer can be lost on its way), after it the key is dropped.
//! A key nobody collected at all goes with its connection
//! ([`Approvals::sweep`]).

use super::limits::{CODE_S, COLLECT_S, HANDLED_MEMORY_S, MAX_HANDLED, MAX_WAITING, MAX_WAITING_PER_APP};
use super::secret::{self, NUMBER_DIGITS, NoRandom};
use std::sync::{Mutex, PoisonError};
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_store::{Connection, Secret};

/// What is asked for. One variant per kind of request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// An outside app asks to become a connection.
    Login(LoginAsk),
    /// Another computer asks to join this one.
    Join(JoinAsk),
}

/// A computer's request to join, as it stated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinAsk {
    /// The name the computer wants to be known by.
    pub host: String,
}

/// Under whose share all requests to join are counted together: whoever
/// can reach the entrance can ask, so they share a few places and never
/// take the places of logins.
const JOIN_ASKER: &str = "\u{1}join";

/// An app's login request, as its authorization request stated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginAsk {
    /// The registered app (`client_id`).
    pub client: String,
    /// The name the app registered with, cleaned for showing.
    pub app: String,
    /// The address the browser returns to with the answer.
    pub return_to: String,
    /// The MCP address the app asked a token for.
    pub asked_for: String,
    /// What the app wants to get back unchanged with the answer.
    pub state: Option<String>,
    /// The PKCE challenge (`S256`) the code is bound to.
    pub challenge: String,
}

impl Ask {
    /// The word for this kind of request.
    pub fn kind(&self) -> &'static str {
        match self {
            Ask::Login(_) => "login",
            Ask::Join(_) => "join",
        }
    }

    /// Whether approving it means choosing a level. (A computer asking to
    /// join has none.)
    pub fn needs_level(&self) -> bool {
        match self {
            Ask::Login(_) => true,
            Ask::Join(_) => false,
        }
    }

    /// Whose requests are counted together.
    fn asker(&self) -> &str {
        match self {
            Ask::Login(login) => &login.client,
            Ask::Join(_) => JOIN_ASKER,
        }
    }
}

/// How a request was decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Approved,
    Denied,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Approved => "approved",
            Outcome::Denied => "denied",
        }
    }
}

/// A request that waits for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    /// What tells this request from every other, also from a later one
    /// that is given the same number.
    pub id: String,
    /// The confirmation number, digits only.
    pub number: String,
    pub ask: Ask,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// What opening a request gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// It waits now. The ticket goes to the browser page and nowhere else.
    Waits { number: String, ticket: String },
    /// Too many requests are waiting already.
    Full,
    /// This asker has its share of waiting requests already.
    TooManyOfAsker,
}

/// What a number stands for right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    Waiting(Box<Waiting>),
    Handled(Outcome),
    Unknown,
}

/// What approving a number did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    Approved(Box<Granted>),
    AlreadyHandled(Outcome),
    /// The number stands for another request than the one that was seen.
    Changed,
    Unknown,
}

/// What an approval granted: what was asked, and the connection made for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Granted {
    pub ask: Ask,
    pub connection: Connection,
}

/// What denying a number did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denial {
    Denied(Ask),
    AlreadyHandled(Outcome),
    Unknown,
}

/// What the browser page of a login request is to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    /// Show the number and look again in a moment.
    Wait(Waiting),
    /// Go back to the app: with a code after an approval, with the refusal
    /// after a denial. Said once.
    Leave { to: String },
    /// The page was sent on before; there is nothing more to do here.
    Left(Outcome),
    /// No request waits under this ticket (any more).
    Gone,
}

/// What the computer that asked to join is told when it comes by with its
/// ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Collected {
    /// Nobody decided yet.
    Waiting,
    /// Approved: the join key. Said to this ticket for [`COLLECT_S`]
    /// seconds after the approval; the key is not kept after that.
    Approved {
        key: Secret,
        host: String,
    },
    Denied,
    /// No request to join waits under this ticket (any more).
    Gone,
}

/// What exchanging an authorization code gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redeemed {
    /// The code was good, for this connection. It is used up now.
    Connection(Connection),
    /// No code, a code of another app, a wrong verifier, another address to
    /// return to, or too late.
    Refused,
    /// A code that had been exchanged before came again: somebody else has
    /// it. The connection it made is to be removed.
    Replayed { connection: String },
}

struct Entry {
    id: String,
    number: String,
    ticket_form: String,
    ask: Ask,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    outcome: Option<Outcome>,
    /// The connection an approval made.
    connection: Option<Connection>,
    /// The form of the code the page was sent on with.
    code_form: Option<String>,
    /// Whether the page was told how the request ended.
    page_told: bool,
    /// Whether the code was exchanged (for a request to join: whether the
    /// key was collected).
    redeemed: bool,
    /// The join key an approval made, until the computer that asked
    /// collects it. Never written anywhere.
    join_key: Option<Secret>,
}

impl Entry {
    fn waiting(&self) -> Option<Waiting> {
        self.outcome.is_none().then(|| Waiting {
            id: self.id.clone(),
            number: self.number.clone(),
            ask: self.ask.clone(),
            created_at: self.created_at,
            expires_at: self.expires_at,
        })
    }
}

/// The requests of one service. See the module documentation.
#[derive(Default)]
pub struct Approvals {
    entries: Mutex<Vec<Entry>>,
}

impl std::fmt::Debug for Approvals {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Approvals").finish_non_exhaustive()
    }
}

/// The digits of a number as a person may type it (`123-456`, `123 456`).
/// `None` when it is not a confirmation number at all.
pub fn digits(typed: &str) -> Option<String> {
    let digits: String = typed.chars().filter(|c| !matches!(c, '-' | ' ')).collect();
    (digits.len() == NUMBER_DIGITS && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(digits)
}

/// A number as it is shown: `123-456`.
pub fn shown(number: &str) -> String {
    match number.is_char_boundary(3) && number.len() > 3 {
        true => format!("{}-{}", &number[..3], &number[3..]),
        false => number.to_string(),
    }
}

fn after(now: DateTime<Utc>, seconds: i64) -> DateTime<Utc> {
    now.checked_add_signed(TimeDelta::seconds(seconds)).unwrap_or(DateTime::<Utc>::MAX_UTC)
}

/// `to` with `pairs` added to its query.
fn with_query(to: &str, pairs: &[(&str, &str)]) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        query.append_pair(key, value);
    }
    let joint = if to.contains('?') { '&' } else { '?' };
    format!("{to}{joint}{}", query.finish())
}

impl Approvals {
    pub fn new() -> Approvals {
        Approvals::default()
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Open a request that waits for `lifetime`. The number is random and
    /// no other request, waiting or remembered, has it.
    ///
    /// The list is bounded: a request beyond one asker's share, or beyond
    /// the whole list, is refused. A request that waits ends by its own
    /// expiry, approval or denial and by nothing else, so that no flood
    /// pushes out a request a person is about to approve.
    pub fn open(&self, ask: Ask, lifetime: TimeDelta, now: DateTime<Utc>) -> Result<Opened, NoRandom> {
        self.open_with(ask, lifetime, now, secret::new_number)
    }

    /// [`Approvals::open`] with the numbers drawn from `draw`.
    fn open_with(
        &self,
        ask: Ask,
        lifetime: TimeDelta,
        now: DateTime<Utc>,
        mut draw: impl FnMut() -> Result<String, NoRandom>,
    ) -> Result<Opened, NoRandom> {
        let mut entries = self.entries();
        // A request whose lifetime is over takes no place any more.
        entries.retain(|entry| entry.outcome.is_some() || entry.expires_at > now);
        // Over its share an asker is refused. Nothing that waits is ever
        // pushed out: whoever asks names itself, and that name is no secret.
        let of_asker = |entry: &&Entry| entry.outcome.is_none() && entry.ask.asker() == ask.asker();
        if entries.iter().filter(of_asker).count() >= MAX_WAITING_PER_APP {
            return Ok(Opened::TooManyOfAsker);
        }
        if entries.iter().filter(|entry| entry.outcome.is_none()).count() >= MAX_WAITING {
            return Ok(Opened::Full);
        }
        let number = loop {
            let number = draw()?;
            if !entries.iter().any(|entry| entry.number == number) {
                break number;
            }
        };
        let ticket = secret::new_ticket()?;
        entries.push(Entry {
            id: secret::new_request_id()?,
            number: number.clone(),
            ticket_form: secret::form_of(&ticket),
            ask,
            created_at: now,
            expires_at: now.checked_add_signed(lifetime).unwrap_or(DateTime::<Utc>::MAX_UTC),
            outcome: None,
            connection: None,
            code_form: None,
            page_told: false,
            redeemed: false,
            join_key: None,
        });
        Ok(Opened::Waits { number, ticket })
    }

    /// The requests that wait at `now`, oldest first.
    pub fn waiting(&self, now: DateTime<Utc>) -> Vec<Waiting> {
        let entries = self.entries();
        entries.iter().filter(|entry| entry.expires_at > now).filter_map(Entry::waiting).collect()
    }

    /// What `number` stands for at `now`.
    pub fn look(&self, number: &str, now: DateTime<Utc>) -> Look {
        let entries = self.entries();
        match entries.iter().find(|entry| entry.number == number) {
            Some(entry) => match (entry.outcome, entry.waiting()) {
                (Some(outcome), _) => Look::Handled(outcome),
                (None, Some(waiting)) if entry.expires_at > now => Look::Waiting(Box::new(waiting)),
                _ => Look::Unknown,
            },
            None => Look::Unknown,
        }
    }

    /// Approve `number`, which the approver saw standing for the request
    /// `seen` ([`Waiting::id`]). A number can be given again once its
    /// request is gone: when it stands for another request by now, nothing
    /// is approved ([`Approval::Changed`]).
    ///
    /// `make` creates what the approval stands for (for a login: the
    /// connection, with the level the person chose) and runs only for a
    /// request that still waits; when it fails nothing is approved and the
    /// request keeps waiting. Two approvals of one number cannot both run it.
    pub fn approve<E>(
        &self,
        number: &str,
        seen: &str,
        now: DateTime<Utc>,
        make: impl FnOnce(&Ask) -> Result<Connection, E>,
    ) -> Result<Approval, E> {
        let mut entries = self.entries();
        let Some(entry) = entries.iter_mut().find(|entry| entry.number == number) else {
            return Ok(Approval::Unknown);
        };
        if let Some(outcome) = entry.outcome {
            return Ok(Approval::AlreadyHandled(outcome));
        }
        if entry.expires_at <= now {
            return Ok(Approval::Unknown);
        }
        if entry.id != seen {
            return Ok(Approval::Changed);
        }
        let connection = make(&entry.ask)?;
        entry.outcome = Some(Outcome::Approved);
        entry.connection = Some(connection.clone());
        entry.expires_at = after(now, COLLECT_S);
        Ok(Approval::Approved(Box::new(Granted { ask: entry.ask.clone(), connection })))
    }

    /// Deny `number`.
    pub fn deny(&self, number: &str, now: DateTime<Utc>) -> Denial {
        let mut entries = self.entries();
        let Some(entry) = entries.iter_mut().find(|entry| entry.number == number) else {
            return Denial::Unknown;
        };
        if let Some(outcome) = entry.outcome {
            return Denial::AlreadyHandled(outcome);
        }
        if entry.expires_at <= now {
            return Denial::Unknown;
        }
        entry.outcome = Some(Outcome::Denied);
        entry.expires_at = after(now, HANDLED_MEMORY_S);
        Denial::Denied(entry.ask.clone())
    }

    /// What the browser page holding `ticket` is to do at `now`. `issuer`
    /// is the login's own address, named in the answer to the app.
    pub fn page(&self, ticket: &str, issuer: &str, now: DateTime<Utc>) -> Result<Page, NoRandom> {
        let form = secret::form_of(ticket);
        let mut entries = self.entries();
        let Some(entry) =
            entries.iter_mut().find(|entry| entry.ticket_form == form && entry.expires_at > now)
        else {
            return Ok(Page::Gone);
        };
        // Only a login has a page; a request to join is collected by the
        // computer that asked ([`Approvals::collect_join`]).
        let Ask::Login(login) = &entry.ask else { return Ok(Page::Gone) };
        let Some(outcome) = entry.outcome else {
            return Ok(entry.waiting().map_or(Page::Gone, Page::Wait));
        };
        if entry.page_told {
            return Ok(Page::Left(outcome));
        }
        let state = login.state.as_deref();
        let mut pairs: Vec<(&str, &str)> = Vec::new();
        let code;
        match outcome {
            Outcome::Approved => {
                code = secret::new_code()?;
                entry.code_form = Some(secret::form_of(&code));
                entry.expires_at = after(now, CODE_S);
                pairs.push(("code", &code));
            }
            Outcome::Denied => {
                pairs.push(("error", "access_denied"));
                pairs.push(("error_description", "The owner of this computer refused the request."));
            }
        }
        if let Some(state) = state {
            pairs.push(("state", state));
        }
        pairs.push(("iss", issuer));
        let to = with_query(&login.return_to, &pairs);
        entry.page_told = true;
        Ok(Page::Leave { to })
    }

    /// Exchange an authorization code, once: it must be the code of the
    /// app `client`, come with the verifier of the challenge the request
    /// was opened with and, when the app names an address to return to,
    /// name the one the request named.
    pub fn redeem(
        &self,
        code: &str,
        client: &str,
        verifier: &str,
        return_to: Option<&str>,
        now: DateTime<Utc>,
    ) -> Redeemed {
        let form = secret::form_of(code);
        let mut entries = self.entries();
        let Some(entry) = entries.iter_mut().find(|entry| entry.code_form.as_deref() == Some(form.as_str()))
        else {
            return Redeemed::Refused;
        };
        let Ask::Login(login) = &entry.ask else { return Redeemed::Refused };
        if entry.redeemed {
            return match &entry.connection {
                Some(connection) => Redeemed::Replayed { connection: connection.id.clone() },
                None => Redeemed::Refused,
            };
        }
        let good = entry.expires_at > now
            && login.client == client
            && secret::is_verifier(verifier)
            && secret::same(&secret::challenge_of(verifier), &login.challenge)
            && return_to.is_none_or(|return_to| return_to == login.return_to);
        match (&entry.connection, good) {
            (Some(connection), true) => {
                let connection = connection.clone();
                entry.redeemed = true;
                entry.expires_at = after(now, HANDLED_MEMORY_S);
                Redeemed::Connection(connection)
            }
            _ => Redeemed::Refused,
        }
    }

    /// Keep the join key the approval of the request `id` made, for the
    /// computer that asked to collect. `false` when no approved request to
    /// join has this id.
    pub fn keep_join_key(&self, id: &str, key: Secret) -> bool {
        let mut entries = self.entries();
        let approved = entries.iter_mut().find(|entry| {
            entry.id == id && matches!(entry.ask, Ask::Join(_)) && entry.outcome == Some(Outcome::Approved)
        });
        match approved {
            Some(entry) => {
                entry.join_key = Some(key);
                true
            }
            None => false,
        }
    }

    /// The connection `id` was revoked. When it is the connection of an
    /// approved request to join whose key is still held for collecting,
    /// that key is dropped at once: the ticket collects nothing any more,
    /// and the request is remembered as handled.
    pub fn connection_revoked(&self, id: &str, now: DateTime<Utc>) {
        let mut entries = self.entries();
        let made_it = entries.iter_mut().find(|entry| {
            entry.join_key.is_some() && entry.connection.as_ref().is_some_and(|made| made.id == id)
        });
        if let Some(entry) = made_it {
            entry.join_key = None;
            entry.connection = None;
            entry.expires_at = after(now, HANDLED_MEMORY_S);
        }
    }

    /// What the computer holding `ticket` is told at `now`. After an
    /// approval the join key is handed out to that ticket for
    /// [`COLLECT_S`] seconds: an answer that was lost on its way can be
    /// asked for again (the ticket is what proves who asked). After that
    /// the key is dropped and no ticket gets it.
    pub fn collect_join(&self, ticket: &str, now: DateTime<Utc>) -> Collected {
        let form = secret::form_of(ticket);
        let mut entries = self.entries();
        let Some(entry) =
            entries.iter_mut().find(|entry| entry.ticket_form == form && entry.expires_at > now)
        else {
            return Collected::Gone;
        };
        let Ask::Join(join) = &entry.ask else { return Collected::Gone };
        match entry.outcome {
            None => Collected::Waiting,
            Some(Outcome::Denied) => Collected::Denied,
            Some(Outcome::Approved) => match &entry.join_key {
                Some(key) => {
                    entry.redeemed = true;
                    Collected::Approved { key: key.clone(), host: join.host.clone() }
                }
                // Approved a moment ago; the key is on its way here.
                None if entry.connection.is_some() && !entry.redeemed => Collected::Waiting,
                // The time for collecting is over, or the connection was
                // revoked meanwhile: the key is not kept.
                None => Collected::Gone,
            },
        }
    }

    /// Forget what has run out at `now`. Returns the connections of
    /// approved logins that nobody collected or exchanged in time: they
    /// are to be removed.
    pub fn sweep(&self, now: DateTime<Utc>) -> Vec<Connection> {
        let mut entries = self.entries();
        let mut abandoned = Vec::new();
        entries.retain_mut(|entry| {
            if entry.expires_at > now {
                return true;
            }
            // The time for collecting a join key is over: it is dropped.
            let had_key = entry.join_key.take().is_some();
            if had_key && entry.redeemed {
                // It was collected: the request is remembered as handled.
                entry.expires_at = after(now, HANDLED_MEMORY_S);
                return true;
            }
            match entry.connection.take() {
                // Approved, never exchanged: remember that it was handled.
                Some(connection) if !entry.redeemed => {
                    abandoned.push(connection);
                    entry.code_form = None;
                    entry.page_told = true;
                    entry.expires_at = after(now, HANDLED_MEMORY_S);
                    true
                }
                _ => false,
            }
        });
        // What was handled is remembered for a while, not without end. A
        // login that is still on its way (approved, not yet exchanged) is
        // never among what is forgotten early.
        let over = |entry: &Entry| {
            entry.outcome.is_some()
                && entry.join_key.is_none()
                && (entry.redeemed || entry.connection.is_none())
        };
        let remembered = entries.iter().filter(|entry| over(entry)).count();
        for _ in MAX_HANDLED..remembered {
            if let Some(oldest) = entries.iter().position(over) {
                entries.remove(oldest);
            }
        }
        abandoned
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries().len()
    }

    /// Whether a join key is held in memory right now.
    #[cfg(test)]
    pub(super) fn holds_a_join_key(&self) -> bool {
        self.entries().iter().any(|entry| entry.join_key.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_core::Level;
    use tenawa_store::ConnectionKind;

    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const ISSUER: &str = "https://box.example.ts.net";

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn start() -> DateTime<Utc> {
        at("2026-03-01T10:00:00Z")
    }

    fn ten_minutes() -> TimeDelta {
        TimeDelta::seconds(600)
    }

    fn ask(client: &str) -> Ask {
        Ask::Login(LoginAsk {
            client: client.to_string(),
            app: "Chat App".to_string(),
            return_to: "https://chat.example/back".to_string(),
            asked_for: ISSUER.to_string(),
            state: Some("st&te".to_string()),
            challenge: secret::challenge_of(VERIFIER),
        })
    }

    fn connection(id: &str) -> Connection {
        Connection {
            id: id.to_string(),
            name: "Chat App".to_string(),
            kind: ConnectionKind::Login,
            level: Some(Level::View),
            created_at: start(),
            last_used_at: None,
        }
    }

    fn open(approvals: &Approvals, client: &str, now: DateTime<Utc>) -> (String, String) {
        match approvals.open(ask(client), ten_minutes(), now).unwrap() {
            Opened::Waits { number, ticket } => (number, ticket),
            other => panic!("the request was not taken: {other:?}"),
        }
    }

    /// The id of the request `number` stands for, as a preview shows it.
    fn seen(approvals: &Approvals, number: &str) -> String {
        let entries = approvals.entries();
        entries.iter().find(|entry| entry.number == number).map(|entry| entry.id.clone()).unwrap_or_default()
    }

    /// Approve the request `number` stands for right now.
    fn approve(approvals: &Approvals, number: &str, id: &str, now: DateTime<Utc>) -> Approval {
        let seen = seen(approvals, number);
        approvals.approve(number, &seen, now, |_| Ok::<_, ()>(connection(id))).unwrap()
    }

    /// The value of `key` in the query of an address.
    fn query(address: &str, key: &str) -> Option<String> {
        let (_, query) = address.split_once('?')?;
        form_urlencoded::parse(query.as_bytes())
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    }

    #[test]
    fn a_number_is_typed_with_or_without_its_dash() {
        assert_eq!(digits("123456").as_deref(), Some("123456"));
        assert_eq!(digits("123-456").as_deref(), Some("123456"));
        assert_eq!(digits(" 123 456 ").as_deref(), Some("123456"));
        for bad in ["", "12345", "1234567", "12345a", "１２３４５６", "123_456", "c_1234"] {
            assert_eq!(digits(bad), None, "{bad}");
        }
        assert_eq!(shown("123456"), "123-456");
        assert_eq!(shown("12"), "12");
    }

    #[test]
    fn a_request_waits_under_a_number_until_its_lifetime_is_over() {
        let approvals = Approvals::new();
        let (number, ticket) = open(&approvals, "app_1", start());
        assert!(number.len() == 6 && number.bytes().all(|b| b.is_ascii_digit()));

        let listed = approvals.waiting(at("2026-03-01T10:09:59Z"));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].number, number);
        assert_eq!(listed[0].ask, ask("app_1"));
        assert_eq!(listed[0].expires_at, at("2026-03-01T10:10:00Z"));
        assert!(matches!(approvals.look(&number, start()), Look::Waiting(_)));
        assert!(
            matches!(approvals.page(&ticket, ISSUER, start()).unwrap(), Page::Wait(ref w) if w.number == number)
        );

        // Its lifetime is over: it is gone for the list, the page and the commands.
        let late = at("2026-03-01T10:10:00Z");
        assert!(approvals.waiting(late).is_empty());
        assert_eq!(approvals.look(&number, late), Look::Unknown);
        assert_eq!(approvals.page(&ticket, ISSUER, late).unwrap(), Page::Gone);
        assert_eq!(approve(&approvals, &number, "c_1", late), Approval::Unknown);
        assert_eq!(approvals.deny(&number, late), Denial::Unknown);
        assert!(approvals.sweep(late).is_empty());
        assert_eq!(approvals.len(), 0, "nothing is kept of it");
    }

    #[test]
    fn an_approval_sends_the_page_back_with_a_code_that_is_exchanged_once() {
        let approvals = Approvals::new();
        let (number, ticket) = open(&approvals, "app_1", start());
        let approved = approve(&approvals, &number, "c_1", at("2026-03-01T10:01:00Z"));
        assert_eq!(
            approved,
            Approval::Approved(Box::new(Granted { ask: ask("app_1"), connection: connection("c_1") }))
        );
        assert!(approvals.waiting(at("2026-03-01T10:01:00Z")).is_empty(), "it waits no longer");

        let Page::Leave { to } = approvals.page(&ticket, ISSUER, at("2026-03-01T10:01:03Z")).unwrap() else {
            panic!("the page was not sent on");
        };
        assert!(to.starts_with("https://chat.example/back?code=tnw_ac_"), "{to}");
        assert_eq!(query(&to, "state").as_deref(), Some("st&te"), "the app's state, unchanged");
        assert_eq!(query(&to, "iss").as_deref(), Some(ISSUER));
        let code = query(&to, "code").unwrap();
        // The page is told once.
        assert_eq!(
            approvals.page(&ticket, ISSUER, at("2026-03-01T10:01:04Z")).unwrap(),
            Page::Left(Outcome::Approved)
        );

        let now = at("2026-03-01T10:01:10Z");
        let good = approvals.redeem(&code, "app_1", VERIFIER, Some("https://chat.example/back"), now);
        assert_eq!(good, Redeemed::Connection(connection("c_1")));
        // A second exchange of the same code: somebody else has it.
        assert_eq!(
            approvals.redeem(&code, "app_1", VERIFIER, None, now),
            Redeemed::Replayed { connection: "c_1".to_string() }
        );
        assert!(
            approvals.sweep(at("2026-03-01T10:05:00Z")).is_empty(),
            "an exchanged login is not abandoned"
        );
    }

    #[test]
    fn a_code_needs_its_app_its_verifier_its_address_and_its_time() {
        let other_verifier = "x".repeat(43);
        let cases: [(&str, &str, &str, Option<&str>, &str); 7] = [
            ("wrong app", "app_2", VERIFIER, None, "2026-03-01T10:01:10Z"),
            ("wrong verifier", "app_1", &other_verifier, None, "2026-03-01T10:01:10Z"),
            (
                "the challenge as the verifier",
                "app_1",
                "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
                None,
                "2026-03-01T10:01:10Z",
            ),
            ("no verifier", "app_1", "", None, "2026-03-01T10:01:10Z"),
            (
                "another address",
                "app_1",
                VERIFIER,
                Some("https://chat.example/back2"),
                "2026-03-01T10:01:10Z",
            ),
            ("too late", "app_1", VERIFIER, None, "2026-03-01T10:02:03Z"),
            ("another code", "app_1", VERIFIER, None, "2026-03-01T10:01:10Z"),
        ];
        for (what, client, verifier, return_to, when) in cases {
            let approvals = Approvals::new();
            let (number, ticket) = open(&approvals, "app_1", start());
            approve(&approvals, &number, "c_1", at("2026-03-01T10:01:00Z"));
            let Page::Leave { to } = approvals.page(&ticket, ISSUER, at("2026-03-01T10:01:03Z")).unwrap()
            else {
                panic!("the page was not sent on");
            };
            let code = if what == "another code" {
                secret::new_code().unwrap()
            } else {
                query(&to, "code").unwrap()
            };
            assert_eq!(
                approvals.redeem(&code, client, verifier, return_to, at(when)),
                Redeemed::Refused,
                "{what}"
            );
        }
        // And the good one, without naming the address, right at the end of its time.
        let approvals = Approvals::new();
        let (number, ticket) = open(&approvals, "app_1", start());
        approve(&approvals, &number, "c_1", at("2026-03-01T10:01:00Z"));
        let Page::Leave { to } = approvals.page(&ticket, ISSUER, at("2026-03-01T10:01:03Z")).unwrap() else {
            panic!("the page was not sent on");
        };
        let code = query(&to, "code").unwrap();
        // A refused try does not use the code up.
        assert_eq!(
            approvals.redeem(&code, "app_1", &other_verifier, None, at("2026-03-01T10:01:10Z")),
            Redeemed::Refused
        );
        assert!(matches!(
            approvals.redeem(&code, "app_1", VERIFIER, None, at("2026-03-01T10:02:02Z")),
            Redeemed::Connection(_)
        ));
    }

    #[test]
    fn a_verifier_that_is_too_short_is_none_even_when_it_fits_the_challenge() {
        let approvals = Approvals::new();
        let short = "s".repeat(42);
        let mut asked = ask("app_1");
        let Ask::Login(login) = &mut asked else { panic!("a login was asked") };
        login.challenge = secret::challenge_of(&short);
        let Opened::Waits { number, ticket } = approvals.open(asked, ten_minutes(), start()).unwrap() else {
            panic!("the list is full");
        };
        approve(&approvals, &number, "c_1", start());
        let Page::Leave { to } = approvals.page(&ticket, ISSUER, start()).unwrap() else {
            panic!("the page was not sent on");
        };
        let code = query(&to, "code").unwrap();
        assert_eq!(approvals.redeem(&code, "app_1", &short, None, start()), Redeemed::Refused);
    }

    #[test]
    fn the_same_number_twice_is_already_handled() {
        let approvals = Approvals::new();
        let (number, _) = open(&approvals, "app_1", start());
        let mut made = 0;
        let mut make = |_: &Ask| {
            made += 1;
            Ok::<_, ()>(connection("c_1"))
        };
        let id = seen(&approvals, &number);
        assert!(matches!(approvals.approve(&number, &id, start(), &mut make), Ok(Approval::Approved(_))));
        assert_eq!(
            approvals.approve(&number, &id, start(), &mut make),
            Ok(Approval::AlreadyHandled(Outcome::Approved))
        );
        assert_eq!(made, 1, "the connection is made once");
        assert_eq!(approvals.deny(&number, start()), Denial::AlreadyHandled(Outcome::Approved));
        assert_eq!(approvals.look(&number, start()), Look::Handled(Outcome::Approved));

        let (denied, _) = open(&approvals, "app_1", start());
        assert_eq!(approvals.deny(&denied, start()), Denial::Denied(ask("app_1")));
        assert_eq!(approvals.deny(&denied, start()), Denial::AlreadyHandled(Outcome::Denied));
        assert_eq!(approve(&approvals, &denied, "c_2", start()), Approval::AlreadyHandled(Outcome::Denied));
        assert_eq!(approve(&approvals, "000000", "c_3", start()), Approval::Unknown);
    }

    #[test]
    fn an_approval_that_cannot_make_its_connection_approves_nothing() {
        let approvals = Approvals::new();
        let (number, _) = open(&approvals, "app_1", start());
        assert_eq!(
            approvals.approve(&number, &seen(&approvals, &number), start(), |_| Err::<Connection, _>(
                "the store refused"
            )),
            Err("the store refused")
        );
        assert!(matches!(approvals.look(&number, start()), Look::Waiting(_)), "it still waits");
        assert!(matches!(approve(&approvals, &number, "c_1", start()), Approval::Approved(_)));
    }

    #[test]
    fn a_denial_sends_the_page_back_with_the_refusal_and_no_code() {
        let approvals = Approvals::new();
        let (number, ticket) = open(&approvals, "app_1", start());
        approvals.deny(&number, at("2026-03-01T10:01:00Z"));
        let Page::Leave { to } = approvals.page(&ticket, ISSUER, at("2026-03-01T10:01:03Z")).unwrap() else {
            panic!("the page was not sent on");
        };
        assert_eq!(query(&to, "error").as_deref(), Some("access_denied"));
        assert_eq!(query(&to, "state").as_deref(), Some("st&te"));
        assert_eq!(query(&to, "iss").as_deref(), Some(ISSUER));
        assert_eq!(query(&to, "code"), None);
        assert_eq!(
            approvals.page(&ticket, ISSUER, at("2026-03-01T10:01:04Z")).unwrap(),
            Page::Left(Outcome::Denied)
        );
        assert!(approvals.sweep(at("2026-03-01T10:30:00Z")).is_empty());
    }

    #[test]
    fn an_approved_login_nobody_collects_or_exchanges_is_given_back() {
        // The page never comes by.
        let approvals = Approvals::new();
        let (number, ticket) = open(&approvals, "app_1", start());
        approve(&approvals, &number, "c_1", start());
        assert!(approvals.sweep(at("2026-03-01T10:01:59Z")).is_empty());
        assert_eq!(approvals.sweep(at("2026-03-01T10:02:00Z")), [connection("c_1")]);
        assert_eq!(
            approvals.page(&ticket, ISSUER, at("2026-03-01T10:02:01Z")).unwrap(),
            Page::Left(Outcome::Approved)
        );
        assert_eq!(approvals.look(&number, at("2026-03-01T10:02:01Z")), Look::Handled(Outcome::Approved));
        assert!(approvals.sweep(at("2026-03-01T10:02:01Z")).is_empty(), "given back once");

        // The page comes by, the app never exchanges the code.
        let approvals = Approvals::new();
        let (number, ticket) = open(&approvals, "app_1", start());
        approve(&approvals, &number, "c_2", start());
        let Page::Leave { to } = approvals.page(&ticket, ISSUER, at("2026-03-01T10:00:03Z")).unwrap() else {
            panic!("the page was not sent on");
        };
        let code = query(&to, "code").unwrap();
        assert_eq!(approvals.sweep(at("2026-03-01T10:01:03Z")), [connection("c_2")]);
        assert_eq!(
            approvals.redeem(&code, "app_1", VERIFIER, None, at("2026-03-01T10:01:04Z")),
            Redeemed::Refused
        );
        // In the end nothing is kept.
        approvals.sweep(at("2026-03-01T10:30:00Z"));
        assert_eq!(approvals.len(), 0);
    }

    #[test]
    fn numbers_are_unique_among_all_requests() {
        let approvals = Approvals::new();
        // The draw gives the first number three times: a number that is
        // taken, by a waiting request or by a remembered one, is drawn again.
        let mut drawn = ["111111", "111111", "222222", "111111", "222222", "333333"].into_iter();
        let mut open = |client: &str| {
            let draw = || Ok(drawn.next().unwrap().to_string());
            match approvals.open_with(ask(client), ten_minutes(), start(), draw).unwrap() {
                Opened::Waits { number, .. } => number,
                other => panic!("the request was not taken: {other:?}"),
            }
        };
        assert_eq!(open("app_1"), "111111");
        assert_eq!(open("app_2"), "222222");
        approvals.deny("111111", start());
        assert_eq!(open("app_3"), "333333", "a handled number is not given again while it is remembered");
    }

    #[test]
    fn a_flood_fills_the_list_and_no_further_and_never_pushes_out_a_waiting_request() {
        let approvals = Approvals::new();
        let (mine, my_ticket) = open(&approvals, "app_mine", start());
        // Many apps, each with as many requests as it can hold.
        let mut opened = 1;
        for app in 0..100 {
            for _ in 0..5 {
                if let Opened::Waits { .. } =
                    approvals.open(ask(&format!("app_{app}")), ten_minutes(), start()).unwrap()
                {
                    opened += 1;
                }
            }
        }
        assert_eq!(opened, MAX_WAITING, "what was refused took no place");
        assert_eq!(approvals.waiting(start()).len(), MAX_WAITING);
        assert_eq!(approvals.len(), MAX_WAITING, "memory does not grow with the flood");
        assert_eq!(approvals.open(ask("app_late"), ten_minutes(), start()).unwrap(), Opened::Full);
        // The person's own request is still there and can be approved.
        assert!(matches!(approvals.page(&my_ticket, ISSUER, start()).unwrap(), Page::Wait(_)));
        assert!(matches!(approve(&approvals, &mine, "c_1", start()), Approval::Approved(_)));
        // Which makes room for one more.
        assert!(matches!(
            approvals.open(ask("app_late"), ten_minutes(), start()).unwrap(),
            Opened::Waits { .. }
        ));
    }

    #[test]
    fn a_request_whose_lifetime_is_over_takes_no_place_any_more() {
        let approvals = Approvals::new();
        for app in 0..MAX_WAITING {
            open(&approvals, &format!("app_{app}"), start());
        }
        assert_eq!(
            approvals.open(ask("app_late"), ten_minutes(), at("2026-03-01T10:09:59Z")).unwrap(),
            Opened::Full
        );
        // Nobody swept: the places are free all the same once the time is over.
        let late = at("2026-03-01T10:10:00Z");
        assert!(matches!(
            approvals.open(ask("app_late"), ten_minutes(), late).unwrap(),
            Opened::Waits { .. }
        ));
        assert_eq!(approvals.waiting(late).len(), 1);
        assert_eq!(approvals.len(), 1);
    }

    #[test]
    fn one_app_holds_its_share_only_and_nothing_that_waits_is_pushed_out() {
        let approvals = Approvals::new();
        let (first, first_ticket) = open(&approvals, "app_1", start());
        let (second, _) = open(&approvals, "app_1", start());
        let (third, _) = open(&approvals, "app_1", start());
        let (other, _) = open(&approvals, "app_2", start());
        // Whoever knows the app's id can ask in its name; it gets nowhere,
        // and the requests that wait stay as they are.
        for _ in 0..10 {
            assert_eq!(approvals.open(ask("app_1"), ten_minutes(), start()).unwrap(), Opened::TooManyOfAsker);
        }
        let waiting: Vec<String> = approvals.waiting(start()).into_iter().map(|w| w.number).collect();
        assert_eq!(waiting, [first.clone(), second, third, other]);
        assert!(matches!(approvals.page(&first_ticket, ISSUER, start()).unwrap(), Page::Wait(_)));

        // A place becomes free by a decision or by time, and by nothing else.
        approvals.deny(&first, start());
        assert!(matches!(
            approvals.open(ask("app_1"), ten_minutes(), start()).unwrap(),
            Opened::Waits { .. }
        ));
        assert_eq!(approvals.open(ask("app_1"), ten_minutes(), start()).unwrap(), Opened::TooManyOfAsker);
        let late = at("2026-03-01T10:10:00Z");
        assert!(matches!(approvals.open(ask("app_1"), ten_minutes(), late).unwrap(), Opened::Waits { .. }));
    }

    #[test]
    fn an_approval_is_for_the_request_that_was_seen_not_for_whatever_has_its_number_now() {
        let approvals = Approvals::new();
        let mut drawn = ["111111", "111111"].into_iter();
        let mut open_as = |client: &str, now: DateTime<Utc>| {
            let draw = || Ok(drawn.next().unwrap().to_string());
            assert!(matches!(
                approvals.open_with(ask(client), ten_minutes(), now, draw).unwrap(),
                Opened::Waits { .. }
            ));
        };
        // A person looks at the request under 111111 ...
        open_as("app_seen", start());
        let seen_id = seen(&approvals, "111111");
        assert!(seen_id.starts_with("r_") && seen_id.len() == 18, "{seen_id}");
        // ... it runs out, and another request is given the same number.
        let later = at("2026-03-01T10:10:00Z");
        open_as("app_other", later);
        let other_id = seen(&approvals, "111111");
        assert_ne!(seen_id, other_id);

        let made = std::cell::Cell::new(0);
        let make = |_: &Ask| {
            made.set(made.get() + 1);
            Ok::<_, ()>(connection("c_1"))
        };
        assert_eq!(approvals.approve("111111", &seen_id, later, make), Ok(Approval::Changed));
        assert_eq!(approvals.approve("111111", "", later, make), Ok(Approval::Changed));
        assert_eq!(made.get(), 0, "nothing was made for a request nobody looked at");
        assert!(matches!(approvals.look("111111", later), Look::Waiting(ref w) if w.id == other_id));
        // Looked at again, it can be approved.
        assert!(matches!(approvals.approve("111111", &other_id, later, make), Ok(Approval::Approved(_))));
    }

    #[test]
    fn handled_requests_are_remembered_for_a_while_and_not_without_end() {
        let approvals = Approvals::new();
        for round in 0..(MAX_HANDLED + 20) {
            let (number, _) = open(&approvals, &format!("app_{round}"), start());
            approvals.deny(&number, start());
            approvals.sweep(start());
            assert!(approvals.len() <= MAX_HANDLED, "{}", approvals.len());
        }
        assert_eq!(approvals.len(), MAX_HANDLED);
        approvals.sweep(at("2026-03-01T10:10:00Z"));
        assert_eq!(approvals.len(), 0, "and then forgotten");
    }

    #[test]
    fn a_join_key_that_may_still_be_collected_is_not_forgotten_to_make_room() {
        let approvals = Approvals::new();
        let join = Ask::Join(JoinAsk { host: "mb".to_string() });
        let Ok(Opened::Waits { number, ticket }) = approvals.open(join, ten_minutes(), start()) else {
            panic!("the request to join was not taken");
        };
        let id = seen(&approvals, &number);
        assert!(matches!(approve(&approvals, &number, "c_join", start()), Approval::Approved(_)));
        assert!(approvals.keep_join_key(&id, Secret::new("tnw_join")));
        assert!(matches!(approvals.collect_join(&ticket, start()), Collected::Approved { .. }));
        // More requests are handled than are remembered, all within the
        // time in which the key may be asked for again.
        for round in 0..(MAX_HANDLED + 20) {
            let (number, _) = open(&approvals, &format!("app_{round}"), start());
            approvals.deny(&number, start());
            approvals.sweep(start());
        }
        let again = approvals.collect_join(&ticket, start());
        assert!(matches!(again, Collected::Approved { .. }), "its answer may have been lost: {again:?}");
        assert!(approvals.len() <= MAX_HANDLED + 1, "{}", approvals.len());
    }

    #[test]
    fn an_address_keeps_the_query_it_has() {
        assert_eq!(
            with_query("https://a.example/back", &[("code", "c d")]),
            "https://a.example/back?code=c+d"
        );
        assert_eq!(
            with_query("https://a.example/back?x=1", &[("code", "c"), ("state", "a&b=c")]),
            "https://a.example/back?x=1&code=c&state=a%26b%3Dc"
        );
    }
}
