#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What setup and uninstall leave on, or delete wrongly (bundle B of the review of
//! 2026-11-29), in a scratch home with stand-ins that only record how they were called.
//! No real `launchctl`, `systemctl`, `tailscale` or `cloudflared`, no real home folder, start-up
//! file or tunnel is read, asked or changed here.
//!
//! One guard, one test: each test below fails alone when the guard it names is taken out.

mod support;

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use support::{Fake, Scratch, failed, said};
use tenawa_capture::{Shell, line_marker};
use tenawa_setup::address::{
    cloudflare_on, recorded_checked, tailscale_on, tailscale_on_telling, turn_off, turn_off_recorded,
};
use tenawa_setup::autostart::{entry_file, register, service_entry, unregister};
use tenawa_setup::made::{create_own_folders, remember_engine_start, remember_no_address};
use tenawa_setup::{
    AutoStartError, EntryKind, Forwards, LoaderProblem, NoAddress, OffFailure, Os, PurgeError, RunError,
    ShellFileError, TurnedOff, capture_off, capture_on, purge,
};
use tenawa_store::{AddressSource, Others, OutsideAddress};

const PORT: u16 = 8362;
const FUNNEL_OFF: &str = "tailscale funnel --https=443 --set-path=/ off";
const STATUS: &str = "tailscale funnel status --json";

/// What `tailscale funnel status --json` says with a funnel at `https://<host>/` in front of `target`.
fn funnel_to(target: &str) -> String {
    format!(
        "{{\"TCP\":{{\"443\":{{\"HTTPS\":true}}}},\"Web\":{{\"box.tail1234.ts.net:443\":{{\"Handlers\":{{\"/\":{{\"Proxy\":\"{target}\"}}}}}}}},\"AllowFunnel\":{{\"box.tail1234.ts.net:443\":true}}}}\n"
    )
}

/// What the status says with a funnel at `https://<host>/` whose handler is no forward: it serves files.
const FUNNEL_OF_FILES: &str = "{\"TCP\":{\"443\":{\"HTTPS\":true}},\"Web\":{\"box.tail1234.ts.net:443\":{\"Handlers\":{\"/\":{\"Path\":\"/srv/site\"}}}},\"AllowFunnel\":{\"box.tail1234.ts.net:443\":true}}\n";

/// A `tailscale` that serves one funnel at `https://box.tail1234.ts.net/`: where it forwards
/// to is `proxy` (none: no funnel is on). `refuses_off`: turning it off fails.
struct Tailscale {
    proxy: RefCell<Option<String>>,
    refuses_off: Cell<bool>,
    /// The funnel that is on serves files: its handler is no forward.
    serves_files: Cell<bool>,
}

impl Tailscale {
    fn new(proxy: Option<&str>) -> Tailscale {
        Tailscale {
            proxy: RefCell::new(proxy.map(str::to_string)),
            refuses_off: Cell::new(false),
            serves_files: Cell::new(false),
        }
    }

    fn fake(&self) -> Fake<'_> {
        Fake::new(move |line, _| {
            Ok(match line {
                STATUS => match self.proxy.borrow().as_deref() {
                    Some(_) if self.serves_files.get() => said(FUNNEL_OF_FILES),
                    Some(target) => said(&funnel_to(target)),
                    None => said("{}\n"),
                },
                "tailscale status --json" => said("{ \"BackendState\": \"Running\" }\n"),
                FUNNEL_OFF if self.refuses_off.get() => failed(1, "Tailscale is stopped.\n"),
                FUNNEL_OFF => {
                    *self.proxy.borrow_mut() = None;
                    said("")
                }
                other => match other.strip_prefix("tailscale funnel --bg ") {
                    Some(port) => {
                        *self.proxy.borrow_mut() = Some(format!("http://127.0.0.1:{port}"));
                        said("Available on the internet:\n")
                    }
                    None => panic!("unexpected: {other}"),
                },
            })
        })
    }
}

fn record_file(scratch: &Scratch) -> PathBuf {
    scratch.dirs().data.join("setup-made")
}

fn record_of(scratch: &Scratch) -> String {
    fs::read_to_string(record_file(scratch)).unwrap_or_default()
}

/// A record written by hand (an earlier version's, or one with a line another version wrote).
fn write_record(scratch: &Scratch, text: &str) {
    fs::create_dir_all(scratch.dirs().data).unwrap();
    fs::write(record_file(scratch), text).unwrap();
}

/// Bytes that are no text: a record that is there and cannot be read.
const NOT_TEXT: &[u8] = b"funnel\t443\t/\n\xff\xfe\n";

fn unreadable_record(scratch: &Scratch) {
    fs::create_dir_all(scratch.dirs().data).unwrap();
    fs::write(record_file(scratch), NOT_TEXT).unwrap();
}

fn tailscale_setting() -> OutsideAddress {
    OutsideAddress { address: "https://box.tail1234.ts.net".to_string(), made_by: AddressSource::Tailscale }
}

// ---------------------------------------------------------------- B1

#[test]
fn a_funnel_setup_turned_on_is_found_by_the_port_it_was_turned_on_for_when_it_is_turned_off() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let tailscale = Tailscale::new(None);
    let fake = tailscale.fake();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let made = tailscale_on(&place, 7777).unwrap();
    assert!(made.turned_on && made.setups);
    assert!(record_of(&scratch).contains("funnel-to\t443\t/\t7777\n"), "{}", record_of(&scratch));

    // The person changed `[remote] port` to 9999 meanwhile: the funnel still forwards to 7777,
    // and it is still setup's.
    fake.clear();
    let turned = turn_off(&place, &made.as_setting(), 9999);
    assert_eq!(turned, TurnedOff::Off { left: None });
    assert_eq!(fake.runs(), [STATUS, FUNNEL_OFF, STATUS, "tailscale status --json"]);
    assert_eq!(*tailscale.proxy.borrow(), None);
    // Forgotten once it is off: both lines.
    let kept = record_of(&scratch);
    assert!(!kept.lines().any(|line| line.starts_with("funnel")), "{kept}");
}

#[test]
fn setups_own_funnel_to_a_former_port_is_turned_off_before_the_new_one_is_turned_on() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let tailscale = Tailscale::new(None);
    let fake = tailscale.fake();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    tailscale_on(&place, 7777).unwrap();
    let before = record_of(&scratch);

    // The old one cannot be turned off: nothing is turned on, nothing is forgotten, and the
    // failure says how to turn it off by hand.
    tailscale.refuses_off.set(true);
    fake.clear();
    let refused = tailscale_on(&place, 8888).unwrap_err();
    let NoAddress::OldFunnel { problem, by_hand } = &refused else { panic!("{refused:?}") };
    assert_eq!(*problem, OffFailure::NotTurnedOff("Tailscale is stopped.".to_string()));
    assert_eq!(by_hand, FUNNEL_OFF);
    assert_eq!(fake.runs(), [STATUS, FUNNEL_OFF, STATUS]);
    assert_eq!(tailscale.proxy.borrow().as_deref(), Some("http://127.0.0.1:7777"));
    assert_eq!(record_of(&scratch), before);

    // It can: the old one goes first, then the new one is turned on and recorded.
    tailscale.refuses_off.set(false);
    fake.clear();
    let made = tailscale_on(&place, 8888).unwrap();
    assert!(made.turned_on && made.setups, "{made:?}");
    assert_eq!(
        fake.runs(),
        [
            STATUS,
            FUNNEL_OFF,
            STATUS,
            "tailscale status --json",
            STATUS,
            "tailscale status --json",
            "tailscale funnel --bg 8888",
            STATUS
        ],
        "the old one off first, then the new one on"
    );
    assert_eq!(tailscale.proxy.borrow().as_deref(), Some("http://127.0.0.1:8888"));
    let kept = record_of(&scratch);
    assert!(kept.contains("funnel\t443\t/\n") && kept.contains("funnel-to\t443\t/\t8888\n"), "{kept}");
    assert!(!kept.contains("7777"), "{kept}");
}

#[test]
fn a_funnel_that_somebody_pointed_at_the_present_port_is_not_setups_although_the_record_names_its_place() {
    // The record says setup turned on 443 `/` for port 7777. The funnel there forwards to the
    // present port now: it is not the one setup turned on, so it is the person's, and the
    // record is forgotten (it is not turned off by a later run).
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    write_record(&scratch, "funnel\t443\t/\nfunnel-to\t443\t/\t7777\n");
    let tailscale = Tailscale::new(Some("http://127.0.0.1:8362"));
    let fake = tailscale.fake();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let made = tailscale_on(&place, PORT).unwrap();
    assert!(!made.setups && !made.turned_on, "{made:?}");
    assert_eq!(fake.runs(), [STATUS]);
    assert_eq!(record_of(&scratch), "");
}

#[test]
fn a_record_without_a_local_port_and_a_funnel_there_that_forwards_elsewhere_is_left_on_forgotten_and_said_when_turning_off()
 {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let tailscale = Tailscale::new(Some("http://127.0.0.1:3000"));
    let fake = tailscale.fake();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    // An earlier version's record, and a funnel at that place that forwards to port 3000: whose it
    // is cannot be told. It stays on, the record is forgotten, and what is on is said; no failure.
    for turn in [0, 1] {
        write_record(&scratch, "funnel\t443\t/\n");
        let turned = if turn == 0 {
            turn_off_recorded(&place, AddressSource::Tailscale, PORT)
        } else {
            turn_off(&place, &tailscale_setting(), PORT)
        };
        let TurnedOff::LeftOnUnknown(left) = &turned else { panic!("{turned:?}") };
        assert_eq!(
            (left.https_port, left.path.as_str(), &left.forwards, left.by_hand.as_str()),
            (443, "/", &Forwards::To("http://127.0.0.1:3000".to_string()), FUNNEL_OFF)
        );
        assert_eq!(record_of(&scratch), "", "the record is forgotten");
        assert_eq!(tailscale.proxy.borrow().as_deref(), Some("http://127.0.0.1:3000"), "it stays on");
    }
    // A funnel there whose handler is no forward (it serves files) is left on the same way, and is
    // carried as what it is: no address, no text to print as one.
    write_record(&scratch, "funnel\t443\t/\n");
    tailscale.serves_files.set(true);
    let turned = turn_off_recorded(&place, AddressSource::Tailscale, PORT);
    let TurnedOff::LeftOnUnknown(left) = &turned else { panic!("{turned:?}") };
    assert_eq!((left.https_port, left.path.as_str(), &left.forwards), (443, "/", &Forwards::NotAForward));
    assert_eq!(record_of(&scratch), "", "the record is forgotten");
    // Nothing but the question was asked.
    assert_eq!(fake.runs(), [STATUS, STATUS, STATUS]);
}

#[test]
fn a_record_without_a_local_port_and_a_funnel_there_that_forwards_elsewhere_is_left_on_forgotten_and_said_when_turning_on()
 {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    write_record(&scratch, "funnel\t443\t/\n");
    let tailscale = Tailscale::new(Some("http://127.0.0.1:3000"));
    let fake = tailscale.fake();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    // Port 443 is busy with something else (as it was before this bundle), and the person is told
    // what is on; the record is forgotten, nothing is turned on or off.
    let (made, left_on) = tailscale_on_telling(&place, PORT);
    assert_eq!(made.unwrap_err(), NoAddress::TailscaleBusy);
    let left = left_on.unwrap();
    assert_eq!(
        (&left.forwards, left.by_hand.as_str()),
        (&Forwards::To("http://127.0.0.1:3000".to_string()), FUNNEL_OFF)
    );
    assert_eq!(fake.runs(), [STATUS]);
    assert_eq!(tailscale.proxy.borrow().as_deref(), Some("http://127.0.0.1:3000"));
    assert_eq!(record_of(&scratch), "");
}

#[test]
fn a_record_without_a_local_port_is_brought_up_to_date_when_the_funnel_forwards_to_the_present_port() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    write_record(&scratch, "funnel\t443\t/\nengine-start\tchosen\n");
    let tailscale = Tailscale::new(Some("http://127.0.0.1:8362"));
    let fake = tailscale.fake();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    // It is setup's, as it always was; nothing is turned on, and no word of "left on".
    let (made, left_on) = tailscale_on_telling(&place, PORT);
    let made = made.unwrap();
    assert!(made.setups && !made.turned_on, "{made:?}");
    assert_eq!(left_on, None);
    assert_eq!(fake.runs(), [STATUS]);
    // The record now carries the local port, directly after the funnel line.
    assert!(
        record_of(&scratch).contains("funnel\t443\t/\nfunnel-to\t443\t/\t8362\n"),
        "{}",
        record_of(&scratch)
    );
    assert!(record_of(&scratch).contains("engine-start\tchosen\n"));
}

#[test]
fn a_local_port_line_of_another_place_is_not_paired_with_the_funnel() {
    // The `funnel-to` line names another path (a line left behind by another funnel), and
    // another HTTPS port: neither is this funnel's local port. The record is then an earlier
    // version's, and the funnel that forwards to the present port is turned off as it was.
    for left_behind in ["funnel-to\t443\t/other\t9999\n", "funnel-to\t444\t/\t9999\n"] {
        let scratch = Scratch::new();
        scratch.stand_in("tailscale");
        write_record(&scratch, &format!("funnel\t443\t/\n{left_behind}"));
        let tailscale = Tailscale::new(Some("http://127.0.0.1:8362"));
        let fake = tailscale.fake();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, Os::MacOs);

        let turned = turn_off_recorded(&place, AddressSource::Tailscale, PORT);
        assert_eq!(turned, TurnedOff::Off { left: None }, "{left_behind:?}");
        assert_eq!(fake.runs(), [STATUS, FUNNEL_OFF, STATUS, "tailscale status --json"], "{left_behind:?}");
    }
}

#[test]
fn a_local_port_line_that_does_not_directly_follow_the_funnel_line_is_stale_and_is_not_its_port() {
    // What an earlier version leaves: it forgot only the `funnel` line (the `funnel-to` line of the
    // funnel it had turned on stays), and later turned on `443 /` again, for another port, with a
    // new `funnel` line at the end. The old `funnel-to` line has the same HTTPS port and path, and
    // names the old local port 7777: it must not be taken for the port of the new funnel, which
    // forwards to the present port.
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    write_record(&scratch, "funnel-to\t443\t/\t7777\nengine-start\tchosen\nfunnel\t443\t/\n");
    let tailscale = Tailscale::new(Some("http://127.0.0.1:8362"));
    let fake = tailscale.fake();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let turned = turn_off_recorded(&place, AddressSource::Tailscale, PORT);
    assert_eq!(turned, TurnedOff::Off { left: None });
    assert_eq!(fake.runs(), [STATUS, FUNNEL_OFF, STATUS, "tailscale status --json"]);
    assert_eq!(tailscale.proxy.borrow().as_deref(), None);
}

#[test]
fn a_record_line_of_a_version_that_does_not_know_a_word_is_kept_when_it_writes_the_record() {
    // What an earlier binary does: it changes the record with entries it knows, and the line of
    // the new word (`funnel-to`) stays as it is.
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let text = "funnel\t443\t/\nfunnel-to\t443\t/\t7777\nsome-newer-word\tx\ty\n";
    write_record(&scratch, text);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    remember_no_address(&place).unwrap();
    remember_engine_start(&place, None).unwrap();
    let kept = record_of(&scratch);
    for line in text.lines() {
        assert!(kept.lines().any(|kept| kept == line), "`{line}` is gone from:\n{kept}");
    }
}

// ---------------------------------------------------------------- B2

#[test]
fn a_launchctl_that_gave_no_answer_is_not_taken_for_an_entry_that_is_not_loaded() {
    // No answer: it did not finish in time, could not be started, or failed in some other way
    // than by saying that there is no such service. The file stays; a later run asks again.
    type Answer = fn() -> Result<tenawa_setup::Ran, RunError>;
    let no_answers: [(&str, Answer); 3] = [
        ("did not finish", || {
            Err(RunError::TimedOut {
                program: PathBuf::from("launchctl"),
                limit: std::time::Duration::from_secs(30),
                said: None,
            })
        }),
        ("could not be started", || {
            Err(RunError::Start { program: PathBuf::from("launchctl"), problem: "Permission denied".into() })
        }),
        ("failed some other way", || Ok(failed(1, "Operation not permitted\n"))),
    ];
    for (what, answer) in no_answers {
        for file_is_there in [true, false] {
            let scratch = Scratch::new();
            scratch.stand_in("launchctl");
            let fake = Fake::new(move |line, _| {
                assert!(line.starts_with("launchctl print "), "nothing but the question is asked: {line}");
                answer()
            });
            let env = scratch.env(&[]);
            let lookup = |key: &str| env.get(key).cloned();
            let place = scratch.place(&lookup, &fake, Os::MacOs);
            let file = entry_file(&place, EntryKind::Service);
            if file_is_there {
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(&file, "<plist/>\n").unwrap();
            }

            let left = unregister(&place, EntryKind::Service).unwrap_err();
            assert!(matches!(left, AutoStartError::NotUnloaded { .. }), "{what}: {left:?}");
            assert_eq!(file.exists(), file_is_there, "{what}");
            assert_eq!(fake.runs().len(), 1, "{what}: {:?}", fake.runs());
        }
    }

    // An answer that does say it, with exit code 113 and nothing said (a `launchctl` that words it
    // differently). (The words with another exit code are the answer of the older tests.)
    {
        let answer = failed(113, "");
        let scratch = Scratch::new();
        scratch.stand_in("launchctl");
        let fake = Fake::new(move |_, _| Ok(answer.clone()));
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        let file = entry_file(&place, EntryKind::Service);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "<plist/>\n").unwrap();

        let gone = unregister(&place, EntryKind::Service).unwrap();
        assert_eq!((gone.existed, gone.unloaded), (true, false));
        assert!(!file.exists());
    }
}

// ---------------------------------------------------------------- B3

#[test]
fn a_record_that_cannot_be_read_is_not_written_over() {
    let scratch = Scratch::new();
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let error = remember_no_address(&place).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("cannot be read"), "{error}");
    assert_eq!(fs::read(record_file(&scratch)).unwrap(), NOT_TEXT);
}

#[test]
fn turning_on_a_funnel_with_a_record_that_cannot_be_read_asks_and_turns_on_nothing() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let refused = tailscale_on(&place, PORT).unwrap_err();
    assert!(matches!(refused, NoAddress::RecordUnreadable(_)), "{refused:?}");
    assert_eq!(fs::read(record_file(&scratch)).unwrap(), NOT_TEXT);
}

#[test]
fn making_a_tunnel_with_a_record_that_cannot_be_read_runs_nothing() {
    let scratch = Scratch::new();
    scratch.stand_in("cloudflared");
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let refused = cloudflare_on(&place, PORT, Some("tenawa.example.com"), None).unwrap_err();
    assert!(matches!(refused, NoAddress::RecordUnreadable(_)), "{refused:?}");
}

#[test]
fn a_funnel_is_not_called_not_setups_when_the_record_cannot_be_read() {
    // Turning off the address in the settings: the record is what says that the funnel is
    // setup's. Nothing is asked and nothing is turned off.
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let turned = turn_off(&place, &tailscale_setting(), PORT);
    assert!(matches!(turned, TurnedOff::Failed(OffFailure::RecordUnreadable(_))), "{turned:?}");
}

#[test]
fn what_the_record_names_of_a_funnel_is_not_nothing_when_it_cannot_be_read() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let turned = turn_off_recorded(&place, AddressSource::Tailscale, PORT);
    assert!(matches!(turned, TurnedOff::Failed(OffFailure::RecordUnreadable(_))), "{turned:?}");
}

#[test]
fn what_the_record_names_of_a_tunnel_is_not_nothing_when_it_cannot_be_read() {
    let scratch = Scratch::new();
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let turned = turn_off_recorded(&place, AddressSource::Cloudflare, PORT);
    assert!(matches!(turned, TurnedOff::Failed(OffFailure::RecordUnreadable(_))), "{turned:?}");
}

#[test]
fn what_is_recorded_is_not_nothing_when_the_record_cannot_be_read() {
    let scratch = Scratch::new();
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    assert!(recorded_checked(&place).is_err());
    // ... and a record that is not there is empty.
    fs::remove_file(record_file(&scratch)).unwrap();
    assert_eq!(recorded_checked(&place), Ok(Vec::new()));
}

#[test]
fn on_linux_a_unit_stays_when_systemd_cannot_be_told_and_the_record_cannot_be_read() {
    let scratch = Scratch::new();
    scratch.stand_in("systemctl");
    unreadable_record(&scratch);
    // systemd cannot be told (there is none for this user).
    let fake = Fake::new(|_, _| Ok(failed(1, "Failed to connect to bus\n")));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);
    let unit = entry_file(&place, EntryKind::Service);
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::write(&unit, "[Unit]\n").unwrap();

    let left = unregister(&place, EntryKind::Service).unwrap_err();
    assert!(
        matches!(&left, AutoStartError::NotUnloaded { problem: LoaderProblem::RecordUnreadable { .. }, .. }),
        "{left:?}"
    );
    assert!(unit.is_file());
    assert_eq!(fs::read(record_file(&scratch)).unwrap(), NOT_TEXT);
}

#[test]
fn an_entry_is_not_written_or_loaded_with_a_record_that_cannot_be_read() {
    let scratch = Scratch::new();
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let before = support::tree(&scratch.home());
    let refused = register(&place, &service_entry(&place)).unwrap_err();
    assert!(matches!(refused, AutoStartError::RecordUnreadable(_)), "{refused:?}");
    assert_eq!(support::tree(&scratch.home()), before);
}

#[test]
fn no_folder_is_made_for_tenawa_with_a_record_that_cannot_be_read() {
    let scratch = Scratch::new();
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    assert!(create_own_folders(&place).is_err());
    assert!(!scratch.dirs().config.exists(), "a folder was made that nobody would remember");
}

#[test]
fn the_capture_line_is_taken_out_of_no_file_when_the_record_that_names_them_cannot_be_read() {
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    fs::write(&zshrc, "export A=1\n").unwrap();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    capture_on(&place, Shell::Zsh).unwrap();
    let with_line = fs::read(&zshrc).unwrap();
    assert!(String::from_utf8_lossy(&with_line).contains(&line_marker()));
    unreadable_record(&scratch);

    let off = capture_off(&place);
    assert!(off.files.is_empty(), "{:?}", off.files);
    assert!(matches!(off.left.as_slice(), [ShellFileError::RecordUnreadable(_)]), "{:?}", off.left);
    assert_eq!(fs::read(&zshrc).unwrap(), with_line);
}

#[test]
fn nothing_is_purged_when_the_record_that_names_what_setup_made_cannot_be_read() {
    let scratch = Scratch::new();
    unreadable_record(&scratch);
    fs::create_dir_all(scratch.dirs().config).unwrap();
    fs::write(scratch.dirs().config.join("settings.toml"), "language = \"ko\"\n").unwrap();
    fs::write(scratch.dirs().data.join("connections.json"), "[]\n").unwrap();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let others = Others {
        data_files: &["service.lock"],
        data_folders: &[],
        config_files: &[],
        agents: "agents",
        last: None,
    };

    let before = support::tree(scratch.root());
    let refused = purge(&place, &others).unwrap_err();
    assert!(matches!(refused, PurgeError::RecordUnreadable(_)), "{refused:?}");
    assert!(refused.to_string().ends_with("Nothing was deleted."), "{refused}");
    assert_eq!(support::tree(scratch.root()), before);
}

#[test]
fn no_start_up_file_is_written_with_a_record_that_cannot_be_read() {
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    fs::write(&zshrc, "export A=1\n").unwrap();
    unreadable_record(&scratch);
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let before = support::tree(&scratch.home());
    let refused = capture_on(&place, Shell::Zsh).unwrap_err();
    assert!(matches!(refused, ShellFileError::RecordUnreadable(_)), "{refused:?}");
    assert_eq!(support::tree(&scratch.home()), before);
    assert_eq!(fs::read(record_file(&scratch)).unwrap(), NOT_TEXT);
}

#[test]
fn no_folder_setup_made_is_removed_when_the_record_that_says_so_cannot_be_read() {
    // The entry's file is taken away (nothing needs the record for that on macOS), but the
    // folders that were setup's and are empty now stay: "the record does not say so" is not
    // what was found.
    let scratch = Scratch::new();
    scratch.stand_in("launchctl");
    let fake = Fake::new(|line, _| {
        Ok(if line.contains(" print ") { failed(113, "Could not find service\n") } else { said("") })
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let file = register(&place, &service_entry(&place)).unwrap().file;
    let folder = file.parent().unwrap().to_path_buf();
    assert!(folder.is_dir());
    unreadable_record(&scratch);

    let gone = unregister(&place, EntryKind::Service).unwrap();
    assert!(gone.existed && !file.exists());
    assert!(folder.is_dir(), "a folder was removed on the word of a record nobody could read");
}

// ---------------------------------------------------------------- B4

/// "Another program" appends a line to the start-up file that is about to be put back.
fn another_program_writes_to(fake: &Fake<'_>, file: &Path) {
    let file = file.to_path_buf();
    *fake.meanwhile.borrow_mut() = Some(Box::new(move |target: &Path| {
        if target == file {
            let mut text = fs::read(&file).unwrap_or_default();
            text.extend_from_slice(b"export B=2 # another program\n");
            fs::write(&file, text).unwrap();
        }
    }));
}

#[test]
fn a_start_up_file_that_was_edited_meanwhile_is_not_written_back_over() {
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    fs::write(&zshrc, "export A=1\n").unwrap();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let on = capture_on(&place, Shell::Zsh).unwrap();
    let written = fs::read_to_string(&zshrc).unwrap();
    assert!(written.contains(&line_marker()) && written.contains("export A=1\n"), "{written}");

    another_program_writes_to(&fake, &zshrc);
    let left = on.take_back(&place);
    assert_eq!(left.as_slice(), std::slice::from_ref(&zshrc));
    // What it holds is what this run wrote and what the other program added: not touched.
    let now = fs::read_to_string(&zshrc).unwrap();
    assert_eq!(now, format!("{written}export B=2 # another program\n"));
    // The record still names it as a file that holds the line.
    assert!(record_of(&scratch).contains(&format!("line\t{}\n", zshrc.display())), "{}", record_of(&scratch));
}

#[test]
fn a_start_up_file_this_run_created_is_not_deleted_when_another_program_wrote_to_it_meanwhile() {
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let on = capture_on(&place, Shell::Zsh).unwrap();
    let written = fs::read_to_string(&zshrc).unwrap();
    assert!(written.contains(&line_marker()));

    another_program_writes_to(&fake, &zshrc);
    let left = on.take_back(&place);
    assert_eq!(left.as_slice(), std::slice::from_ref(&zshrc));
    assert_eq!(fs::read_to_string(&zshrc).unwrap(), format!("{written}export B=2 # another program\n"));
    // Still named: made by setup, and holding the line.
    let record = record_of(&scratch);
    assert!(record.contains(&format!("made\t{}\n", zshrc.display())), "{record}");
    assert!(record.contains(&format!("line\t{}\n", zshrc.display())), "{record}");
}
