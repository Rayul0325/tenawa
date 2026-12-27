#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The outside address on Windows with a real process (decision 0122): a
//! stand-in `tailscale.exe`, built here, started the way setup starts any
//! program (the real [`System`] boundary).
//!
//! The only `PATH` handed over is the scratch folder of the stand-in, so no
//! Tailscale of this computer can be found: a test stops before it asks
//! anything when what would be run is not the stand-in.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tenawa_core::names::Dirs;
use tenawa_setup::address::{tailscale_on, turn_off, turn_off_recorded};
use tenawa_setup::{Arch, NoAddress, OffFailure, Os, Place, Platform, System, TurnedOff, find_program};
use tenawa_store::AddressSource;

const PORT: u16 = 8362;

/// The stand-in: it keeps what it was asked in `asked.txt` next to itself,
/// is "on" while the file `on` is there, and answers as the file `mode` says.
const STAND_IN: &str = r##"
use std::io::Write;
fn main() {
    let here = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let line = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let root = std::env::var("SystemRoot").is_ok();
    let mut asked = std::fs::OpenOptions::new().create(true).append(true).open(here.join("asked.txt")).unwrap();
    writeln!(asked, "{line} SystemRoot={root}").unwrap();
    match std::fs::read_to_string(here.join("mode")).unwrap_or_default().as_str() {
        "fail" => {
            eprintln!("failed to connect to local Tailscale service");
            std::process::exit(1);
        }
        "hang" => std::thread::sleep(std::time::Duration::from_secs(120)),
        _ => {}
    }
    let on = here.join("on");
    match line.as_str() {
        "status --json" => {
            let state = std::fs::read_to_string(here.join("state")).unwrap_or_else(|_| "Running".to_string());
            print!("{{\"BackendState\":\"{state}\"}}\r\n");
        }
        "funnel status --json" if on.exists() => print!(
            "{{\r\n \"TCP\": {{ \"443\": {{ \"HTTPS\": true }} }},\r\n \"Web\": {{ \"box.tail1234.ts.net:443\": {{ \"Handlers\": {{ \"/\": {{ \"Proxy\": \"http://127.0.0.1:8362\" }} }} }} }},\r\n \"AllowFunnel\": {{ \"box.tail1234.ts.net:443\": true }}\r\n}}\r\n"
        ),
        "funnel status --json" => print!("{{}}\r\n"),
        "funnel --bg 8362" => std::fs::write(on, "").unwrap(),
        "funnel --https=443 --set-path=/ off" => {
            if std::fs::read_to_string(here.join("mode")).unwrap_or_default() != "keeps" {
                std::fs::remove_file(on).unwrap();
            }
        }
        other => {
            eprintln!("unexpected: {other}");
            std::process::exit(9);
        }
    }
}
"##;

/// A scratch folder with the stand-in in `bin`, and tenawa's folders.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("wt-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("bin")).unwrap();
        let source = root.join("stand_in.rs");
        fs::write(&source, STAND_IN).unwrap();
        // The compiler that stands next to the cargo that built this test.
        let rustc = Path::new(env!("CARGO")).with_file_name("rustc.exe");
        let built = Command::new(rustc)
            .arg("--edition=2024")
            .arg("-o")
            .arg(root.join("bin").join("tailscale.exe"))
            .arg(&source)
            .status()
            .unwrap();
        assert!(built.success(), "the stand-in was not built");
        let scratch = Scratch { root };
        // Before anything is asked: what setup would run is the stand-in.
        let found = find_program(&scratch.path_variable(), "tailscale").expect("the stand-in is found");
        assert_eq!(found, scratch.root.join("bin").join("tailscale.exe"));
        scratch
    }

    fn path_variable(&self) -> String {
        self.root.join("bin").display().to_string()
    }

    fn at<T>(&self, work: impl FnOnce(&Place<'_>) -> T) -> T {
        let env = |key: &str| match key {
            "Path" => Some(self.path_variable()),
            "SystemRoot" => std::env::var("SystemRoot").ok(),
            _ => None,
        };
        let boundary = System;
        work(&Place {
            home: self.root.join("home"),
            env: &env,
            dirs: Dirs { config: self.root.join("config"), data: self.root.join("data") },
            program: self.root.join("tenawa.exe"),
            platform: Platform { os: Os::Windows, arch: Arch::X86_64 },
            uid: 0,
            apps_root: self.root.join("apps"),
            boundary: &boundary,
        })
    }

    /// What the stand-in was asked, each line once it was given.
    fn asked(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("bin").join("asked.txt"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn mode(&self, mode: &str) {
        fs::write(self.root.join("bin").join("mode"), mode).unwrap();
    }

    fn record(&self) -> String {
        fs::read_to_string(self.root.join("data").join("setup-made")).unwrap_or_default()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_funnel_is_turned_on_recorded_and_turned_off_through_a_real_process() {
    let scratch = Scratch::new("on-off");
    let made = scratch.at(|place| tailscale_on(place, PORT)).unwrap();
    assert_eq!((made.address.as_str(), made.setups), ("https://box.tail1234.ts.net", true));
    assert!(scratch.record().contains("funnel\t443\t/"), "{}", scratch.record());
    let off = scratch.at(|place| turn_off(place, &made.as_setting(), PORT));
    assert_eq!(off, TurnedOff::Off { left: None });
    assert!(!scratch.record().contains("funnel"), "{}", scratch.record());
    assert_eq!(
        scratch.asked(),
        [
            "funnel status --json SystemRoot=true",
            "status --json SystemRoot=true",
            "funnel --bg 8362 SystemRoot=true",
            "funnel status --json SystemRoot=true",
            "funnel status --json SystemRoot=true",
            "funnel --https=443 --set-path=/ off SystemRoot=true",
            "funnel status --json SystemRoot=true",
            "status --json SystemRoot=true",
        ]
    );
}

#[test]
fn a_tailscale_that_fails_or_never_ends_changes_nothing() {
    let scratch = Scratch::new("no-answer");
    scratch.at(|place| tailscale_on(place, PORT)).unwrap();
    let record = scratch.record();
    for mode in ["fail", "hang"] {
        scratch.mode(mode);
        let off = scratch.at(|place| turn_off_recorded(place, AddressSource::Tailscale, PORT));
        assert!(matches!(off, TurnedOff::Failed(OffFailure::NotAsked(_))), "{mode}: {off:?}");
        let made = scratch.at(|place| tailscale_on(place, PORT));
        assert!(matches!(made, Err(NoAddress::TailscaleNotReady(_))), "{mode}: {made:?}");
        assert_eq!(scratch.record(), record, "{mode}");
    }
    let changes: Vec<String> =
        scratch.asked().into_iter().filter(|line| !line.contains("status --json")).collect();
    assert_eq!(changes, ["funnel --bg 8362 SystemRoot=true"]);
}

#[test]
fn a_funnel_that_is_not_seen_to_be_off_stays_recorded() {
    let scratch = Scratch::new("not-off");
    scratch.at(|place| tailscale_on(place, PORT)).unwrap();
    let record = scratch.record();
    // The command ends well and the funnel is still served.
    scratch.mode("keeps");
    let off = scratch.at(|place| turn_off_recorded(place, AddressSource::Tailscale, PORT));
    assert_eq!(off, TurnedOff::Failed(OffFailure::StillThere));
    assert_eq!(scratch.record(), record);
    // Signed out, Tailscale shows nothing at all: that is not "off".
    fs::remove_file(scratch.root.join("bin").join("on")).unwrap();
    fs::write(scratch.root.join("bin").join("state"), "NeedsLogin").unwrap();
    let off = scratch.at(|place| turn_off_recorded(place, AddressSource::Tailscale, PORT));
    assert_eq!(off, TurnedOff::Failed(OffFailure::TailscaleNotRunning("NeedsLogin".to_string())));
    assert_eq!(scratch.record(), record);
}
