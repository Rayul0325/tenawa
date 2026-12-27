#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Turning a Tailscale funnel on and off against a `tailscale` that keeps a serve
//! configuration the way the real one does, as read in its source (v1.80.0 and main,
//! `cmd/tailscale/cli/serve_v2.go`, `ipn/serve.go`):
//!
//! - `off` with `--set-path` takes that one path only. Without it, on a port with several
//!   paths and no terminal, versions differ: 1.52 to 1.88 ask, take "no" for an answer,
//!   change nothing and end with 0; 1.90 and main take every path.
//!   A port with no path left is no longer served, and Funnel is off for it.
//! - the status of a configuration that serves nothing is `{}`, and it is `{}` too when
//!   Tailscale is signed out (`ipn/ipnlocal`, `reloadServeConfigLocked`).
//!
//! No real Tailscale is asked, turned on or turned off.

mod support;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use support::{Fake, Scratch, failed, said};
use tenawa_setup::address::{
    off_by_hand, port_443_taken, recorded, tailscale_on, turn_off, turn_off_again, turn_off_recorded,
};
use tenawa_setup::{NoAddress, OffAgain, OffFailure, Os, Place, Ran, RunError, TurnedOff};
use tenawa_store::AddressSource;

const PORT: u16 = 8362;
const HOST: &str = "box.tail1234.ts.net";
const THEIRS: &str = "http://127.0.0.1:3000";

/// What the command that turns on does besides what it is asked to.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum On {
    #[default]
    Works,
    /// Changes the configuration, then ends with 1.
    ChangesThenFails,
    /// Changes the configuration, then does not end.
    ChangesThenHangs,
    /// Ends with 0 and changes nothing.
    DoesNothing,
    /// Ends with 1 and changes nothing.
    Fails,
    /// Serves the port inside the person's own network only, without Funnel.
    ServesOnly,
    /// The same, and ends with 1 and a sentence with a period at its end.
    ServesOnlyThenFails,
}

/// What the command that turns off does.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Off {
    #[default]
    Works,
    /// Ends with 0 and changes nothing (a question that nobody answered).
    DoesNothing,
}

struct Tailscale {
    /// (HTTPS port, path) to where it forwards.
    handlers: RefCell<BTreeMap<(u16, String), String>>,
    /// The HTTPS ports Funnel is on for.
    public: RefCell<BTreeSet<u16>>,
    /// `BackendState` of `tailscale status --json`.
    state: Cell<&'static str>,
    on: Cell<On>,
    off: Cell<Off>,
    /// 1.52 to 1.88: `off` without a path on a port with several takes nothing.
    takes_no_for_an_answer: Cell<bool>,
    /// What the question for the serve configuration answers instead, when set.
    status: Cell<Option<&'static str>>,
    /// From this many changes on, that question fails.
    deaf_after: Cell<Option<usize>>,
    changes: RefCell<Vec<String>>,
    /// A line of the person's own that appears while the turning-on command runs.
    meanwhile: RefCell<Option<(u16, String)>>,
    /// What `status --json` answers instead, when set: its exit code and what it prints.
    state_answer: Cell<Option<(i32, &'static str)>>,
    /// The setup record, to be read at the moment the funnel is asked for.
    record: RefCell<Option<std::path::PathBuf>>,
    record_at_on: RefCell<String>,
}

impl Tailscale {
    fn new() -> Tailscale {
        Tailscale {
            handlers: RefCell::default(),
            public: RefCell::default(),
            state: Cell::new("Running"),
            on: Cell::default(),
            off: Cell::default(),
            takes_no_for_an_answer: Cell::default(),
            status: Cell::new(None),
            deaf_after: Cell::new(None),
            changes: RefCell::default(),
            record: RefCell::default(),
            meanwhile: RefCell::default(),
            state_answer: Cell::new(None),
            record_at_on: RefCell::default(),
        }
    }

    /// The person serves `path` of HTTPS port `port`, open to the internet.
    fn theirs(&self, port: u16, path: &str) {
        self.handlers.borrow_mut().insert((port, path.to_string()), THEIRS.to_string());
        self.public.borrow_mut().insert(port);
    }

    /// The person runs `tailscale serve` for `path` of `port`: Tailscale then closes Funnel for
    /// the whole port, and every line on it stays served inside their own network.
    fn theirs_inside(&self, port: u16, path: &str) {
        self.handlers.borrow_mut().insert((port, path.to_string()), THEIRS.to_string());
        self.public.borrow_mut().remove(&port);
    }

    /// Everything that is served, as `(port, path, target)`.
    fn served(&self) -> Vec<(u16, String, String)> {
        self.handlers.borrow().iter().map(|((port, path), to)| (*port, path.clone(), to.clone())).collect()
    }

    fn config(&self) -> String {
        // Signed out, there is no profile to read a configuration from.
        if self.handlers.borrow().is_empty() || self.state.get() == "NeedsLogin" {
            return "{}\n".to_string();
        }
        let (mut tcp, mut web) = (serde_json::Map::new(), serde_json::Map::new());
        for ((port, path), to) in self.handlers.borrow().iter() {
            tcp.insert(port.to_string(), serde_json::json!({ "HTTPS": true }));
            let entry =
                web.entry(format!("{HOST}:{port}")).or_insert_with(|| serde_json::json!({ "Handlers": {} }));
            entry["Handlers"][path] = serde_json::json!({ "Proxy": to });
        }
        let allow: serde_json::Map<String, serde_json::Value> =
            self.public.borrow().iter().map(|port| (format!("{HOST}:{port}"), true.into())).collect();
        format!("{}\n", serde_json::json!({ "TCP": tcp, "Web": web, "AllowFunnel": allow }))
    }

    fn answer(&self, line: &str) -> Result<Ran, RunError> {
        if line == "tailscale status --json" {
            if let Some((code, printed)) = self.state_answer.get() {
                return Ok(Ran { code: Some(code), stdout: printed.to_string(), stderr: String::new() });
            }
            return Ok(said(&format!("{{ \"BackendState\": \"{}\" }}\n", self.state.get())));
        }
        if line == "tailscale funnel status --json" {
            if self.deaf_after.get().is_some_and(|after| self.changes.borrow().len() >= after) {
                return Ok(failed(1, "failed to connect to local Tailscale service\n"));
            }
            return Ok(said(&self.status.get().map_or_else(|| self.config(), str::to_string)));
        }
        self.changes.borrow_mut().push(line.to_string());
        let words: Vec<&str> = line.split(' ').collect();
        match words.as_slice() {
            ["tailscale", "funnel", "--bg", port] => {
                if let Some(record) = self.record.borrow().as_ref() {
                    *self.record_at_on.borrow_mut() = std::fs::read_to_string(record).unwrap_or_default();
                }
                let mode = self.on.get();
                if let Some((port, path)) = self.meanwhile.borrow().clone() {
                    self.handlers.borrow_mut().insert((port, path), "http://127.0.0.1:8362".to_string());
                }
                if matches!(mode, On::ServesOnly | On::ServesOnlyThenFails) {
                    self.handlers
                        .borrow_mut()
                        .insert((443, "/".to_string()), format!("http://127.0.0.1:{port}"));
                    return Ok(match mode {
                        On::ServesOnly => said(""),
                        _ => failed(1, "Tailscale is stopped.\n"),
                    });
                }
                if matches!(mode, On::Works | On::ChangesThenFails | On::ChangesThenHangs) {
                    self.handlers
                        .borrow_mut()
                        .insert((443, "/".to_string()), format!("http://127.0.0.1:{port}"));
                    self.public.borrow_mut().insert(443);
                }
                match mode {
                    On::Works | On::DoesNothing | On::ServesOnly => Ok(said("")),
                    On::ServesOnlyThenFails => unreachable!("answered above"),
                    On::ChangesThenFails | On::Fails => Ok(failed(1, "something went wrong\n")),
                    On::ChangesThenHangs => Err(RunError::TimedOut {
                        program: "tailscale".into(),
                        limit: Duration::from_secs(60),
                        said: None,
                    }),
                }
            }
            ["tailscale", "funnel", https, rest @ ..] if words.last() == Some(&"off") => {
                if self.off.get() == Off::DoesNothing {
                    return Ok(said(""));
                }
                let port: u16 = https.strip_prefix("--https=").unwrap().parse().unwrap();
                let path = rest.iter().find_map(|word| word.strip_prefix("--set-path="));
                let mut handlers = self.handlers.borrow_mut();
                let on_the_port = handlers.keys().filter(|(at, _)| *at == port).count();
                if path.is_none() && on_the_port > 1 && self.takes_no_for_an_answer.get() {
                    return Ok(said(""));
                }
                let before = handlers.len();
                handlers.retain(|(at, of), _| *at != port || path.is_some_and(|path| path != of.as_str()));
                if handlers.len() == before {
                    return Ok(failed(1, "error: failed to remove web serve: handler does not exist\n"));
                }
                if !handlers.keys().any(|(at, _)| *at == port) {
                    self.public.borrow_mut().remove(&port);
                }
                Ok(said(""))
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}

/// Runs `work` on a scratch computer whose `tailscale` is `tailscale`.
fn with<T>(tailscale: &Tailscale, scratch: &Scratch, work: impl FnOnce(&Place<'_>) -> T) -> T {
    let fake = Fake::new(|line, _| tailscale.answer(line));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    work(&scratch.place(&lookup, &fake, Os::MacOs))
}

fn computer() -> Scratch {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    scratch
}

fn entry(port: u16, path: &str, to: &str) -> (u16, String, String) {
    (port, path.to_string(), to.to_string())
}

/// Setup's funnel is turned off with a path of the person's on the same port: setup's goes,
/// theirs stays, and the funnel is forgotten only because it is gone.
fn turned_off_beside_a_path_of_the_persons(takes_no_for_an_answer: bool) {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    tailscale.takes_no_for_an_answer.set(takes_no_for_an_answer);
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    tailscale.theirs(443, "/mine");
    let off = with(&tailscale, &scratch, |place| turn_off(place, &made.as_setting(), PORT));
    assert_eq!(off, TurnedOff::Off { left: None });
    assert_eq!(tailscale.served(), [entry(443, "/mine", THEIRS)]);
    assert!(tailscale.public.borrow().contains(&443));
    assert!(with(&tailscale, &scratch, recorded).is_empty());
}

/// Tailscale 1.90 and later: without the path, theirs would go too.
#[test]
fn turning_setups_funnel_off_leaves_the_persons_other_paths() {
    turned_off_beside_a_path_of_the_persons(false);
}

/// Tailscale 1.52 to 1.88: without the path, nothing would go and the command would end well.
#[test]
fn turning_setups_funnel_off_takes_it_off_where_a_command_without_a_path_takes_nothing() {
    turned_off_beside_a_path_of_the_persons(true);
}

#[test]
fn a_command_that_turned_on_and_then_failed_leaves_a_funnel_that_is_recorded() {
    for mode in [On::ChangesThenFails, On::ChangesThenHangs] {
        let (tailscale, scratch) = (Tailscale::new(), computer());
        tailscale.on.set(mode);
        let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
        assert!(made.turned_on && made.setups, "{made:?}");
        assert_eq!(with(&tailscale, &scratch, recorded).len(), 1);
        let off =
            with(&tailscale, &scratch, |place| turn_off_recorded(place, AddressSource::Tailscale, PORT));
        assert_eq!(off, TurnedOff::Off { left: None });
        assert_eq!(tailscale.served(), []);
    }
}

#[test]
fn an_answer_that_is_no_serve_configuration_is_not_read_as_nothing_served() {
    for answer in ["", "[]\n", "{ \"error\": \"something\" }\n", "null\n", "{ \"TCP\": null }\n"] {
        let (tailscale, scratch) = (Tailscale::new(), computer());
        with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
        tailscale.status.set(Some(answer));
        let off =
            with(&tailscale, &scratch, |place| turn_off_recorded(place, AddressSource::Tailscale, PORT));
        assert!(matches!(off, TurnedOff::Failed(_)), "{answer:?}: {off:?}");
        assert_eq!(with(&tailscale, &scratch, recorded).len(), 1, "{answer:?}");
    }
}

/// What the person serves on the same HTTPS port stays on every way that turns setup's funnel
/// off: a changed port, and a run that undoes what it turned on.
#[test]
fn the_persons_paths_stay_when_the_port_changed_and_when_a_run_undoes_what_it_did() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    tailscale.theirs(443, "/mine");
    // The old funnel goes; what is left on 443 is the person's, so no new one is put there.
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, 9000));
    assert_eq!(made, Err(NoAddress::TailscaleBusy));
    assert_eq!(tailscale.served(), [entry(443, "/mine", THEIRS)]);
    assert!(with(&tailscale, &scratch, recorded).is_empty());

    let (tailscale, scratch) = (Tailscale::new(), computer());
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    tailscale.theirs(443, "/mine");
    let off = with(&tailscale, &scratch, |place| turn_off_again(place, &made, PORT));
    assert_eq!(off, Some(TurnedOff::Off { left: None }));
    assert_eq!(tailscale.served(), [entry(443, "/mine", THEIRS)]);
}

#[test]
fn a_funnel_that_is_still_there_after_off_is_not_said_to_be_off_and_stays_recorded() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    tailscale.off.set(Off::DoesNothing);

    let off = with(&tailscale, &scratch, |place| turn_off(place, &made.as_setting(), PORT));
    assert_eq!(off, TurnedOff::Failed(OffFailure::StillThere));
    assert_eq!(with(&tailscale, &scratch, recorded).len(), 1);

    // The port changed: the old one is still there, so nothing new is turned on.
    let changes = tailscale.changes.borrow().len();
    let refused = with(&tailscale, &scratch, |place| tailscale_on(place, 9000)).unwrap_err();
    assert!(matches!(refused, NoAddress::OldFunnel { problem: OffFailure::StillThere, .. }), "{refused:?}");
    assert_eq!(tailscale.changes.borrow().len(), changes + 1, "only the off was tried");
    assert_eq!(with(&tailscale, &scratch, recorded).len(), 1);

    let again = with(&tailscale, &scratch, |place| turn_off_again(place, &made, PORT));
    assert_eq!(again, Some(TurnedOff::Failed(OffFailure::StillThere)));
}

#[test]
fn a_funnel_that_cannot_be_looked_at_after_off_stays_recorded() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    // The turning on was one change; after the next, Tailscale answers no question.
    tailscale.deaf_after.set(Some(2));
    let off = with(&tailscale, &scratch, |place| turn_off(place, &made.as_setting(), PORT));
    assert!(matches!(off, TurnedOff::Failed(OffFailure::NotConfirmed(_))), "{off:?}");
    assert_eq!(with(&tailscale, &scratch, recorded).len(), 1);
}

#[test]
fn what_is_said_of_a_command_that_turned_nothing_on_is_what_was_seen() {
    for mode in [On::DoesNothing, On::Fails] {
        let (tailscale, scratch) = (Tailscale::new(), computer());
        tailscale.on.set(mode);
        let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT));
        assert!(matches!(made, Err(NoAddress::TailscaleRefused(_))), "{made:?}");
        assert!(with(&tailscale, &scratch, recorded).is_empty());
        assert_eq!(tailscale.changes.borrow().len(), 1, "nothing to turn off");
    }
}

#[test]
fn the_funnel_is_written_down_before_it_is_asked_for() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    *tailscale.record.borrow_mut() = Some(scratch.dirs().data.join("setup-made"));
    with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    let at_on = tailscale.record_at_on.borrow().clone();
    assert!(at_on.contains("funnel\t443\t/\nfunnel-to\t443\t/\t8362\n"), "{at_on}");
}

/// A run that could not see what it did, and did nothing: the next one finds nothing and forgets.
#[test]
fn a_funnel_recorded_as_possibly_on_is_settled_by_a_later_run() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    tailscale.on.set(On::Fails);
    tailscale.deaf_after.set(Some(1));
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT));
    let Err(NoAddress::MayBeOn { command, .. }) = &made else { panic!("{made:?}") };
    assert_eq!(command.as_deref(), Some("something went wrong"));
    assert_eq!(with(&tailscale, &scratch, recorded).len(), 1);

    tailscale.deaf_after.set(None);
    let off = with(&tailscale, &scratch, |place| turn_off_recorded(place, AddressSource::Tailscale, PORT));
    assert_eq!(off, TurnedOff::LeftAlone);
    assert!(with(&tailscale, &scratch, recorded).is_empty());
}

#[test]
fn a_port_served_inside_the_network_only_is_no_address_and_is_turned_off_again() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    tailscale.on.set(On::ServesOnly);
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT));
    let Err(NoAddress::AfterTurnedOn { funnel, .. }) = &made else { panic!("{made:?}") };
    assert_eq!(*funnel, OffAgain::Off);
    assert_eq!(tailscale.served(), []);
    assert!(with(&tailscale, &scratch, recorded).is_empty());
}

#[test]
fn signed_out_or_stopped_tailscale_forgets_no_funnel_and_turns_nothing_on() {
    for state in ["NeedsLogin", "Stopped"] {
        let (tailscale, scratch) = (Tailscale::new(), computer());
        let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
        // It shows no funnel, and keeps it.
        tailscale.state.set(state);
        tailscale.status.set(Some("{}\n"));
        let off = with(&tailscale, &scratch, |place| turn_off(place, &made.as_setting(), PORT));
        assert_eq!(off, TurnedOff::Failed(OffFailure::TailscaleNotRunning(state.to_string())));
        assert_eq!(with(&tailscale, &scratch, recorded).len(), 1);
        let again = with(&tailscale, &scratch, |place| tailscale_on(place, PORT));
        assert_eq!(again, Err(NoAddress::TailscaleNotRunning(state.to_string())));
        assert_eq!(tailscale.changes.borrow().len(), 1, "{state}: only the first turning on");
    }
}

#[test]
fn a_look_at_port_443_that_gets_no_serve_configuration_does_not_call_it_free() {
    for answer in ["", "[]\n", "{ \"error\": \"no\" }\n", "{ \"Web\": [] }\n"] {
        let (tailscale, scratch) = (Tailscale::new(), computer());
        tailscale.status.set(Some(answer));
        let taken = with(&tailscale, &scratch, |place| port_443_taken(place, PORT));
        assert!(taken.is_err(), "{answer:?}: {taken:?}");
    }
}

#[test]
fn every_command_to_type_that_turns_a_funnel_off_names_its_path() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    let expected = "tailscale funnel --https=443 --set-path=/ off";
    let by_hand = with(&tailscale, &scratch, |place| off_by_hand(place, &made.as_setting()));
    assert_eq!(by_hand, [expected]);
    assert_eq!(
        with(&tailscale, &scratch, recorded),
        [(AddressSource::Tailscale, vec![expected.to_string()])]
    );
    // Without a record the command is made from the address.
    let empty = computer();
    let by_hand = with(&tailscale, &empty, |place| off_by_hand(place, &made.as_setting()));
    assert_eq!(by_hand, [expected]);
}

/// Setup's funnel is on, and the person then serves another path of 443 inside their own network:
/// Funnel is off for the port, and setup's line is still there.
fn closed_by_a_serve_of_the_persons() -> (Tailscale, Scratch, tenawa_setup::address::Made) {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    tailscale.theirs_inside(443, "/mine");
    (tailscale, scratch, made)
}

#[test]
fn setups_line_that_is_no_longer_public_is_taken_back_by_uninstall_and_by_no_address() {
    for recorded_only in [true, false] {
        let (tailscale, scratch, made) = closed_by_a_serve_of_the_persons();
        let off = with(&tailscale, &scratch, |place| match recorded_only {
            true => turn_off_recorded(place, AddressSource::Tailscale, PORT),
            false => turn_off(place, &made.as_setting(), PORT),
        });
        assert_eq!(off, TurnedOff::Off { left: None });
        assert_eq!(tailscale.served(), [entry(443, "/mine", THEIRS)]);
        assert!(with(&tailscale, &scratch, recorded).is_empty());
    }
}

#[test]
fn setups_line_that_is_no_longer_public_is_taken_back_when_setup_runs_again() {
    for port in [PORT, 9000] {
        let (tailscale, scratch, _) = closed_by_a_serve_of_the_persons();
        let again = with(&tailscale, &scratch, |place| tailscale_on(place, port));
        // What is left on 443 is the person's: no funnel is put there.
        assert_eq!(again, Err(NoAddress::TailscaleBusy), "{port}");
        assert_eq!(tailscale.served(), [entry(443, "/mine", THEIRS)]);
        assert!(with(&tailscale, &scratch, recorded).is_empty());
    }
    // Nothing of the person's on the port: setup's line is taken back and turned on again.
    let (tailscale, scratch) = (Tailscale::new(), computer());
    with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    tailscale.public.borrow_mut().clear();
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    assert!(made.turned_on && made.setups, "{made:?}");
    assert!(tailscale.public.borrow().contains(&443));
}

#[test]
fn a_line_that_is_no_longer_public_and_cannot_be_taken_back_stays_recorded() {
    let (tailscale, scratch, made) = closed_by_a_serve_of_the_persons();
    tailscale.off.set(Off::DoesNothing);
    let off = with(&tailscale, &scratch, |place| turn_off(place, &made.as_setting(), PORT));
    assert_eq!(off, TurnedOff::Failed(OffFailure::StillThere));
    let again = with(&tailscale, &scratch, |place| tailscale_on(place, PORT));
    assert!(matches!(again, Err(NoAddress::OldFunnel { .. })), "{again:?}");
    assert_eq!(with(&tailscale, &scratch, recorded).len(), 1);
}

#[test]
fn only_the_line_the_command_makes_is_setups() {
    // Lines of the person's to tenawa's port that appear while the command fails or does nothing.
    for mode in [On::Fails, On::DoesNothing] {
        for (port, path) in [(8443, "/"), (443, "/other")] {
            let (tailscale, scratch) = (Tailscale::new(), computer());
            tailscale.on.set(mode);
            *tailscale.meanwhile.borrow_mut() = Some((port, path.to_string()));
            let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT));
            assert!(matches!(made, Err(NoAddress::TailscaleRefused(_))), "{port} {path}: {made:?}");
            assert_eq!(tailscale.served(), [entry(port, path, "http://127.0.0.1:8362")]);
            assert!(with(&tailscale, &scratch, recorded).is_empty());
            assert_eq!(tailscale.changes.borrow().len(), 1, "nothing was turned off");
        }
    }
    // Beside a command that works: setup's own is recorded and turned off, theirs stays.
    let (tailscale, scratch) = (Tailscale::new(), computer());
    *tailscale.meanwhile.borrow_mut() = Some((8443, "/".to_string()));
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
    assert_eq!(made.address, format!("https://{HOST}"));
    with(&tailscale, &scratch, |place| turn_off(place, &made.as_setting(), PORT));
    assert_eq!(tailscale.served(), [entry(8443, "/", "http://127.0.0.1:8362")]);
}

/// A line that was served on 443 before the command ran is not the command's.
#[test]
fn a_line_that_was_there_before_is_not_setups() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    tailscale.handlers.borrow_mut().insert((443, "/".to_string()), "http://127.0.0.1:8362".to_string());
    tailscale.on.set(On::Fails);
    let made = with(&tailscale, &scratch, |place| tailscale_on(place, PORT));
    assert_eq!(made, Err(NoAddress::TailscaleBusy));
    assert!(with(&tailscale, &scratch, recorded).is_empty());
    assert_eq!(tailscale.served(), [entry(443, "/", "http://127.0.0.1:8362")]);
}

#[test]
fn a_status_that_says_no_state_or_ends_badly_is_no_answer() {
    let running = "{ \"BackendState\": \"Running\" }";
    for answer in [(0, "{}"), (0, "not json"), (0, "{ \"BackendState\": 3 }"), (0, ""), (1, running)] {
        let (tailscale, scratch) = (Tailscale::new(), computer());
        with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap();
        tailscale.status.set(Some("{}\n"));
        tailscale.state_answer.set(Some(answer));
        let off =
            with(&tailscale, &scratch, |place| turn_off_recorded(place, AddressSource::Tailscale, PORT));
        assert!(matches!(off, TurnedOff::Failed(OffFailure::NotAsked(_))), "{answer:?}: {off:?}");
        assert_eq!(with(&tailscale, &scratch, recorded).len(), 1, "{answer:?}");
    }
}

/// The whole of what is said when a later step fails and the funnel is turned off again: what the
/// tool said stands in it with one period, not two.
#[test]
fn a_funnel_turned_off_again_is_said_so_after_the_reason() {
    let (tailscale, scratch) = (Tailscale::new(), computer());
    tailscale.on.set(On::ServesOnlyThenFails);
    let refused = with(&tailscale, &scratch, |place| tailscale_on(place, PORT)).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "Tailscale did not turn Funnel on: Tailscale is stopped. The funnel setup had just turned on was turned off again."
    );
}
