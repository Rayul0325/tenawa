#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The outside address on Windows (decision 0122): a Tailscale funnel, and no
//! Cloudflare tunnel.
//!
//! The kind of computer is a value of the `Place`, so these run on every
//! computer. `tailscale.exe` is a stand-in inside this process ([`Tailscale`]);
//! the file of that name on the scratch `PATH` is never run. No real Tailscale
//! is asked, turned on or turned off.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tenawa_core::names::Dirs;
use tenawa_setup::address::{
    cloudflare_offered, cloudflare_on, has_cloudflared, has_tailscale, off_by_hand, recorded, tailscale_on,
    turn_off, turn_off_recorded,
};
use tenawa_setup::{
    Arch, Boundary, Call, FetchError, NoAddress, OffFailure, Os, Place, Platform, Ran, RunError, TurnedOff,
};
use tenawa_store::{AddressSource, OutsideAddress};

const PORT: u16 = 8362;
const ADDRESS: &str = "https://box.tail1234.ts.net";

/// A scratch computer, deleted when dropped: programs on its `PATH`, and
/// tenawa's folders.
struct Scratch {
    root: PathBuf,
    env: BTreeMap<String, String>,
}

impl Scratch {
    /// With `programs` (file names) on the `PATH`, which Windows calls `Path`.
    fn new(programs: &[&str]) -> Scratch {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let name = format!("wa-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for program in programs {
            let file = bin.join(program);
            fs::write(&file, "a stand-in that nothing runs").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let env = BTreeMap::from([
            ("Path".to_string(), format!("{}{MAIN_SEPARATOR}", bin.display())),
            ("SystemRoot".to_string(), r"C:\Windows".to_string()),
        ]);
        Scratch { root, env }
    }

    fn at<T>(&self, boundary: &dyn Boundary, work: impl FnOnce(&Place<'_>) -> T) -> T {
        let env = |key: &str| self.env.get(key).cloned();
        work(&Place {
            home: self.root.join("home"),
            env: &env,
            dirs: Dirs { config: self.root.join("config"), data: self.root.join("data") },
            program: self.root.join("opt").join("tenawa.exe"),
            platform: Platform { os: Os::Windows, arch: Arch::X86_64 },
            uid: 0,
            apps_root: self.root.join("apps"),
            boundary,
        })
    }

    /// The lines of the setup record that name a funnel or a tunnel.
    fn record(&self) -> String {
        fs::read_to_string(self.root.join("data").join("setup-made"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.starts_with("funnel") || line.starts_with("tunnel"))
            .map(|line| format!("{line}\n"))
            .collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// What is served on the stand-in's port 443.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Served {
    #[default]
    Nothing,
    /// A funnel to tenawa's port.
    Funnel,
    /// The person's: `tailscale serve`, inside their own network only.
    PersonsServe,
}

/// Whether the stand-in answers.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Answers {
    #[default]
    Yes,
    /// Every call runs out of time.
    Never,
    /// Every call ends with 1.
    Fails,
}

#[derive(Default)]
struct Tailscale {
    served: Cell<Served>,
    answers: Cell<Answers>,
    /// What `tailscale status` says of itself; `None`: that it is running.
    state: Cell<Option<&'static str>>,
    /// The command that switches a funnel off ends well and leaves it.
    keeps: Cell<bool>,
    /// Every call, as `<file name> <arguments>`.
    ran: RefCell<Vec<String>>,
    envs: RefCell<Vec<BTreeMap<String, String>>>,
}

impl Tailscale {
    /// The calls that are not the read-only question.
    fn changes(&self) -> Vec<String> {
        self.ran.borrow().iter().filter(|line| !line.ends_with("status --json")).cloned().collect()
    }
}

impl Boundary for Tailscale {
    fn run(&self, call: &Call) -> Result<Ran, RunError> {
        let name = call.program.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name, "tailscale.exe", "only Tailscale is run: {:?}", call.args);
        let line = call.args.join(" ");
        self.ran.borrow_mut().push(format!("{name} {line}"));
        self.envs.borrow_mut().push(call.env.clone());
        match self.answers.get() {
            Answers::Never => {
                return Err(RunError::TimedOut {
                    program: call.program.clone(),
                    limit: Duration::from_secs(30),
                    said: None,
                });
            }
            Answers::Fails => {
                return Ok(Ran {
                    code: Some(1),
                    stderr: "failed to connect to local Tailscale service\r\n".to_string(),
                    ..Ran::default()
                });
            }
            Answers::Yes => {}
        }
        let said = |stdout: String| Ok(Ran { code: Some(0), stdout, stderr: String::new() });
        let status = |funnel: bool| {
            let allow = if funnel { r#", "AllowFunnel": { "box.tail1234.ts.net:443": true }"# } else { "" };
            // As a program of Windows writes its lines.
            format!(
                "{{\r\n  \"TCP\": {{ \"443\": {{ \"HTTPS\": true }} }},\r\n  \"Web\": {{ \"box.tail1234.ts.net:443\": {{ \"Handlers\": {{ \"/\": {{ \"Proxy\": \"http://127.0.0.1:{PORT}\" }} }} }} }}{allow}\r\n}}\r\n"
            )
        };
        match line.as_str() {
            "status --json" => {
                said(format!("{{\"BackendState\":\"{}\"}}\r\n", self.state.get().unwrap_or("Running")))
            }
            "funnel status --json" => said(match self.served.get() {
                Served::Nothing => "{}\r\n".to_string(),
                Served::Funnel => status(true),
                Served::PersonsServe => status(false),
            }),
            "funnel --bg 8362" => {
                self.served.set(Served::Funnel);
                said(String::new())
            }
            "funnel --https=443 --set-path=/ off" => {
                if !self.keeps.get() {
                    self.served.set(Served::Nothing);
                }
                said(String::new())
            }
            other => panic!("unexpected: {other}"),
        }
    }

    fn fetch(&self, url: &str, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        panic!("nothing is fetched: {url}")
    }
}

fn outside(made_by: AddressSource) -> OutsideAddress {
    OutsideAddress { address: ADDRESS.to_string(), made_by }
}

#[test]
fn tailscale_exe_is_found_on_the_path_of_windows_and_given_what_a_windows_program_needs() {
    // A file without the ending is no program of Windows.
    let scratch = Scratch::new(&["tailscale"]);
    let tailscale = Tailscale::default();
    assert!(!scratch.at(&tailscale, has_tailscale));
    assert_eq!(
        scratch.at(&tailscale, |place| tailscale_on(place, PORT)),
        Err(NoAddress::NotInstalled("tailscale"))
    );
    assert!(tailscale.ran.borrow().is_empty());

    let scratch = Scratch::new(&["tailscale.exe"]);
    assert!(scratch.at(&tailscale, has_tailscale));
    scratch.at(&tailscale, |place| tailscale_on(place, PORT)).unwrap();
    let env = tailscale.envs.borrow()[0].clone();
    assert_eq!(env.get("SystemRoot").map(String::as_str), Some(r"C:\Windows"));
    assert!(env.contains_key("PATH"), "{env:?}");
}

#[test]
fn a_funnel_setup_turns_on_is_https_to_127_0_0_1_recorded_and_turned_off_alone() {
    let scratch = Scratch::new(&["tailscale.exe"]);
    let tailscale = Tailscale::default();
    let made = scratch.at(&tailscale, |place| tailscale_on(place, PORT)).unwrap();
    assert_eq!((made.address.as_str(), made.turned_on, made.setups), (ADDRESS, true, true));
    assert_eq!(scratch.record(), "funnel\t443\t/\nfunnel-to\t443\t/\t8362\n");
    let by_hand = scratch.at(&tailscale, |place| off_by_hand(place, &made.as_setting()));
    assert_eq!(by_hand, ["tailscale funnel --https=443 --set-path=/ off"]);

    let off = scratch.at(&tailscale, |place| turn_off(place, &made.as_setting(), PORT));
    assert_eq!(off, TurnedOff::Off { left: None });
    assert_eq!(scratch.record(), "");
    // What was changed, in all: the funnel to the port alone, and that funnel off.
    assert_eq!(
        tailscale.changes(),
        ["tailscale.exe funnel --bg 8362", "tailscale.exe funnel --https=443 --set-path=/ off"]
    );
}

#[test]
fn what_the_person_serves_is_never_changed() {
    let scratch = Scratch::new(&["tailscale.exe"]);
    let tailscale = Tailscale::default();

    // Their `serve` entry on 443: nothing is turned on over it.
    tailscale.served.set(Served::PersonsServe);
    assert_eq!(scratch.at(&tailscale, |place| tailscale_on(place, PORT)), Err(NoAddress::TailscaleBusy));
    let off = scratch.at(&tailscale, |place| turn_off(place, &outside(AddressSource::Tailscale), PORT));
    assert!(matches!(off, TurnedOff::NotSetups { .. }), "{off:?}");

    // Their funnel to tenawa's port: used, and left on.
    tailscale.served.set(Served::Funnel);
    let made = scratch.at(&tailscale, |place| tailscale_on(place, PORT)).unwrap();
    assert!(!made.setups && !made.turned_on, "{made:?}");
    let off = scratch.at(&tailscale, |place| turn_off(place, &made.as_setting(), PORT));
    assert!(matches!(off, TurnedOff::NotSetups { .. }), "{off:?}");
    assert_eq!(scratch.at(&tailscale, recorded), []);
    assert_eq!(tailscale.changes(), Vec::<String>::new());
}

#[test]
fn no_answer_from_tailscale_changes_nothing() {
    for answers in [Answers::Never, Answers::Fails] {
        let scratch = Scratch::new(&["tailscale.exe"]);
        let tailscale = Tailscale::default();
        tailscale.answers.set(answers);
        let made = scratch.at(&tailscale, |place| tailscale_on(place, PORT));
        assert!(matches!(made, Err(NoAddress::TailscaleNotReady(_))), "{made:?}");
        assert_eq!(scratch.record(), "");

        // A funnel of setup's stays recorded, and nothing is turned off.
        tailscale.answers.set(Answers::Yes);
        scratch.at(&tailscale, |place| tailscale_on(place, PORT)).unwrap();
        let record = scratch.record();
        tailscale.answers.set(answers);
        tailscale.ran.borrow_mut().clear();
        let off = scratch.at(&tailscale, |place| turn_off_recorded(place, AddressSource::Tailscale, PORT));
        assert!(matches!(off, TurnedOff::Failed(OffFailure::NotAsked(_))), "{off:?}");
        assert_eq!(tailscale.changes(), Vec::<String>::new());
        assert_eq!(scratch.record(), record);
    }
}

#[test]
fn no_cloudflare_tunnel_is_offered_or_made_on_windows() {
    assert!(!cloudflare_offered(Os::Windows));
    assert!(cloudflare_offered(Os::MacOs) && cloudflare_offered(Os::Linux));

    let scratch = Scratch::new(&["cloudflared.exe"]);
    // (The stand-in panics if anything but Tailscale is run.)
    let boundary = Tailscale::default();
    assert!(!scratch.at(&boundary, has_cloudflared));
    let made = scratch.at(&boundary, |place| cloudflare_on(place, PORT, Some("me.example"), None));
    assert_eq!(made, Err(NoAddress::CloudflareNotOnWindows));
    assert_eq!(scratch.record(), "");
    assert!(!scratch.root.join("data").join("tunnel").exists());
}

#[test]
fn a_cloudflare_address_on_windows_has_nothing_of_setups_to_turn_off() {
    let scratch = Scratch::new(&["cloudflared.exe"]);
    let boundary = Tailscale::default();
    let off = scratch.at(&boundary, |place| turn_off(place, &outside(AddressSource::Cloudflare), PORT));
    assert_eq!(off, TurnedOff::NothingOfOurs);
    let by_hand = scratch.at(&boundary, |place| off_by_hand(place, &outside(AddressSource::Cloudflare)));
    assert_eq!(by_hand, Vec::<String>::new());
}

#[test]
fn an_address_written_by_hand_is_the_persons() {
    let scratch = Scratch::new(&["tailscale.exe"]);
    let tailscale = Tailscale::default();
    let off = scratch.at(&tailscale, |place| turn_off(place, &outside(AddressSource::Manual), PORT));
    assert_eq!(off, TurnedOff::NothingOfOurs);
    assert!(tailscale.ran.borrow().is_empty());
}

#[test]
fn a_funnel_that_is_not_seen_to_be_off_stays_recorded_on_windows_too() {
    let scratch = Scratch::new(&["tailscale.exe"]);
    let tailscale = Tailscale::default();
    scratch.at(&tailscale, |place| tailscale_on(place, PORT)).unwrap();
    let record = scratch.record();
    let off = || scratch.at(&tailscale, |place| turn_off_recorded(place, AddressSource::Tailscale, PORT));

    // The command ends well and the funnel is still served.
    tailscale.keeps.set(true);
    assert_eq!(off(), TurnedOff::Failed(OffFailure::StillThere));
    assert_eq!(scratch.record(), record);

    // Signed out, Tailscale shows nothing at all: that is not "off".
    tailscale.served.set(Served::Nothing);
    tailscale.state.set(Some("NeedsLogin"));
    assert_eq!(off(), TurnedOff::Failed(OffFailure::TailscaleNotRunning("NeedsLogin".to_string())));
    assert_eq!(scratch.record(), record);

    // Running again and showing nothing: it is off, and forgotten.
    tailscale.state.set(None);
    assert_eq!(off(), TurnedOff::LeftAlone);
    assert_eq!(scratch.record(), "");
}
