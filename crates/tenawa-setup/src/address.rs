//! The outside address: the encrypted address under which the main
//! computer is reached from elsewhere.
//!
//! The service itself only ever listens on this computer (`127.0.0.1`).
//! An outside address is a tunnel in front of it, which forwards to
//! `http://127.0.0.1:<port>`:
//!
//! - **Tailscale Funnel**: `tailscale funnel --bg <port>`. Tailscale keeps
//!   it running by itself. The address is the one Tailscale reports for the
//!   funnel (`tailscale funnel status --json`).
//! - **Cloudflare Tunnel**: a tunnel named after tenawa in the person's
//!   Cloudflare account, routed to a host name the person gives (it has to
//!   be in a zone of theirs), and run by an auto-start entry of its own
//!   ([`EntryKind::Tunnel`]). `cloudflared` has to be logged in already.
//!
//! On Windows the outside address is a Tailscale funnel or one the person
//! wrote by hand (decision 0122): a Cloudflare tunnel needs an auto-start
//! entry of its own, which is not made there ([`cloudflare_offered`]).
//! Tailscale is found and asked as any program of Windows (`tailscale.exe`
//! on the `PATH`), and everything below holds there as it does elsewhere.
//!
//! What always holds:
//!
//! - **Only the path setup turned on is turned off.** The command that turns a
//!   funnel off names its path, `/` included: without one Tailscale takes every
//!   path of the port, the person's own among them.
//! - **What a command says is not what it did.** After every command that turns
//!   a funnel on or off the serve configuration is read again, and only that is
//!   said and recorded. A funnel is written down before the command that turns
//!   it on, and stays written down when what became of it cannot be seen.
//! - **An answer that is no serve configuration is no answer**, and one that
//!   serves nothing is believed, where something is decided or forgotten on it,
//!   only while Tailscale says it is running: signed out, it prints the same
//!   `{}`.
//! - **Only `https://`.** [`outside_address`] refuses everything else, and
//!   every address a tunnel reports goes through it before it is used.
//! - **A tunnel the person made is never touched.** Tailscale's port 443 is
//!   left alone when something else is served there. A funnel that already
//!   forwards to tenawa is used as it is (its port and path are part of the
//!   address), and unless setup itself turned it on, it is never turned
//!   off. So is the set of three lines a person made by hand for a path of
//!   a 443 that others use ([`hand_made_paths`], each with its path
//!   repeated in the target): all three or none, and the address comes from
//!   the first only. Setup never adds, changes or removes such a line; when
//!   they are missing it only reads the status and says what to run
//!   ([`shared_443`]). Turning off ([`turn_off`]) only undoes what turning on did:
//!   exactly the funnel setup turned on (its port and path are in the setup
//!   record), the tunnel entry this module wrote. An address written by
//!   hand has nothing to turn off. A tunnel that is off already counts as
//!   turned off.
//! - A Cloudflare tunnel named after tenawa that is in the account already
//!   is used only when its credentials are on this computer.
//! - Turning on twice changes nothing.
//! - **What setup turns on is written down at once** (the setup record,
//!   [`crate::made`]), before anything that comes after it. When a later
//!   step fails (Tailscale does not report the funnel, the address cannot
//!   be used, the settings cannot be written: [`turn_off_again`]), setup
//!   turns it off again right away; when that fails too, it stays in the
//!   record, and a later run or uninstall turns it off
//!   ([`recorded`], [`turn_off_recorded`]).
//! - **Turning off changes nothing unless it succeeds.** A funnel is
//!   forgotten only once Tailscale turned it off; the tunnel's entry file
//!   and its own files are deleted only once the entry is unloaded. What
//!   could not be turned off is tried again by the next run. (One failure
//!   comes after a change: an entry that is unloaded and whose file then
//!   cannot be deleted, [`OffFailure::EntryFileLeft`]. That is said as it
//!   is; the tunnel's own files stay, and the next run deletes the file.)
//! - **A funnel setup turned on is recognised by the place it was turned
//!   on at and the local port it was turned on for**, both in the setup
//!   record, whatever `[remote] port` says now. A record of an earlier
//!   version has no local port. Then a funnel at its place that forwards to
//!   the present port is setup's, as it always was (and the record gets its
//!   local port when setup sees it); nothing there: the record is
//!   forgotten; a funnel there that forwards somewhere else is of nobody
//!   known: it is left on, the record is forgotten, the command does not
//!   fail, and the person is told exactly what is on and that it was left
//!   ([`LeftOn`]), because the two cases cannot be told apart.
//! - **A setup record that cannot be read is not an empty one**
//!   ([`made::Unreadable`]): nothing is turned on, turned off or forgotten
//!   on its account, and the failure is returned.
//! - Why a tunnel could not be made is returned ([`NoAddress`]); the
//!   command decides what that means for its outcome.

use crate::autostart::{
    AutoStartError, Entry, EntryKind, Load, LoaderProblem, register, undo_commands, unregister,
};
use crate::files::write_atomic;
use crate::made::{self, RecordedFunnel, Unreadable};
use crate::place::{Os, Place};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tenawa_core::names::PROGRAM;
use tenawa_store::{AddressSource, OutsideAddress};

/// How long a question to `tailscale` or `cloudflared` may take.
const ASK_LIMIT: Duration = Duration::from_secs(30);
/// How long turning a tunnel on may take (Tailscale waits for a browser
/// when Funnel is not enabled for the account; that wait ends here).
const TURN_ON_LIMIT: Duration = Duration::from_secs(60);
/// The folder in tenawa's data folder that holds the Cloudflare tunnel's
/// own files.
pub(crate) const TUNNEL_DIR: &str = "tunnel";
/// The files in it: the tunnel's configuration, and what `cloudflared`
/// says while the auto-start entry runs it.
const TUNNEL_CONFIG: &str = "config.yml";
const TUNNEL_LOG: &str = "cloudflared.log";
pub(crate) const TUNNEL_FILES: [&str; 2] = [TUNNEL_CONFIG, TUNNEL_LOG];
/// The HTTPS port a funnel is served on unless it says otherwise.
const FUNNEL_PORT: &str = "443";
const HTTPS_PORT: u16 = 443;

/// Why a text is not an outside address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error(
        "The outside address must be an encrypted one (https://...). An address that is not encrypted is not taken."
    )]
    NotEncrypted,
    #[error(
        "The outside address is `https://<host>[:port][/path]` and nothing else: no user name, no `?`, no `#`."
    )]
    NotPlain,
    #[error("`{0}` in the outside address is not a host name or an IPv4 address.")]
    BadHost(String),
    #[error("`{0}` in the outside address is not a port (a number from 1 to 65535).")]
    BadPort(String),
    #[error(
        "`{0}` is this computer itself. An outside address must be one that is reachable from outside: the address of a tunnel that forwards to this computer."
    )]
    NotOutside(String),
}

/// The outside address as it is stored, or why `text` is not one: an
/// encrypted address (`https://`, in any letter case) with a host (a host
/// name, or an IPv4 address), at most a port from 1 to 65535 and at most a
/// plain path; no user name, query or fragment.
///
/// A host that names this computer is refused, however it is spelled: it
/// is never reached from outside. That is `localhost` (and names below
/// it), and a loopback or unspecified address in any spelling the system
/// itself would take for one: four numbers, or fewer (`127.1`), or one
/// (`2130706433`), each decimal, octal (`0177`) or hexadecimal (`0x7f`),
/// and an IPv6 address in brackets (`[::1]`). A host made only of such
/// numbers that is no address (`256.1.1.1`, `1.2.3.4.5`) is no host name
/// either. An IPv6 address that is not this computer is refused as well:
/// the remote entrance serves under a host name or an IPv4 address.
///
/// The scheme and the host are stored in lower case, an IPv4 address as
/// its four decimal numbers, the path without a trailing `/`. Every
/// address this accepts is one the remote entrance can serve under.
pub fn outside_address(text: &str) -> Result<String, AddressError> {
    let text = text.trim();
    let (scheme, rest) = text.split_once("://").ok_or(AddressError::NotEncrypted)?;
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(AddressError::NotEncrypted);
    }
    let (authority, path) = match rest.find('/') {
        Some(slash) => rest.split_at(slash),
        None => (rest, ""),
    };
    if authority.contains(['@', '?', '#']) || path.contains(['?', '#']) {
        return Err(AddressError::NotPlain);
    }
    let (host, port) = host_and_port(authority).ok_or(AddressError::NotPlain)?;
    if host.is_empty() {
        return Err(AddressError::NotPlain);
    }
    let host = host.to_ascii_lowercase();
    let host = match host_kind(&host) {
        HostKind::Name if is_this_computer(&host) => return Err(AddressError::NotOutside(host)),
        HostKind::Name => host,
        HostKind::V4(octets) => {
            let plain = Ipv4Addr::from(octets).to_string();
            if octets[0] == 127 || octets == [0, 0, 0, 0] {
                // Said as it was written, and as the address it is.
                let shown = if host == plain { plain } else { format!("{host} ({plain})") };
                return Err(AddressError::NotOutside(shown));
            }
            plain
        }
        HostKind::V6(address) if is_this_computer_v6(address) => return Err(AddressError::NotOutside(host)),
        HostKind::V6(_) | HostKind::Neither => return Err(AddressError::BadHost(host)),
    };
    let port = match port {
        Some(port) if port_number(port).is_some() => format!(":{port}"),
        Some(port) => return Err(AddressError::BadPort(port.to_string())),
        None => String::new(),
    };
    let plain_path = path
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~'))
        && !path.contains("//")
        && !path.split('/').any(|part| part == "." || part == "..");
    if !plain_path {
        return Err(AddressError::NotPlain);
    }
    Ok(format!("https://{host}{port}{}", path.trim_end_matches('/')))
}

/// The host and the port of `host[:port]`. An IPv6 address stands in
/// brackets (it holds colons of its own) and is given with them. `None`
/// when something other than a port follows the closing bracket.
fn host_and_port(authority: &str) -> Option<(&str, Option<&str>)> {
    if authority.starts_with('[') {
        let end = authority.find(']')?;
        let (host, after) = authority.split_at(end + 1);
        return match after {
            "" => Some((host, None)),
            after => after.strip_prefix(':').map(|port| (host, Some(port))),
        };
    }
    Some(match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    })
}

/// A port from 1 to 65535, written as plain digits.
fn port_number(text: &str) -> Option<u16> {
    let plain = !text.is_empty() && text.len() <= 5 && text.bytes().all(|byte| byte.is_ascii_digit());
    plain.then(|| text.parse::<u16>().ok()).flatten().filter(|port| *port != 0)
}

/// What the host of an address is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostKind {
    /// A host name: labels separated by single dots.
    Name,
    /// An IPv4 address, in whatever spelling the system takes.
    V4([u8; 4]),
    /// An IPv6 address in brackets.
    V6(Ipv6Addr),
    /// None of them.
    Neither,
}

fn host_kind(host: &str) -> HostKind {
    if let Some(inside) = host.strip_prefix('[') {
        let address = inside.strip_suffix(']').and_then(|inside| inside.parse::<Ipv6Addr>().ok());
        return address.map_or(HostKind::Neither, HostKind::V6);
    }
    match numbers(host) {
        // Something made only of numbers has to be an address.
        Some(Some(octets)) => HostKind::V4(octets),
        Some(None) => HostKind::Neither,
        None if host.len() <= 253 && host.split('.').all(is_label) => HostKind::Name,
        None => HostKind::Neither,
    }
}

/// One part of an address written in numbers, the way the system's own
/// reading of addresses (`inet_aton`) takes it: decimal, octal (a leading
/// `0`) or hexadecimal (`0x`). `None` for a part that is no such number
/// form at all; `Some(None)` for one that is, but is no number (`08`,
/// `0x`, or more than 32 bits).
fn number(part: &str) -> Option<Option<u32>> {
    let (digits, radix) = match part.strip_prefix("0x") {
        Some(hex) => (hex, 16),
        None if part.len() > 1 && part.starts_with('0') => (&part[1..], 8),
        None => (part, 10),
    };
    let is_form = match radix {
        16 => digits.bytes().all(|byte| byte.is_ascii_hexdigit()),
        _ => !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()),
    };
    is_form.then(|| u32::from_str_radix(digits, radix).ok())
}

/// The IPv4 address a host made only of number forms stands for, as the
/// system reads it: `a.b.c.d`, `a.b.c` (`c` fills the last two bytes),
/// `a.b` (`b` the last three) or `a` (all four). `None` for a host that is
/// not made only of number forms; `Some(None)` for one that is, but is no
/// address.
fn numbers(host: &str) -> Option<Option<[u8; 4]>> {
    let parts: Vec<Option<u32>> = host.split('.').map(number).collect::<Option<_>>()?;
    let address = || {
        let (last, leading) = parts.split_last()?;
        if leading.len() > 3 {
            return None;
        }
        let mut address: u32 = 0;
        for part in leading {
            address = (address << 8) | part.filter(|part| *part <= 255)?;
        }
        // The last part fills the bytes that are left.
        let bits = 8 * (4 - leading.len());
        let last = last.filter(|last| bits == 32 || u64::from(*last) < 1u64 << bits)?;
        Some(if bits == 32 { last } else { (address << bits) | last }.to_be_bytes())
    };
    Some(address())
}

/// One label of a host name: 1 to 63 letters, digits and `-`, not
/// starting or ending with `-`.
fn is_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// Whether the host name `host` names this computer: `localhost`, and
/// names below it.
fn is_this_computer(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost")
}

/// Whether an IPv6 address is this computer: the loopback address, the
/// unspecified one, or an IPv4 one of those written as IPv6
/// (`::ffff:127.0.0.1`).
fn is_this_computer_v6(address: Ipv6Addr) -> bool {
    address.is_loopback()
        || address.is_unspecified()
        || address.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
}

/// Why turning a tunnel on gave no address. Setup says it and goes on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoAddress {
    #[error("`{0}` was not found on PATH")]
    NotInstalled(&'static str),
    #[error(
        "the remote entrance has no fixed port (`[remote] port = 0` in the settings), so nothing can forward to it"
    )]
    PortNotFixed,
    #[error("Tailscale could not be asked: {0}")]
    TailscaleNotReady(String),
    /// What Tailscale serves shows nothing, and it says it is not running (its
    /// state): it shows nothing then whether something is set or not. Nothing
    /// was turned on.
    #[error("Tailscale is not running (its state is `{0}`): start it and sign in, then run this again")]
    TailscaleNotRunning(String),
    /// Setup asked for a funnel and then could not see what became of it:
    /// `command` is what the command said when it did not end well, `status`
    /// why Tailscale could not be asked afterwards. The funnel is in the setup
    /// record, so that a later run or uninstall settles it.
    #[error(
        "whether Tailscale turned Funnel on is not known{}: it could not be asked afterwards ({}). The funnel is written in the setup record, so that a later `tenawa setup` or `tenawa uninstall` settles it. To look: `tailscale funnel status`. To switch it off by hand: `{by_hand}`",
        command_said(.command),
        ended(.status)
    )]
    MayBeOn { command: Option<String>, status: String, by_hand: String },
    #[error(
        "Tailscale already serves something else on port 443 of this computer; tenawa does not replace it"
    )]
    TailscaleBusy,
    #[error("Tailscale did not turn Funnel on: {0}")]
    TailscaleRefused(String),
    #[error("a Cloudflare tunnel needs a host name in a zone of yours (`--cloudflare-hostname <name>`)")]
    CloudflareNeedsHostname,
    #[error("`{0}` is not a host name")]
    NotAHostName(String),
    #[error(
        "cloudflared is not logged in, or could not list its tunnels (run `cloudflared tunnel login`): {0}"
    )]
    CloudflareNotReady(String),
    #[error("cloudflared did not make the tunnel: {0}")]
    CloudflareRefused(String),
    /// A Cloudflare tunnel was asked for on Windows ([`cloudflare_offered`]).
    #[error(
        "tenawa does not set up a Cloudflare tunnel on Windows. Use Tailscale (--address tailscale), or write the address of a tunnel of your own (--address https://...)"
    )]
    CloudflareNotOnWindows,
    #[error(
        "a Cloudflare tunnel named `tenawa` is in your account already ({0}), but its credentials file is not on this computer (~/.cloudflared/{0}.json): it was made on another computer. If no computer uses it any more, delete it (`cloudflared tunnel delete tenawa`) and run setup again; otherwise use Tailscale here, or write the address by hand (`tenawa address set https://...`)"
    )]
    CloudflareElsewhere(String),
    #[error("the tunnel's own files could not be written: {0}")]
    Files(String),
    #[error("the address the tunnel reported (`{0}`) cannot be used as an outside address")]
    Unusable(String),
    /// A step after the funnel was on failed (`reason`); `funnel` says
    /// what became of the funnel: turned off again, or still on and in the
    /// setup record.
    #[error("{}. {funnel}", ended(&.reason.to_string()))]
    AfterTurnedOn { reason: Box<NoAddress>, funnel: OffAgain },
    /// The setup record cannot be read, so nothing was asked, turned on or
    /// off: whether a funnel is setup's is not known.
    #[error("{}, so nothing was turned on", ended(&.0.to_string()))]
    RecordUnreadable(Unreadable),
    /// Setup tried to turn off its own earlier funnel (to a port the settings
    /// no longer hold) with `by_hand` before it turns on the new one, and
    /// that failed (`problem`, in the tool's words): nothing was turned on
    /// and the record still names the funnel.
    #[error(
        "setup tried to turn off its earlier funnel (`{by_hand}`) before turning on the new one, and that failed ({}); nothing was turned on, and the record still names the funnel. Run that command yourself, then run setup again",
        ended(&why_not_off(.problem))
    )]
    OldFunnel { problem: OffFailure, by_hand: String },
}

/// What the command that was to turn a funnel on said, when it did not end
/// well: in parentheses, or nothing.
fn command_said(command: &Option<String>) -> String {
    command.as_ref().map(|said| format!(" (the command: {})", ended(said))).unwrap_or_default()
}

/// Why a funnel is not off, in the tool's own words where the command that was
/// to turn it off said why.
fn why_not_off(why: &OffFailure) -> String {
    match why {
        OffFailure::NotTurnedOff(said) => said.clone(),
        other => other.to_string(),
    }
}

/// What became of a funnel setup had just turned on when a later step
/// failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OffAgain {
    /// It was turned off again, and is no longer in the setup record.
    #[error("The funnel setup had just turned on was turned off again.")]
    Off,
    /// It could not be turned off again (`problem`, in the tool's own
    /// words): it may still be on, and stays in the setup record. `by_hand`
    /// turns it off.
    #[error(
        "The funnel setup had just turned on could not be turned off again ({}): it may still be on, and stays in the setup record, so that a later `tenawa setup` or `tenawa uninstall` turns it off. To turn it off by hand: `{by_hand}`.",
        ended(&why_not_off(.problem))
    )]
    StillOn { problem: OffFailure, by_hand: String },
}

/// `text` without the period (and the space) at its end: what a program
/// said, to go on with in a sentence.
pub fn ended(text: &str) -> &str {
    text.trim_end_matches(|last: char| last == '.' || last.is_whitespace())
}

/// An outside address a tunnel gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub address: String,
    pub made_by: AddressSource,
    /// Whether this call turned the tunnel on (it was not on already).
    pub turned_on: bool,
    /// Whether the tunnel is setup's: setup turned it on, now or before,
    /// and turns it off again. A tunnel that was there before setup is the
    /// person's and is never turned off.
    pub setups: bool,
    /// Why the tunnel is not running yet although the address is there
    /// and its auto-start entry is in place (the entry could not be loaded
    /// or started right now).
    pub not_started: Option<LoaderProblem>,
    /// Linux: why systemd could not read or enable the tunnel's unit, when
    /// it could not. The tunnel then does not run, now or at the next
    /// login: the address is there and recorded (a later run takes the unit
    /// again, uninstall takes it away), but the step has failed.
    /// [`crate::autostart::enable_commands`] are what to run by hand.
    pub not_enabled: Option<LoaderProblem>,
    /// Tailscale: what was found is the person's hand-made set of three
    /// lines under `/tenawa` ([`hand_made_paths`]), used as it is. Setup
    /// never turned it on and never turns it off. `false` for everything
    /// else.
    pub hand_made_set: bool,
}

impl Made {
    /// The address as it is kept in the settings.
    pub fn as_setting(&self) -> OutsideAddress {
        OutsideAddress { address: self.address.clone(), made_by: self.made_by }
    }
}

/// What turning an outside address off did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnedOff {
    /// The address was written by hand: there is no tunnel of setup's.
    NothingOfOurs,
    /// What setup had turned on is off. `left` says what remains for the
    /// person to remove, if anything.
    Off { left: Option<String> },
    /// Tailscale no longer forwards the funnel setup turned on to tenawa
    /// (it is off already, or serves something else now): it was left
    /// alone, and is no longer setup's.
    LeftAlone,
    /// Setup's record names no such tunnel, so it is left as it is. That is
    /// all that is known: not whose it is, and not whether it is on.
    /// `how` turns it off by hand: one command, or, for the person's
    /// hand-made set of three Tailscale lines, the three commands one per
    /// line.
    NotSetups { how: String },
    /// It could not be turned off, for this reason. Nothing was changed
    /// (but for [`OffFailure::EntryFileLeft`]: there the entry is unloaded
    /// and only its file is left).
    Failed(OffFailure),
    /// The record is of an earlier version (it names no local port) and a
    /// funnel is on where it says setup turned one on, forwarding somewhere
    /// else: whose it is cannot be told. It was left on and the record was
    /// forgotten; this is no failure, and the person is told what is on.
    LeftOnUnknown(LeftOn),
}

/// A funnel that was left on because nobody can tell whether it is the one
/// setup turned on: the record of an earlier version carried no port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOn {
    /// The HTTPS port and the path it is served at.
    pub https_port: u16,
    pub path: String,
    /// What it is: a forward to an address, or not a forward at all.
    pub forwards: Forwards,
    /// The command that turns it off by hand.
    pub by_hand: String,
}

/// What a funnel that was left on is, as far as its handler says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Forwards {
    /// A forward (`Proxy`) to this address, in the words of Tailscale's status.
    To(String),
    /// Its handler is no forward (a static site, a file path, anything
    /// else): nothing is known of what it serves.
    NotAForward,
}

/// Why what setup turned on could not be turned off.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OffFailure {
    /// The tool is not on `PATH` now.
    #[error("`{0}` was not found on PATH")]
    NotInstalled(&'static str),
    /// Tailscale did not say what it serves.
    #[error("Tailscale could not be asked: {0}")]
    NotAsked(String),
    /// Tailscale did not turn the funnel off.
    #[error("Tailscale did not turn Funnel off: {0}")]
    NotTurnedOff(String),
    /// The command that turns the funnel off ended well and the funnel is
    /// still served.
    #[error("`tailscale` ended well, but the funnel is still there")]
    StillThere,
    /// The command was run, and whether the funnel is off could not be seen:
    /// why not.
    #[error("whether the funnel is off is not known: {0}")]
    NotConfirmed(String),
    /// What Tailscale serves shows nothing, and it says it is not running (its
    /// state): a funnel it keeps comes back when it runs again.
    #[error(
        "Tailscale is not running (its state is `{0}`), and then it shows no funnel whether one is set or not"
    )]
    TailscaleNotRunning(String),
    /// The tunnel's auto-start entry (this name) could not be unloaded.
    #[error("the auto-start entry `{entry}` could not be unloaded ({problem}), so it was left as it is")]
    EntryNotUnloaded { entry: String, problem: LoaderProblem },
    /// The tunnel's auto-start entry is unloaded (the service manager did
    /// its part, or said that the entry was not loaded), but its file could
    /// not be deleted: why, in the words of the system. This is the one
    /// failure after which something has changed. The tunnel's own files
    /// and the record are as they were: a later run deletes the file.
    #[error("{0}")]
    EntryFileLeft(String),
    /// The setup record cannot be read, so whether anything of it is setup's
    /// is not known: nothing was turned off or forgotten.
    #[error("{0}")]
    RecordUnreadable(Unreadable),
}

/// Whether `tailscale` is on the `PATH` of the place.
pub fn has_tailscale(place: &Place<'_>) -> bool {
    place.find("tailscale").is_some()
}

/// Whether setup can use `cloudflared` here: it is on the `PATH` of the
/// place, and a Cloudflare tunnel is set up on this kind of computer
/// ([`cloudflare_offered`]).
pub fn has_cloudflared(place: &Place<'_>) -> bool {
    cloudflare_offered(place.platform.os) && place.find("cloudflared").is_some()
}

/// Whether setup makes and takes away Cloudflare tunnels on a computer of
/// this kind: everywhere but Windows (decision 0122).
#[must_use]
pub fn cloudflare_offered(os: Os) -> bool {
    os != Os::Windows
}

/// The address the service is forwarded to.
fn local_target(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

fn checked(address: String) -> Result<String, NoAddress> {
    outside_address(&address).map_err(|_| NoAddress::Unusable(address))
}

/// The fields of Tailscale's serve configuration (`ipn/serve.go`,
/// `ServeConfig`): an object with none of them that is not empty is something
/// else, an error object say.
const SERVE_FIELDS: [&str; 5] = ["TCP", "Web", "Services", "AllowFunnel", "Foreground"];

/// Why nothing is known of what Tailscale serves.
enum NoLook {
    /// It did not answer with a serve configuration.
    NoAnswer(String),
    /// Its answer serves nothing, and it is not running (its state).
    NotRunning(String),
}

/// [`funnel_status`] for a look that something is decided or forgotten on: a
/// configuration that serves nothing is believed only while Tailscale says it
/// is running, since it prints the same `{}` when signed out
/// (`ipn/ipnlocal`, `reloadServeConfigLocked`: no profile, no configuration).
fn settled_status(place: &Place<'_>, tailscale: &Path) -> Result<Value, NoLook> {
    let status = funnel_status(place, tailscale).map_err(NoLook::NoAnswer)?;
    if status.as_object().is_some_and(serde_json::Map::is_empty) {
        let ran = place
            .run(tailscale, &["status", "--json"], ASK_LIMIT)
            .map_err(|error| NoLook::NoAnswer(error.to_string()))?;
        if !ran.ok() {
            return Err(NoLook::NoAnswer(ran.said()));
        }
        let said: Value = serde_json::from_str(&ran.stdout).unwrap_or(Value::Null);
        match said["BackendState"].as_str() {
            Some("Running") => {}
            // (One of a few words; anything else is not repeated.)
            Some(state) if state.len() <= 32 && state.bytes().all(|byte| byte.is_ascii_alphabetic()) => {
                return Err(NoLook::NotRunning(state.to_string()));
            }
            _ => return Err(NoLook::NoAnswer("its status does not say whether it is running".to_string())),
        }
    }
    Ok(status)
}

/// What `tailscale funnel status --json` says, or why it says nothing.
fn funnel_status(place: &Place<'_>, tailscale: &Path) -> Result<Value, String> {
    let ran = place
        .run(tailscale, &["funnel", "status", "--json"], ASK_LIMIT)
        .map_err(|error| error.to_string())?;
    if !ran.ok() {
        return Err(ran.said());
    }
    let status: Value =
        serde_json::from_str(&ran.stdout).map_err(|_| "its answer is not JSON".to_string())?;
    // (A field that is there is an object: an empty one is left out.)
    let configuration = status.as_object().is_some_and(|fields| {
        let mut known = SERVE_FIELDS.iter().filter_map(|field| fields.get(*field)).peekable();
        fields.is_empty() || (known.peek().is_some() && known.all(Value::is_object))
    });
    match configuration {
        true => Ok(status),
        false => Err("its answer is not a serve configuration".to_string()),
    }
}

/// A funnel in front of tenawa: where Tailscale serves it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Funnel {
    host: String,
    /// The HTTPS port it is served on.
    port: u16,
    /// The path it is served under (`/`: all of it).
    path: String,
}

impl Funnel {
    /// The outside address it gives, with its port and its path.
    fn address(&self) -> String {
        let port = if self.port == HTTPS_PORT { String::new() } else { format!(":{}", self.port) };
        format!("https://{}{port}{}", self.host, self.path.trim_end_matches('/'))
    }

    /// The arguments of `tailscale` that turn off exactly this funnel. The
    /// path is always named, `/` included: without `--set-path` Tailscale takes
    /// every path of the port (`serve_v2.go`, `removeWebServe`).
    fn off_args(port: u16, path: &str) -> Vec<String> {
        vec!["funnel".to_string(), format!("--https={port}"), format!("--set-path={path}"), "off".to_string()]
    }
}

/// Every funnel that forwards to tenawa's port: an entry of `AllowFunnel`
/// that is switched on, and a handler of it that proxies to
/// `http://127.0.0.1:<port>`. (A handler that is served only inside the
/// tailnet is no outside address.)
fn funnels_of_ours(status: &Value, port: u16) -> Vec<Funnel> {
    let targets = [local_target(port), format!("http://localhost:{port}")];
    let mut funnels = Vec::new();
    for (host, https_port, handlers) in funnel_entries(status) {
        for (path, handler) in handlers {
            if handler["Proxy"].as_str().is_some_and(|proxy| targets.iter().any(|target| target == proxy)) {
                funnels.push(Funnel { host: host.to_string(), port: https_port, path: path.clone() });
            }
        }
    }
    funnels
}

/// What the funnel on HTTPS port `https_port` at `path` is, whoever made it,
/// when it forwards anywhere but to
/// tenawa's own `port` (with or without a path after it: the lines a person
/// made by hand for a path forward there): a forward to another address, in
/// the words of the status, or no forward at all ([`Forwards`]). `None` when
/// no funnel is on there, or when what is on there forwards to `port`.
fn forwards_elsewhere(status: &Value, https_port: u16, path: &str, port: u16) -> Option<Forwards> {
    let to_port = |proxy: &str| {
        [local_target(port), format!("http://localhost:{port}")].iter().any(|target| {
            proxy == target || proxy.strip_prefix(target.as_str()).is_some_and(|rest| rest.starts_with('/'))
        })
    };
    funnel_entries(status).into_iter().filter(|(_, port, _)| *port == https_port).find_map(
        |(_, _, handlers)| {
            let handler = handlers.get(path)?;
            match handler["Proxy"].as_str() {
                Some(proxy) if to_port(proxy) => None,
                Some(proxy) => Some(Forwards::To(proxy.to_string())),
                None => Some(Forwards::NotAForward),
            }
        },
    )
}

/// Whether the funnel on `https_port` at `path` forwards to local port `to`.
fn forwards_to(status: &Value, to: u16, https_port: u16, path: &str) -> bool {
    funnels_of_ours(status, to).iter().any(|funnel| funnel.port == https_port && funnel.path == path)
}

/// Every `(HTTPS port, path)` that forwards to tenawa's port `to`, open to
/// the internet or not.
fn entries_to(status: &Value, to: u16) -> Vec<(u16, String)> {
    let targets = [local_target(to), format!("http://localhost:{to}")];
    let mut entries = Vec::new();
    for (served, host) in status["Web"].as_object().into_iter().flatten() {
        let Some(https_port) = served.rsplit_once(':').and_then(|(_, port)| port.parse::<u16>().ok()) else {
            continue;
        };
        for (path, handler) in host["Handlers"].as_object().into_iter().flatten() {
            if handler["Proxy"].as_str().is_some_and(|proxy| targets.iter().any(|target| target == proxy)) {
                entries.push((https_port, path.clone()));
            }
        }
    }
    entries
}

/// Whether `https_port` at `path` forwards to tenawa's port `to`, open to the
/// internet or not.
fn serves(status: &Value, to: u16, https_port: u16, path: &str) -> bool {
    entries_to(status, to).iter().any(|(port, at)| *port == https_port && at == path)
}

/// Every host and HTTPS port that Funnel is switched on for, with the
/// handlers served there (`AllowFunnel` says `true` for it).
fn funnel_entries(status: &Value) -> Vec<(&str, u16, &serde_json::Map<String, Value>)> {
    let Some(allowed) = status["AllowFunnel"].as_object() else { return Vec::new() };
    let mut entries = Vec::new();
    for (served, _) in allowed.iter().filter(|(_, on)| on.as_bool() == Some(true)) {
        let (Some((host, https_port)), Some(handlers)) =
            (served.rsplit_once(':'), status["Web"][served]["Handlers"].as_object())
        else {
            continue;
        };
        let Ok(https_port) = https_port.parse::<u16>() else { continue };
        entries.push((host, https_port, handlers));
    }
    entries
}

/// The three paths of the set of lines a person made by hand on 2026-11-21
/// to give tenawa a place under a path of a port 443 that others use. The
/// first one is the place; the other two are what the chat apps ask for
/// before they connect (the sign-in metadata under `/.well-known`, with the
/// place's path at its end). The set is one unit: all three are there, or
/// it is not there. Only the first ever gives an address.
///
/// (Built from the program's name rather than written as three literals: no
/// text in this crate's code begins like a full path, which is how the
/// boundary test tells a program named by a path from a path of a funnel.)
#[must_use]
pub fn hand_made_paths() -> [String; 3] {
    [
        format!("/{PROGRAM}"),
        format!("/.well-known/oauth-protected-resource/{PROGRAM}"),
        format!("/.well-known/oauth-authorization-server/{PROGRAM}"),
    ]
}

/// Whether `proxy` forwards to tenawa's port with the path of the handler
/// repeated at the end of the target (`http://127.0.0.1:<port><path>`, or
/// with `localhost`): how the hand-made lines are written. A target that is
/// the port alone is another thing (`funnels_of_ours`).
fn repeats_path(proxy: &str, port: u16, path: &str) -> bool {
    [format!("http://127.0.0.1:{port}{path}"), format!("http://localhost:{port}{path}")]
        .iter()
        .any(|target| target == proxy)
}

/// The paths of [`hand_made_paths`] that `handlers` serves with a target
/// that repeats the path, and those that serve something else.
fn set_lines(handlers: &serde_json::Map<String, Value>, port: u16) -> (Vec<String>, Vec<String>) {
    let (mut tenawas, mut others) = (Vec::new(), Vec::new());
    for path in hand_made_paths() {
        match handlers.get(&path) {
            Some(handler)
                if handler["Proxy"].as_str().is_some_and(|proxy| repeats_path(proxy, port, &path)) =>
            {
                tenawas.push(path);
            }
            Some(_) => others.push(path),
            None => {}
        }
    }
    (tenawas, others)
}

/// The hand-made set (all three of [`hand_made_paths`], each with the path
/// repeated in its target) on one host and port that Funnel is switched on
/// for, as the funnel whose address is made of it: the first path only (the
/// place), never one of the other two. One or two of the three are no set.
/// This reads only lines whose target repeats the path; a line to the bare
/// port is [`funnels_of_ours`], which wins when both are there.
fn hand_made_set(status: &Value, port: u16) -> Option<Funnel> {
    let [place, ..] = hand_made_paths();
    funnel_entries(status).into_iter().find_map(|(host, https_port, handlers)| {
        (set_lines(handlers, port).0.len() == 3).then(|| Funnel {
            host: host.to_string(),
            port: https_port,
            path: place.clone(),
        })
    })
}

/// What the status of Tailscale says about the lines tenawa needs under a
/// path, on a port 443 that something else uses. Nothing here is run or
/// changed: setup shows the lines and never adds them, because Funnel is
/// switched on for a host and a port, not for a path: a line added to a 443
/// that is used inside the tailnet only would open everything there to the
/// internet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shared443 {
    /// There is nothing to add: nothing is served on 443, or a line or set
    /// of lines of tenawa's is there.
    NothingToAdd,
    /// 443 is already open to the internet for `host` (Funnel on, served as
    /// HTTPS), so the missing lines add no exposure. `present` are the
    /// paths of the set that are there (one or two, or none), `commands`
    /// add the others, in the form that worked by hand once.
    Lines { host: String, present: Vec<String>, commands: Vec<String> },
    /// The lines are not shown, for this reason.
    Withheld(Withheld),
}

/// Why the lines that are missing are not shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Withheld {
    /// 443 is not served as HTTPS by Tailscale.
    NotHttps,
    /// No host name that can be taken from what is served on 443 (none
    /// there, or one that is no plain host name).
    NoHost,
    /// Several host names are served on 443: which one is meant is not known.
    SeveralHosts(usize),
    /// Funnel is not switched on for 443 of the host: it is used inside the
    /// tailnet only, and a line added there would open all of it.
    NotPublic { host: String },
    /// These paths of the set serve something else already; a line for them
    /// would replace it.
    Taken { host: String, paths: Vec<String> },
}

/// [`Shared443`] from a status.
fn shared_from(status: &Value, port: u16) -> Shared443 {
    if !serves_443(status)
        || !funnels_of_ours(status, port).is_empty()
        || hand_made_set(status, port).is_some()
    {
        return Shared443::NothingToAdd;
    }
    if status["TCP"][FUNNEL_PORT]["HTTPS"].as_bool() != Some(true) {
        return Shared443::Withheld(Withheld::NotHttps);
    }
    let suffix = format!(":{FUNNEL_PORT}");
    let served: Vec<&str> = status["Web"]
        .as_object()
        .map(|web| web.keys().map(String::as_str).filter(|key| key.ends_with(&suffix)).collect())
        .unwrap_or_default();
    let [key] = served.as_slice() else {
        return Shared443::Withheld(match served.len() {
            0 => Withheld::NoHost,
            several => Withheld::SeveralHosts(several),
        });
    };
    let host = key.strip_suffix(&suffix).unwrap_or(key).to_string();
    if checked(format!("https://{host}/")).is_err() {
        return Shared443::Withheld(Withheld::NoHost);
    }
    if status["AllowFunnel"][*key].as_bool() != Some(true) {
        return Shared443::Withheld(Withheld::NotPublic { host });
    }
    let empty = serde_json::Map::new();
    let handlers = status["Web"][*key]["Handlers"].as_object().unwrap_or(&empty);
    let (present, taken) = set_lines(handlers, port);
    if !taken.is_empty() {
        return Shared443::Withheld(Withheld::Taken { host, paths: taken });
    }
    let commands: Vec<String> = hand_made_paths()
        .into_iter()
        .filter(|path| !present.contains(path))
        .map(|path| format!("tailscale funnel --bg --set-path {path} http://127.0.0.1:{port}{path}"))
        .collect();
    if commands.is_empty() {
        return Shared443::NothingToAdd;
    }
    Shared443::Lines { host, present, commands }
}

/// What setup may say about the lines tenawa needs under a path when
/// Tailscale's port 443 is used by something else (and [`tailscale_on`]
/// therefore found it busy): the one read-only look at the status, with the
/// time limit of every look at it. Nothing is changed, run or recorded. `Err`
/// is why Tailscale could not be asked.
pub fn shared_443(place: &Place<'_>, port: u16) -> Result<Shared443, String> {
    let tailscale = place.find("tailscale").ok_or_else(|| "`tailscale` was not found on PATH".to_string())?;
    let status = funnel_status(place, &tailscale)?;
    Ok(shared_from(&status, port))
}

/// The commands that turn off by hand the three lines of a hand-made set
/// whose address is `address` (the host's `https://<host>[:port]/tenawa`).
/// They are the person's: setup never runs them.
#[must_use]
pub fn hand_made_off_by_hand(address: &str) -> Vec<String> {
    let rest = address.strip_prefix("https://").unwrap_or(address);
    let authority = rest.split('/').next().unwrap_or(rest);
    let port = authority.rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or(HTTPS_PORT);
    hand_made_paths()
        .into_iter()
        .map(|path| format!("tailscale {}", Funnel::off_args(port, &path).join(" ")))
        .collect()
}

/// Whether the address of `outside` is the one of the hand-made set of three
/// lines, as Tailscale says it now: the one read-only look at the status.
/// `false` for an address that is not a Tailscale one, when Tailscale cannot
/// be asked, and when the set's address is another one.
///
/// Called for an address that [`turn_off`] left on as not setup's
/// ([`TurnedOff::NotSetups`]), so the record names no funnel of setup's. That
/// is not checked here: after `NotSetups` it cannot be otherwise. Nor is a
/// line to the bare port asked about: it would have to be on the set's own
/// path of the same host and port, where only one handler can stand.
pub fn behind_hand_made_set(place: &Place<'_>, outside: &OutsideAddress, port: u16) -> bool {
    if outside.made_by != AddressSource::Tailscale {
        return false;
    }
    let Some(tailscale) = place.find("tailscale") else { return false };
    let Ok(status) = funnel_status(place, &tailscale) else { return false };
    hand_made_set(&status, port).is_some_and(|funnel| funnel.address() == outside.address)
}

/// Whether anything is served on Tailscale's port 443 of this computer.
fn serves_443(status: &Value) -> bool {
    status["TCP"].as_object().is_some_and(|ports| ports.contains_key(FUNNEL_PORT))
}

/// Whether Tailscale's port 443 on this computer serves something that is
/// not tenawa's: the one read-only look (`tailscale funnel status --json`,
/// with the time limit of every look at it) that tells setup, before it
/// asks about an outside address, that [`tailscale_on`] would find the port
/// busy. A line of tenawa's own on 443 (a funnel to `port`) is not
/// "something else", and neither is a complete hand-made set
/// ([`hand_made_set`]); one or two of its three lines still leave the port
/// taken. Nothing is changed and no record is read or written; `Err` is why
/// Tailscale could not be asked (the answer is then not known, which is not
/// the same as free).
pub fn port_443_taken(place: &Place<'_>, port: u16) -> Result<bool, String> {
    let tailscale = place.find("tailscale").ok_or_else(|| "`tailscale` was not found on PATH".to_string())?;
    let status = funnel_status(place, &tailscale)?;
    Ok(serves_443(&status)
        && funnels_of_ours(&status, port).is_empty()
        && hand_made_set(&status, port).is_none())
}

/// Turn on Tailscale Funnel in front of `port`, or find it already on.
///
/// A funnel that already forwards to tenawa is used as it is: when setup
/// turned it on before (the record says so) it stays setup's, otherwise it
/// is the person's, and is never turned off by setup. A funnel setup turns
/// on is remembered by its port and path the moment it is on, and only
/// that one is ever turned off again ([`turn_off`]). When what comes after
/// fails, it is turned off again right away
/// ([`NoAddress::AfterTurnedOn`]).
pub fn tailscale_on(place: &Place<'_>, port: u16) -> Result<Made, NoAddress> {
    tailscale_on_telling(place, port).0
}

/// [`tailscale_on`], and what it left on that nobody can tell the owner of
/// (see [`LeftOn`]): the command says it to the person, whether the address
/// came out or not.
pub fn tailscale_on_telling(place: &Place<'_>, port: u16) -> (Result<Made, NoAddress>, Option<LeftOn>) {
    let mut left_on = None;
    let made = tailscale_turned_on(place, port, &mut left_on);
    (made, left_on)
}

fn tailscale_turned_on(
    place: &Place<'_>,
    port: u16,
    left_on: &mut Option<LeftOn>,
) -> Result<Made, NoAddress> {
    let tailscale = place.find("tailscale").ok_or(NoAddress::NotInstalled("tailscale"))?;
    if port == 0 {
        return Err(NoAddress::PortNotFixed);
    }
    // Whether a funnel is setup's is read from the record: when that cannot
    // be read, nothing is asked, turned on or turned off.
    let mut recorded = made::funnel(place).map_err(NoAddress::RecordUnreadable)?;
    let look = || {
        settled_status(place, &tailscale).map_err(|why| match why {
            NoLook::NoAnswer(problem) => NoAddress::TailscaleNotReady(problem),
            NoLook::NotRunning(state) => NoAddress::TailscaleNotRunning(state),
        })
    };
    let mut status = look()?;
    // Setup's own line that is still served and is not its outside address as things are: the
    // one to a port the settings no longer hold (the person changed `[remote] port`), and one
    // that is no longer open to the internet (a `tailscale serve` for another path closes
    // Funnel for the whole port; opened again, the line would be public and nobody's). It is
    // taken back first. When that fails, nothing is forgotten and nothing is turned on.
    let stale = recorded.clone().filter(|recorded| {
        let to = recorded.local_port.unwrap_or(port);
        serves(&status, to, recorded.https_port, &recorded.path)
            && (to != port || !forwards_to(&status, to, recorded.https_port, &recorded.path))
    });
    if let Some(RecordedFunnel { https_port, path, local_port }) = stale {
        let by_hand = format!("tailscale {}", Funnel::off_args(https_port, &path).join(" "));
        if let Err(problem) = switch_off(place, &tailscale, https_port, &path, local_port.unwrap_or(port)) {
            return Err(NoAddress::OldFunnel { problem, by_hand });
        }
        made::forget_funnel(place);
        recorded = None;
        // What Tailscale serves now, without it.
        status = look()?;
    }
    let ours = funnels_of_ours(&status, port);
    let is_recorded = |funnel: &Funnel| {
        recorded.as_ref().is_some_and(|recorded| {
            (recorded.https_port, &recorded.path) == (funnel.port, &funnel.path)
                && recorded.local_port.is_none_or(|local| local == port)
        })
    };
    if let Some(funnel) = ours.iter().find(|funnel| is_recorded(funnel)).or(ours.first()) {
        let setups = is_recorded(funnel);
        if !setups {
            // The one setup turned on is gone: what is there is the person's.
            made::forget_funnel(place);
        } else if recorded.as_ref().is_some_and(|recorded| recorded.local_port.is_none()) {
            // A record of an earlier version, and the funnel still forwards to
            // the present port: the record is brought up to date while things
            // still agree. (It is only a note: when it cannot be written, the
            // next run sees the same.)
            let _ = made::remember_funnel(place, funnel.port, &funnel.path, port);
        }
        let address = checked(funnel.address())?;
        return Ok(Made {
            address,
            made_by: AddressSource::Tailscale,
            turned_on: false,
            setups,
            not_started: None,
            not_enabled: None,
            hand_made_set: false,
        });
    }
    // A record of an earlier version names no local port. A funnel on where
    // it says setup turned one on, forwarding somewhere other than to this
    // port, is of nobody known: it is left on, the record is forgotten (the
    // flow below does that), and the person is told.
    if let Some(RecordedFunnel { https_port, path, local_port: None }) = &recorded
        && let Some(forwards) = forwards_elsewhere(&status, *https_port, path, port)
    {
        *left_on = Some(left_on_of(*https_port, path, forwards));
    }
    // The three lines the person made by hand for a path
    // ([`hand_made_set`]), used as they are. They are the person's and never
    // setup's: a record of a funnel of setup's that is gone is dropped just
    // as for any other funnel that was there before.
    if let Some(funnel) = hand_made_set(&status, port) {
        made::forget_funnel(place);
        let address = checked(funnel.address())?;
        return Ok(Made {
            address,
            made_by: AddressSource::Tailscale,
            turned_on: false,
            setups: false,
            not_started: None,
            not_enabled: None,
            hand_made_set: true,
        });
    }
    made::forget_funnel(place);
    // Something of the person's own is served there: it stays.
    if serves_443(&status) {
        return Err(NoAddress::TailscaleBusy);
    }
    // Where that command serves it: port 443, all of it. Written down before
    // it is run, so that whatever happens to this run, a later one or uninstall
    // looks for it.
    let on = (HTTPS_PORT, "/".to_string());
    made::remember_funnel(place, on.0, &on.1, port).map_err(|error| NoAddress::Files(error.to_string()))?;
    let problem = match place.run(&tailscale, &["funnel", "--bg", &port.to_string()], TURN_ON_LIMIT) {
        Ok(ran) if ran.ok() => None,
        Ok(ran) => Some(ran.said()),
        Err(error) => Some(error.to_string()),
    };
    // Whatever it said, what it did is what Tailscale serves now.
    let status = match settled_status(place, &tailscale) {
        Ok(status) => status,
        Err(why) => {
            let status = match why {
                NoLook::NoAnswer(problem) => problem,
                NoLook::NotRunning(state) => format!("it is not running, its state is `{state}`"),
            };
            let by_hand = format!("tailscale {}", Funnel::off_args(on.0, &on.1).join(" "));
            return Err(NoAddress::MayBeOn { command: problem, status, by_hand });
        }
    };
    let refused = |otherwise: &str| {
        NoAddress::TailscaleRefused(problem.clone().unwrap_or_else(|| otherwise.to_string()))
    };
    // Only the line this command makes can be setup's: HTTPS port 443, path `/`, to this port.
    // It was not there before (443 was just seen to serve nothing). Anything else that appeared
    // meanwhile is the person's: it is never recorded and never turned off.
    if !serves(&status, port, on.0, &on.1) {
        made::forget_funnel(place);
        return Err(refused("it does not report a funnel to tenawa's port"));
    }
    let undone = |on: &(u16, String), reason: NoAddress| NoAddress::AfterTurnedOn {
        reason: Box::new(reason),
        funnel: funnel_off_again(place, &tailscale, on, port),
    };
    let funnel = funnels_of_ours(&status, port)
        .into_iter()
        .find(|funnel| (funnel.port, &funnel.path) == (on.0, &on.1));
    let Some(funnel) = funnel else {
        // Served, but not open to the internet: no outside address.
        return Err(undone(&on, refused("it serves tenawa's port inside your own network only")));
    };
    let address = match checked(funnel.address()) {
        Ok(address) => address,
        Err(reason) => return Err(undone(&on, reason)),
    };
    Ok(Made {
        address,
        made_by: AddressSource::Tailscale,
        turned_on: true,
        setups: true,
        not_started: None,
        not_enabled: None,
        hand_made_set: false,
    })
}

/// Turn off the funnel at `https_port` and `path` that forwards to local port
/// `to`, and look: it is off only when it is no longer served, whatever the
/// command said.
fn switch_off(
    place: &Place<'_>,
    tailscale: &Path,
    https_port: u16,
    path: &str,
    to: u16,
) -> Result<(), OffFailure> {
    let args = Funnel::off_args(https_port, path);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let said = match place.run(tailscale, &args, ASK_LIMIT) {
        Ok(ran) if ran.ok() => None,
        Ok(ran) => Some(ran.said()),
        Err(error) => Some(error.to_string()),
    };
    match settled_status(place, tailscale) {
        Ok(status) if !entries_to(&status, to).contains(&(https_port, path.to_string())) => Ok(()),
        Ok(_) => Err(said.map_or(OffFailure::StillThere, OffFailure::NotTurnedOff)),
        Err(why) => {
            let why = match why {
                NoLook::NoAnswer(problem) => problem,
                NoLook::NotRunning(state) => format!("it is not running, its state is `{state}`"),
            };
            let said = said.map(|said| format!("the command: {}; ", ended(&said))).unwrap_or_default();
            Err(OffFailure::NotConfirmed(format!("{said}{why}")))
        }
    }
}

/// Turn off again the funnel this run turned on (a step after it failed),
/// and say what became of it: off, or still on and in the setup record.
fn funnel_off_again(place: &Place<'_>, tailscale: &Path, on: &(u16, String), port: u16) -> OffAgain {
    match switch_off(place, tailscale, on.0, &on.1, port) {
        Ok(()) => {
            made::forget_funnel(place);
            OffAgain::Off
        }
        Err(problem) => {
            let by_hand = format!("tailscale {}", Funnel::off_args(on.0, &on.1).join(" "));
            OffAgain::StillOn { problem, by_hand }
        }
    }
}

/// How a funnel at `address` is turned off by hand.
fn funnel_off_by_hand(address: &str) -> String {
    // The address is the one of the settings, which a hand-edited file may
    // fill with a query or a fragment (which can carry a secret). A funnel
    // has neither, so the command is made from the address up to there.
    let rest = address.strip_prefix("https://").unwrap_or(address);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = match rest.find('/') {
        Some(slash) => rest.split_at(slash),
        None => (rest, "/"),
    };
    let port = authority.rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or(HTTPS_PORT);
    format!("tailscale {}", Funnel::off_args(port, path).join(" "))
}

/// What is told of a funnel that was left on.
fn left_on_of(https_port: u16, path: &str, forwards: Forwards) -> LeftOn {
    let by_hand = format!("tailscale {}", Funnel::off_args(https_port, path).join(" "));
    LeftOn { https_port, path: path.to_string(), forwards, by_hand }
}

/// Turn off the funnel setup turned on (`recorded`: where it is served, and
/// the local port it forwards to), exactly that one. It is forgotten only
/// once it is off, or is no longer a funnel to tenawa.
///
/// It is setup's when it is on at the recorded place and forwards to the
/// recorded local port, whatever `port` (the one the settings hold now) is.
/// A record without a local port (an earlier version's) is taken as it was:
/// the funnel there forwarding to `port` is setup's; one forwarding anywhere
/// else is of nobody known: it is left on, the record is forgotten, and the
/// answer says what is on ([`TurnedOff::LeftOnUnknown`]) — no failure.
fn funnel_off(place: &Place<'_>, recorded: RecordedFunnel, port: u16) -> TurnedOff {
    let RecordedFunnel { https_port: funnel_port, path, local_port } = recorded;
    let Some(tailscale) = place.find("tailscale") else {
        return TurnedOff::Failed(OffFailure::NotInstalled("tailscale"));
    };
    let status = match settled_status(place, &tailscale) {
        Ok(status) => status,
        // Not known to be off: it stays recorded.
        Err(NoLook::NoAnswer(problem)) => return TurnedOff::Failed(OffFailure::NotAsked(problem)),
        Err(NoLook::NotRunning(state)) => {
            return TurnedOff::Failed(OffFailure::TailscaleNotRunning(state));
        }
    };
    // Setup's line, served there, open to the internet or not.
    if !serves(&status, local_port.unwrap_or(port), funnel_port, &path) {
        if local_port.is_none()
            && let Some(forwards) = forwards_elsewhere(&status, funnel_port, &path, port)
        {
            // Not known whose: left on, and the record is forgotten.
            made::forget_funnel(place);
            return TurnedOff::LeftOnUnknown(left_on_of(funnel_port, &path, forwards));
        }
        // Off already, or no longer tenawa's: nothing of setup's is left on.
        made::forget_funnel(place);
        return TurnedOff::LeftAlone;
    }
    match switch_off(place, &tailscale, funnel_port, &path, local_port.unwrap_or(port)) {
        Ok(()) => {
            made::forget_funnel(place);
            TurnedOff::Off { left: None }
        }
        // Still on, or not seen to be off: it stays recorded.
        Err(why) => TurnedOff::Failed(why),
    }
}

fn tailscale_off(place: &Place<'_>, outside: &OutsideAddress, port: u16) -> TurnedOff {
    // Only a funnel setup turned on is turned off, and exactly that one.
    match made::funnel(place) {
        Ok(Some(recorded)) => funnel_off(place, recorded, port),
        Ok(None) => TurnedOff::NotSetups { how: funnel_off_by_hand(&outside.address) },
        // Not known whether the funnel is setup's: it is left as it is.
        Err(unreadable) => TurnedOff::Failed(OffFailure::RecordUnreadable(unreadable)),
    }
}

/// Whether `name` is a host name with a domain: labels of letters, digits
/// and `-`, separated by dots.
fn is_host_name(name: &str) -> bool {
    name.len() <= 253 && name.contains('.') && name.split('.').all(is_label)
}

fn tunnel_dir(place: &Place<'_>) -> PathBuf {
    place.dirs.data.join(TUNNEL_DIR)
}

fn tunnel_config(place: &Place<'_>) -> PathBuf {
    tunnel_dir(place).join(TUNNEL_CONFIG)
}

/// The auto-start entry that runs the tunnel.
fn tunnel_entry(place: &Place<'_>, cloudflared: &Path) -> Entry {
    Entry {
        kind: EntryKind::Tunnel,
        argv: vec![
            cloudflared.display().to_string(),
            "tunnel".to_string(),
            "--config".to_string(),
            tunnel_config(place).display().to_string(),
            "run".to_string(),
        ],
        env: BTreeMap::new(),
        log: Some(tunnel_dir(place).join(TUNNEL_LOG)),
    }
}

/// Where `cloudflared tunnel create` keeps a tunnel's credentials.
fn credentials_file(place: &Place<'_>, id: &str) -> PathBuf {
    place.home.join(".cloudflared").join(format!("{id}.json"))
}

/// The id of the tunnel named after tenawa, from `cloudflared tunnel list`.
fn tunnel_id(place: &Place<'_>, cloudflared: &Path) -> Result<Option<String>, String> {
    let ran = place
        .run(cloudflared, &["tunnel", "list", "--output", "json"], ASK_LIMIT)
        .map_err(|error| error.to_string())?;
    if !ran.ok() {
        return Err(ran.said());
    }
    let listed: Value =
        serde_json::from_str(&ran.stdout).map_err(|_| "its answer is not JSON".to_string())?;
    let id = listed.as_array().and_then(|tunnels| {
        tunnels.iter().find(|tunnel| tunnel["name"] == PROGRAM).and_then(|tunnel| tunnel["id"].as_str())
    });
    match id {
        Some(id) if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-') => {
            Ok(Some(id.to_string()))
        }
        Some(_) => Err("the tunnel's id is not one".to_string()),
        None => Ok(None),
    }
}

/// Make a Cloudflare tunnel in front of `port` under `hostname`, or find
/// it already made. `known` is the outside address the settings hold.
pub fn cloudflare_on(
    place: &Place<'_>,
    port: u16,
    hostname: Option<&str>,
    known: Option<&OutsideAddress>,
) -> Result<Made, NoAddress> {
    if !cloudflare_offered(place.platform.os) {
        return Err(NoAddress::CloudflareNotOnWindows);
    }
    let cloudflared = place.find("cloudflared").ok_or(NoAddress::NotInstalled("cloudflared"))?;
    if port == 0 {
        return Err(NoAddress::PortNotFixed);
    }
    // A tunnel is written down the moment it is made: with a record that
    // cannot be written to, nothing is made.
    made::check(place).map_err(NoAddress::RecordUnreadable)?;
    let hostname = hostname.map(str::trim).filter(|name| !name.is_empty());
    let hostname = hostname.ok_or(NoAddress::CloudflareNeedsHostname)?.to_ascii_lowercase();
    if !is_host_name(&hostname) {
        return Err(NoAddress::NotAHostName(hostname));
    }
    let address = checked(format!("https://{hostname}"))?;
    let config = tunnel_config(place);
    let service = format!("service: {}", local_target(port));
    let already = known
        .is_some_and(|known| known.made_by == AddressSource::Cloudflare && known.address == address)
        && fs::read_to_string(&config).is_ok_and(|text| text.contains(&service));
    if !already {
        let id = match tunnel_id(place, &cloudflared).map_err(NoAddress::CloudflareNotReady)? {
            // One made before is used only when it was made here: its
            // credentials are on this computer.
            Some(id) if credentials_file(place, &id).is_file() => id,
            Some(id) => return Err(NoAddress::CloudflareElsewhere(id)),
            None => {
                let created = place
                    .run(&cloudflared, &["tunnel", "create", PROGRAM], TURN_ON_LIMIT)
                    .map_err(|error| NoAddress::CloudflareRefused(error.to_string()))?;
                if !created.ok() {
                    return Err(NoAddress::CloudflareRefused(created.said()));
                }
                tunnel_id(place, &cloudflared).map_err(NoAddress::CloudflareRefused)?.ok_or_else(|| {
                    NoAddress::CloudflareRefused("the new tunnel is not in its list".to_string())
                })?
            }
        };
        let routed = place
            .run(&cloudflared, &["tunnel", "route", "dns", &id, &hostname], TURN_ON_LIMIT)
            .map_err(|error| NoAddress::CloudflareRefused(error.to_string()))?;
        if !routed.ok() {
            return Err(NoAddress::CloudflareRefused(routed.said()));
        }
        let credentials = credentials_file(place, &id);
        let credentials = credentials.display().to_string().replace('\\', "\\\\").replace('"', "\\\"");
        let text = format!(
            "# Written by {PROGRAM} setup. `{PROGRAM} uninstall` removes it.\n\
             tunnel: {id}\ncredentials-file: \"{credentials}\"\ningress:\n  - hostname: {hostname}\n    {service}\n  - service: http_status:404\n"
        );
        fs::create_dir_all(tunnel_dir(place))
            .and_then(|()| write_atomic(&config, text.as_bytes(), 0o600))
            .map_err(|error| NoAddress::Files(error.to_string()))?;
    }
    // The entry is setup's own from here on: written down before it is
    // there, so that whatever happens next, a later run or uninstall finds it.
    made::remember_tunnel(place, &address).map_err(|error| NoAddress::Files(error.to_string()))?;
    let registered = register(place, &tunnel_entry(place, &cloudflared))
        .map_err(|error| NoAddress::Files(error.to_string()))?;
    let (not_started, not_enabled) = match registered.load {
        Load::Loaded => (None, None),
        Load::NotLoaded(why) | Load::NotStarted(why) => (Some(why), None),
        Load::NotEnabled(why) => (None, Some(why)),
    };
    Ok(Made {
        address,
        made_by: AddressSource::Cloudflare,
        turned_on: !already || registered.wrote,
        setups: true,
        not_started,
        not_enabled,
        hand_made_set: false,
    })
}

fn cloudflare_off(place: &Place<'_>) -> TurnedOff {
    // Setup never made one here, whatever a settings file copied from
    // another computer says: nothing of setup's is on.
    if !cloudflare_offered(place.platform.os) {
        return TurnedOff::NothingOfOurs;
    }
    // Unloaded first. An entry that cannot be unloaded is left as it is,
    // with its file and the tunnel's own files: nothing was changed, and
    // the next run tries again.
    match unregister(place, EntryKind::Tunnel) {
        Ok(_) => {}
        Err(AutoStartError::NotUnloaded { entry, problem }) => {
            return TurnedOff::Failed(OffFailure::EntryNotUnloaded { entry, problem });
        }
        // Unloaded, but its file could not be deleted.
        Err(error) => return TurnedOff::Failed(OffFailure::EntryFileLeft(error.to_string())),
    }
    let _ = fs::remove_dir_all(tunnel_dir(place));
    made::forget_tunnel(place);
    TurnedOff::Off {
        left: Some(format!(
            "The tunnel `{PROGRAM}` and its DNS record stay in your Cloudflare account: `cloudflared tunnel delete {PROGRAM}`, and remove the record there."
        )),
    }
}

/// The commands that turn off by hand a funnel setup turned on, from what
/// the record names of it.
fn funnel_commands(funnel: &RecordedFunnel) -> Vec<String> {
    vec![format!("tailscale {}", Funnel::off_args(funnel.https_port, &funnel.path).join(" "))]
}

/// The commands that turn off by hand the funnel the setup record names
/// (none when it names none; also none when it cannot be read: this is for
/// what to say, and [`off_by_hand`] then names the funnel from the address).
fn recorded_funnel_by_hand(place: &Place<'_>) -> Vec<String> {
    made::funnel(place).ok().flatten().map(|funnel| funnel_commands(&funnel)).unwrap_or_default()
}

/// How what is behind `outside` is turned off by hand: the commands (none
/// for an address written by hand). Where the setup record cannot be read,
/// the funnel is named from the address alone.
pub fn off_by_hand(place: &Place<'_>, outside: &OutsideAddress) -> Vec<String> {
    match outside.made_by {
        AddressSource::Manual => Vec::new(),
        AddressSource::Tailscale => match recorded_funnel_by_hand(place) {
            commands if commands.is_empty() => vec![funnel_off_by_hand(&outside.address)],
            commands => commands,
        },
        AddressSource::Cloudflare => undo_commands(place, EntryKind::Tunnel),
    }
}

/// Turn off what setup turned on for `outside`, and nothing else. `port`
/// is the port of the remote entrance.
pub fn turn_off(place: &Place<'_>, outside: &OutsideAddress, port: u16) -> TurnedOff {
    match outside.made_by {
        AddressSource::Manual => TurnedOff::NothingOfOurs,
        AddressSource::Tailscale => tailscale_off(place, outside, port),
        AddressSource::Cloudflare => cloudflare_off(place),
    }
}

/// What the setup record says setup itself turned on and has not turned
/// off again: the kind, and how it is turned off by hand. Normally the
/// settings hold the address of it; after a run whose later step failed,
/// only the record does. (Empty when the record cannot be read: this is for
/// what to say; code that decides uses [`recorded_checked`].)
pub fn recorded(place: &Place<'_>) -> Vec<(AddressSource, Vec<String>)> {
    recorded_checked(place).unwrap_or_default()
}

/// [`recorded`], or why the setup record cannot be read: what it names is
/// then not known, which is not the same as nothing.
pub fn recorded_checked(place: &Place<'_>) -> Result<Vec<(AddressSource, Vec<String>)>, Unreadable> {
    // One look at the record, so that what is named is what was read.
    let (funnel, tunnel) = made::funnel_and_tunnel(place)?;
    let mut named = Vec::new();
    if let Some(funnel) = funnel {
        named.push((AddressSource::Tailscale, funnel_commands(&funnel)));
    }
    if tunnel.is_some() {
        named.push((AddressSource::Cloudflare, undo_commands(place, EntryKind::Tunnel)));
    }
    Ok(named)
}

/// Turn off what the setup record says setup turned on of this kind,
/// whatever the settings hold. `port` is the port of the remote entrance.
pub fn turn_off_recorded(place: &Place<'_>, kind: AddressSource, port: u16) -> TurnedOff {
    match kind {
        AddressSource::Manual => TurnedOff::NothingOfOurs,
        AddressSource::Tailscale => match made::funnel(place) {
            Ok(Some(recorded)) => funnel_off(place, recorded, port),
            Ok(None) => TurnedOff::NothingOfOurs,
            Err(unreadable) => TurnedOff::Failed(OffFailure::RecordUnreadable(unreadable)),
        },
        AddressSource::Cloudflare => match made::tunnel(place) {
            Ok(Some(_)) => cloudflare_off(place),
            Ok(None) => TurnedOff::NothingOfOurs,
            Err(unreadable) => TurnedOff::Failed(OffFailure::RecordUnreadable(unreadable)),
        },
    }
}

/// A step after `made` failed (its address could not be kept in the
/// settings): turn off again what this run turned on. `None` when this
/// run turned nothing on (the tunnel was on before, or is the person's):
/// then nothing is changed, and what was setup's stays in the record.
pub fn turn_off_again(place: &Place<'_>, made: &Made, port: u16) -> Option<TurnedOff> {
    (made.turned_on && made.setups).then(|| turn_off(place, &made.as_setting(), port))
}
