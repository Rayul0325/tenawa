//! The bridge of a channel: the part of `tenawa mcp --channel <name>` that
//! waits at the service for the alerts of a `channel` target and writes each
//! one to the agent that started it, as the notification
//! `notifications/claude/channel` (a Claude Code preview feature).
//!
//! It asks the service over the inside channel with `channel_next` (the
//! service holds the question for at most 25 s and answers `nothing` when
//! nothing came: then it asks again), writes what it is given, and says
//! `channel_ack` for that hand-over. A text that could not be written is not
//! acknowledged: the service then counts the delivery as not made and the
//! alert is tried again.
//!
//! One bridge waits under a name. A bridge that is told `taken`, or that
//! cannot reach the service, asks again after a time that grows up to a
//! limit ([`Backoff`]): a bridge started again quickly gets its name back as
//! soon as the old one's wait at the service has run out, and a bridge that
//! was started before the service attaches when the service comes.
//!
//! What the bridge says about where it runs (`HC_TERMINAL_ID`,
//! `HC_TERMINAL_SOCKET`, which `main` read once and handed down) goes with
//! every question; the service decides whether this is a place for the
//! channel ([`crate::meeting::Meeting::refusal`]).

use crate::channel::Client;
use crate::lang::Lang;
use crate::meeting::{Next, OP_CHANNEL_ACK, OP_CHANNEL_NEXT, Why};
use rmcp::model::{CustomNotification, ServerNotification};
use rmcp::{Peer, RoleServer};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_core::ErrorCode;
use tokio::sync::mpsc::UnboundedSender;

/// The method of the notification Claude Code takes for a channel event.
pub const CHANNEL_METHOD: &str = "notifications/claude/channel";
/// The capability a server declares to be a channel.
pub const CHANNEL_CAPABILITY: &str = "claude/channel";

/// How long the bridge waits before it asks again the first time.
pub const RETRY_FIRST: Duration = Duration::from_millis(250);
/// The longest it waits before it asks again.
pub const RETRY_CAP: Duration = Duration::from_secs(5);

/// How long a bridge waits before asking again, growing from
/// [`RETRY_FIRST`] to [`RETRY_CAP`] while nothing works, and from the start
/// again after something did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Backoff {
    failures: u32,
}

impl Backoff {
    pub fn new() -> Backoff {
        Backoff::default()
    }

    /// The time to wait now (and the one after it grows).
    pub fn pause(&mut self) -> Duration {
        let factor = 1u32.checked_shl(self.failures).unwrap_or(u32::MAX);
        self.failures = self.failures.saturating_add(1);
        RETRY_FIRST.checked_mul(factor).unwrap_or(RETRY_CAP).min(RETRY_CAP)
    }

    /// Something worked: start from the short time again.
    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

/// What the probe at the start found out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// The service looked at where this runs and has nothing against it.
    Ready,
    /// The channel is not switched on here.
    Refused(Why),
    /// The service could not be asked (it is not running, or it went away):
    /// the bridge tries again by itself when it runs.
    Unknown,
    /// The service answers, and does not know the operation: it is of a
    /// version older than this program. Not switched on; the tools work.
    OldService,
}

/// The one line that says why a channel is not switched on.
pub fn why_words(why: Why, lang: Lang) -> &'static str {
    match why {
        Why::InsideEngine => lang.pick(
            "the channel is not switched on: this runs inside the engine of this computer, so use a terminal target there (the tools work as always)",
            "채널을 켜지 않았습니다: 이 프로그램은 이 컴퓨터의 엔진 안에서 돌고 있습니다. 엔진 안에서는 terminal 보낼 곳을 쓰세요 (도구는 평소대로 됩니다)",
        ),
        Why::TerminalGone => lang.pick(
            "the channel is not switched on: the environment names a terminal of an engine that cannot be found, so it cannot be told whether this runs inside the engine (the tools work as always)",
            "채널을 켜지 않았습니다: 환경이 가리키는 터미널의 엔진을 찾을 수 없어, 엔진 안인지 알 수 없습니다 (도구는 평소대로 됩니다)",
        ),
        Why::Joined => lang.pick(
            "the channel is not switched on: this computer is joined to a main computer, and a channel works on the main computer only (the tools work as always)",
            "채널을 켜지 않았습니다: 이 컴퓨터는 대표 컴퓨터에 합류해 있고, 채널은 대표 컴퓨터에서만 됩니다 (도구는 평소대로 됩니다)",
        ),
    }
}

/// The one line that says that the service is of an older version.
pub fn old_service_words(lang: Lang) -> &'static str {
    lang.pick(
        "the channel is not switched on: the tenawa service of this computer is of an older version that does not know channels; start the service of this version (the tools work as always)",
        "채널을 켜지 않았습니다: 이 컴퓨터의 tenawa 서비스가 채널을 모르는 옛 버전입니다. 이 버전의 서비스를 다시 켜세요 (도구는 평소대로 됩니다)",
    )
}

/// What the bridge says about itself while it runs, once for each change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Attached,
    Taken,
    Refused(Why),
    NoService,
    OldService,
}

/// The bridge of one channel name.
#[derive(Debug, Clone)]
pub struct Bridge {
    client: Client,
    name: String,
    terminal: Option<String>,
    terminal_socket: Option<String>,
    lang: Lang,
    notices: Option<UnboundedSender<String>>,
}

impl Bridge {
    /// A bridge under `name` that asks the service through `client`, and runs
    /// in the terminal `terminal` whose engine socket is `terminal_socket`
    /// (both from the environment, when it names them).
    pub fn new(
        client: Client,
        name: impl Into<String>,
        terminal: Option<String>,
        terminal_socket: Option<String>,
        lang: Lang,
    ) -> Bridge {
        Bridge { client, name: name.into(), terminal, terminal_socket, lang, notices: None }
    }

    /// Lines the bridge has to say while it runs go here.
    pub fn say_to(mut self, notices: UnboundedSender<String>) -> Bridge {
        self.notices = Some(notices);
        self
    }

    /// The name this bridge waits under.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn params(&self, probe: bool) -> Value {
        json!({
            "name": self.name,
            "terminal": self.terminal,
            "terminal_socket": self.terminal_socket,
            "probe": probe,
        })
    }

    /// Ask the service once whether the channel can be switched on here,
    /// without waiting under the name.
    pub async fn probe(&self) -> Probe {
        match self.client.request(OP_CHANNEL_NEXT, self.params(true)).await {
            Ok(answer) => match Next::from_json(&answer) {
                Some(Next::Refused(why)) => Probe::Refused(why),
                Some(Next::Ready) => Probe::Ready,
                _ => Probe::Unknown,
            },
            // The name was checked before the question was put: what the
            // service refuses as invalid is the question itself.
            Err(error) if error.code == ErrorCode::InvalidInput => Probe::OldService,
            Err(_) => Probe::Unknown,
        }
    }

    fn say(&self, line: &str) {
        if let Some(notices) = &self.notices {
            let _ = notices.send(line.to_string());
        }
    }

    fn stand(&self, standing: &mut Option<Standing>, now: Standing) {
        let before = standing.replace(now);
        // Nothing to say about the first time it waits, or about waiting still.
        if before == Some(now) || (now == Standing::Attached && before.is_none()) {
            return;
        }
        let line = match now {
            Standing::Attached => self
                .lang
                .pick("the channel waits at the service for alerts", "채널이 서비스에서 알림을 기다립니다")
                .to_string(),
            Standing::Taken => self
                .lang
                .pick(
                    "another bridge waits under this channel name: asking again until it is gone",
                    "같은 채널 이름 아래서 다른 다리가 기다립니다: 사라질 때까지 다시 묻습니다",
                )
                .to_string(),
            Standing::Refused(why) => why_words(why, self.lang).to_string(),
            Standing::OldService => old_service_words(self.lang).to_string(),
            Standing::NoService => self
                .lang
                .pick(
                    "the tenawa service cannot be reached: asking again until it is there",
                    "tenawa 서비스에 닿지 않습니다: 닿을 때까지 다시 묻습니다",
                )
                .to_string(),
        };
        self.say(&line);
    }

    /// Wait for alerts and write them to `peer`, for as long as the bridge
    /// runs: the future does not end by itself.
    pub async fn run(self, peer: Peer<RoleServer>) {
        let mut backoff = Backoff::new();
        let mut standing = None;
        loop {
            match self.client.request(OP_CHANNEL_NEXT, self.params(false)).await {
                Ok(answer) => match Next::from_json(&answer) {
                    Some(Next::Alert { id, text }) => {
                        self.stand(&mut standing, Standing::Attached);
                        backoff.reset();
                        self.write(&peer, id, &text).await;
                    }
                    Some(Next::Nothing) => {
                        self.stand(&mut standing, Standing::Attached);
                        backoff.reset();
                    }
                    Some(Next::Taken) => {
                        self.stand(&mut standing, Standing::Taken);
                        tokio::time::sleep(backoff.pause()).await;
                    }
                    Some(Next::Refused(why)) => {
                        self.stand(&mut standing, Standing::Refused(why));
                        tokio::time::sleep(backoff.pause()).await;
                    }
                    Some(Next::Ready) | None => tokio::time::sleep(backoff.pause()).await,
                },
                Err(error) => {
                    if error.code == ErrorCode::ServerUnreachable {
                        self.stand(&mut standing, Standing::NoService);
                    } else if error.code == ErrorCode::InvalidInput {
                        self.stand(&mut standing, Standing::OldService);
                    }
                    tokio::time::sleep(backoff.pause()).await;
                }
            }
        }
    }

    /// Write the text of hand-over `id` to the agent, and acknowledge it when
    /// it was written. The notification carries the text as it was handed
    /// over and one fixed pair in `meta`: nothing of a session.
    pub(crate) async fn write(&self, peer: &Peer<RoleServer>, id: u64, text: &str) {
        let params = json!({"content": text, "meta": {"origin": "tenawa"}});
        let notification =
            ServerNotification::CustomNotification(CustomNotification::new(CHANNEL_METHOD, Some(params)));
        let written = peer.send_notification(notification).await.is_ok();
        self.acknowledge_if(id, written).await;
    }

    /// Say `channel_ack` for hand-over `id`, but only when its text was
    /// written: for a text that was not, the service must find the delivery
    /// not made.
    pub(crate) async fn acknowledge_if(&self, id: u64, written: bool) {
        if written {
            let _ = self.client.request(OP_CHANNEL_ACK, json!({"id": id})).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_before_asking_again_grows_to_its_limit_and_starts_over_after_a_success() {
        let mut backoff = Backoff::new();
        let waits: Vec<Duration> = (0..8).map(|_| backoff.pause()).collect();
        let millis: Vec<u128> = waits.iter().map(Duration::as_millis).collect();
        assert_eq!(millis, [250, 500, 1000, 2000, 4000, 5000, 5000, 5000]);
        backoff.reset();
        assert_eq!(backoff.pause(), RETRY_FIRST);
        // It never overflows, however long nothing works.
        let mut backoff = Backoff { failures: u32::MAX };
        assert_eq!(backoff.pause(), RETRY_CAP);
        assert_eq!(backoff.pause(), RETRY_CAP);
    }

    #[test]
    fn every_reason_is_said_in_both_languages_and_names_what_still_works() {
        for why in [Why::InsideEngine, Why::TerminalGone, Why::Joined] {
            let (en, ko) = (why_words(why, Lang::En), why_words(why, Lang::Ko));
            assert!(en.is_ascii() && !ko.is_ascii(), "{why:?}");
            assert!(en.contains("tools work as always"), "{en}");
            assert!(!en.contains('\n') && !ko.contains('\n'));
        }
        assert!(why_words(Why::InsideEngine, Lang::En).contains("terminal target"));
    }
}
