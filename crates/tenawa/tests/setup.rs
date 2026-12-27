#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `tenawa setup`, `capture on|off`, `address set` and `uninstall`, with
//! the real program in a scratch home.
//!
//! The program runs with a clean environment whose `HOME` is a scratch
//! folder and whose `PATH` is one scratch folder that holds **only
//! stand-ins**: small scripts for `hc`, `launchctl`, `systemctl`,
//! `tailscale`, `cloudflared`, `sh` and `bash` that write how they were
//! called into a log the test reads. (Nothing the commands do needs a
//! shell: the stand-ins for `sh` and `bash` are there so that a script run
//! through either would be seen.) No real start-up file, auto-start entry,
//! tunnel or engine is read, written, asked or started.

mod common;

use common::{Service, TENAWA};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tenawa_capture::line_marker;
use tenawa_core::EngineStart;
use tenawa_store::{AddressSource, Language, Role, Secret, Settings, Store, load_settings};
use tenawa_testkit::EngineSpace;

/// The address the stand-in Tailscale serves.
const FUNNEL: &str = "https://box.tail1234.ts.net";

/// What uninstall says of an entry it took away once the service manager
/// had done its part: launchd unloaded it, systemd disabled it.
const ENTRY_GONE: &str =
    if cfg!(target_os = "macos") { "unloaded and deleted" } else { "disabled and deleted" };

/// A scratch computer with stand-ins on its `PATH`.
struct Bench {
    space: EngineSpace,
}

impl Bench {
    /// A computer with an engine (a stand-in that only says its version)
    /// and the loader programs of both kinds of computer.
    fn new() -> Bench {
        let bench = Bench { space: EngineSpace::new().unwrap() };
        fs::create_dir_all(bench.bin()).unwrap();
        bench.stand_in("hc", "echo 'hc 0.1.21'\n");
        // A shell, should anything look for one: its call is noted like every other.
        bench.stand_in("sh", "exit 0\n");
        bench.stand_in("bash", "exit 0\n");
        bench.loaders(true);
        bench
    }

    /// Put the stand-ins for the loader programs on the scratch `PATH`. The
    /// stand-in `launchctl` keeps a file `loaded-<label>` for each entry
    /// that is loaded. When they do not `unload`, the order to unload an
    /// entry (`launchctl bootout`, `systemctl disable`) fails and the entry
    /// stays loaded.
    fn loaders(&self, unload: bool) {
        // (`$2` is `gui/<uid>/<label>`, `$3` of `bootstrap` the entry's file.)
        let loaded = format!("'{}/loaded-'", self.root().display());
        let (bootout, disable) = if unload {
            (format!("/bin/rm -f {loaded}\"${{2##*/}}\""), ":".to_string())
        } else {
            let refuse = |said: &str| format!("{{ echo '{said}' >&2; exit 5; }}");
            (refuse("Boot-out failed: 5: Input/output error"), refuse("Failed to connect to bus"))
        };
        self.stand_in(
            "launchctl",
            &format!(
                "case \"$1\" in\n  print) [ -f {loaded}\"${{2##*/}}\" ] || {{ echo 'Could not find service' >&2; exit 113; }} ;;\n  bootstrap) file=\"${{3##*/}}\"; : > {loaded}\"${{file%.plist}}\" ;;\n  bootout) {bootout} ;;\nesac\n"
            ),
        );
        // (Asked whether a unit runs whose file is gone, it says that it does not.)
        self.stand_in(
            "systemctl",
            &format!("case \"$*\" in\n  *is-active*) exit 3 ;;\n  *disable*) {disable} ;;\nesac\nexit 0\n"),
        );
    }

    /// Add a stand-in Tailscale: its funnel is off until it is turned on.
    fn with_tailscale(self) -> Bench {
        let (on, status) = (self.root().join("funnel-on"), self.root().join("funnel.json"));
        fs::write(
            &status,
            "{\"TCP\":{\"443\":{\"HTTPS\":true}},\"Web\":{\"box.tail1234.ts.net:443\":{\"Handlers\":{\"/\":{\"Proxy\":\"http://127.0.0.1:8362\"}}}},\"AllowFunnel\":{\"box.tail1234.ts.net:443\":true}}\n",
        )
        .unwrap();
        self.stand_in(
            "tailscale",
            &format!(
                "case \"$*\" in\n  'status --json') echo '{{\"BackendState\":\"Running\"}}' ;;\n  'funnel status --json') if [ -f '{0}' ]; then /bin/cat '{1}'; else echo '{{}}'; fi ;;\n  'funnel --bg 8362') : > '{0}' ;;\n  'funnel --https=443 --set-path=/ off') /bin/rm -f '{0}' ;;\n  *) echo \"unexpected: $*\" >&2; exit 64 ;;\nesac\n",
                on.display(),
                status.display()
            ),
        );
        self
    }

    fn root(&self) -> &Path {
        self.space.root()
    }

    fn home(&self) -> PathBuf {
        self.space.home()
    }

    /// The one folder of the scratch `PATH`.
    fn bin(&self) -> PathBuf {
        self.root().join("stand-ins")
    }

    fn log(&self) -> PathBuf {
        self.root().join("calls.log")
    }

    /// Put a stand-in on the scratch `PATH`: it notes its call, then does `body`.
    fn stand_in(&self, name: &str, body: &str) {
        let path = self.bin().join(name);
        let text = format!("#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}", self.log().display());
        tenawa_testkit::write_program(&path, &text).unwrap();
    }

    /// How the stand-ins were called so far, one call per line.
    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.log()).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn forget_calls(&self) {
        let _ = fs::remove_file(self.log());
    }

    /// Run `tenawa <words>` with nobody at the keyboard: exit code,
    /// standard output, standard error.
    fn tenawa(&self, words: &[&str]) -> (i32, String, String) {
        self.tenawa_with(words, &[])
    }

    fn tenawa_with(&self, words: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
        self.program_with(Path::new(TENAWA), words, env)
    }

    /// The program `program` (a copy of tenawa that lies somewhere else) run like `tenawa_with`.
    fn program_with(&self, program: &Path, words: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
        let output = self
            .space
            .command(program)
            .args(words)
            // Only the stand-ins: nothing of this computer's own programs.
            .env("PATH", self.bin())
            .env("SHELL", "/bin/zsh")
            // No service starts here, so setup is not to wait for one (a test of the wait says so).
            .env("TENAWA_SETUP_SERVICE_WAIT_MS", "0")
            .envs(env.iter().copied())
            .current_dir(self.home())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn settings(&self) -> Settings {
        load_settings(&self.space.config_dir()).unwrap()
    }

    fn settings_file(&self) -> PathBuf {
        self.space.config_dir().join(tenawa_store::SETTINGS_FILE)
    }

    /// The auto-start entry of the kind of computer the tests run on. (On
    /// Linux it is in the home, whatever `XDG_CONFIG_HOME` the program is
    /// given.)
    fn entry(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home().join("Library").join("LaunchAgents").join("tenawa.service.plist")
        } else {
            self.home().join(".config").join("systemd").join("user").join("tenawa.service")
        }
    }

    /// That entry's file as the program shows it: `~/...` inside the home.
    fn entry_shown(&self) -> String {
        match self.entry().strip_prefix(self.home()) {
            Ok(inside) => format!("~/{}", inside.display()),
            Err(_) => self.entry().display().to_string(),
        }
    }

    /// The calls that loaded (or started) the auto-start entry.
    fn loads(&self) -> usize {
        self.calls().iter().filter(|call| call.contains(" bootstrap ") || call.contains(" restart ")).count()
    }

    /// The calls that unloaded the auto-start entry.
    fn unloads(&self) -> usize {
        self.calls().iter().filter(|call| call.contains(" bootout ") || call.contains(" disable ")).count()
    }
}

/// Everything setup is asked, as options: a main computer with capture on
/// and an outside address from Tailscale.
const EVERY_OPTION: [&str; 15] = [
    "setup",
    "--engine-start",
    "self",
    "--role",
    "main",
    "--capture",
    "on",
    "--shell",
    "zsh",
    "--start-mode",
    "ask",
    "--address",
    "tailscale",
    "--language",
    "en",
];

/// Every file, link and folder below `root` with what a file holds.
fn tree(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                found.insert(name, format!("link to {}", fs::read_link(&path).unwrap().display()));
            } else if meta.is_dir() {
                found.insert(format!("{name}/"), String::new());
                pending.push(path);
            } else {
                found.insert(name, String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned());
            }
        }
    }
    found
}

fn capture_lines(file: &Path) -> usize {
    fs::read_to_string(file).map_or(0, |text| text.matches(&line_marker()).count())
}

#[test]
fn options_alone_run_setup_to_its_end_with_nobody_there() {
    let bench = Bench::new().with_tailscale();
    let (code, out, err) = bench.tenawa(&EVERY_OPTION);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    // Nothing was asked.
    assert!(!out.contains("[main/member]") && !out.contains("[on/off]") && !out.contains("Enter"), "{out}");

    // What was chosen is in the settings.
    let settings = bench.settings();
    assert_eq!(settings.engine_start.map(|start| start.as_str()), Some("self"));
    assert_eq!(settings.role, Some(Role::Main));
    assert_eq!(settings.capture.enabled, Some(true));
    assert_eq!(settings.start_mode.map(|mode| mode.as_str()), Some("ask"));
    assert_eq!(settings.language, Some(Language::En));
    let outside = settings.outside.unwrap();
    assert_eq!((outside.address.as_str(), outside.made_by), (FUNNEL, AddressSource::Tailscale));

    // The capture line names the program by its full path.
    let zshrc = fs::read_to_string(bench.home().join(".zshrc")).unwrap();
    assert_eq!(capture_lines(&bench.home().join(".zshrc")), 1);
    assert!(zshrc.contains(&format!("{TENAWA} capture run --shell zsh")), "{zshrc}");
    // The auto-start entry runs `<that program> serve`, with the folders this run used.
    let entry = fs::read_to_string(bench.entry()).unwrap();
    assert!(entry.contains(TENAWA) && entry.contains("serve"), "{entry}");
    assert!(entry.contains(&bench.space.data_dir().display().to_string()), "{entry}");
    assert!(entry.contains("/bin/zsh"), "{entry}");

    // Every program was reached through its stand-in.
    let calls = bench.calls();
    assert_eq!(calls[0], "hc --version", "{calls:?}");
    assert_eq!(bench.loads(), 1, "{calls:?}");
    assert_eq!(
        calls.iter().filter(|call| call.starts_with("tailscale")).collect::<Vec<_>>(),
        [
            "tailscale funnel status --json",
            "tailscale status --json",
            "tailscale funnel --bg 8362",
            "tailscale funnel status --json"
        ]
    );

    // At the end: what was done and how to undo each thing.
    for said in [
        "What setup did, and how to undo each thing:",
        "- Engine: version 0.1.21 is here",
        "- Engine start: self (as asked)",
        "when the login shell finds none, it uses the `hc` or `herdr-core` in ~/.local/bin, where the engine is installed",
        "- Auto-start:",
        "- Role: main",
        "- Capture: Capture is on for zsh",
        "undo: tenawa capture off",
        "- Start mode: ask",
        &format!(
            "- Outside address: {FUNNEL} (Tailscale Funnel turned on, forwarding to http://127.0.0.1:8362)"
        ),
        "undo: tenawa setup --address none",
        "- Language: en",
        "tenawa uninstall",
    ] {
        assert!(out.contains(said), "`{said}` missing from:\n{out}");
    }
    // (Linux only: a user's services stop at logout unless lingering is on.)
    assert_eq!(out.contains("loginctl enable-linger"), cfg!(target_os = "linux"), "{out}");
    let undo = if cfg!(target_os = "macos") {
        "undo: launchctl bootout gui/"
    } else {
        "undo: systemctl --user disable --now"
    };
    assert!(out.contains(undo), "{out}");
    // Each way back is said once.
    assert_eq!(out.matches("tenawa capture off").count(), 1, "{out}");
    // The entry is loaded; that the service runs is not said without a service that answers.
    assert!(
        out.contains("It is loaded: the service (`tenawa serve`) starts when you log in, and was asked to start now. Whether it is running now: `tenawa status`."),
        "{out}"
    );
    assert!(!out.contains("The service is running"), "{out}");
}

#[test]
fn setup_says_that_the_service_runs_only_when_one_answers() {
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    let _service = Service::start(&bench.space);
    let (code, out, err) = bench.tenawa(&plain_setup(&[]));
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(
        out.contains("It is loaded: the service (`tenawa serve`) starts when you log in. The service is running: it answers."),
        "{out}"
    );
    assert!(!out.contains("tenawa status"), "{out}");
}

/// The variable that bounds how long setup waits for the service it has just started.
const WAIT_MS: &str = "TENAWA_SETUP_SERVICE_WAIT_MS";

#[test]
fn setup_waits_a_bounded_moment_for_a_service_that_never_answers_and_says_so() {
    let bench = Bench::new();
    let started = std::time::Instant::now();
    let (code, out, err) = bench.tenawa_with(&plain_setup(&[]), &[(WAIT_MS, "400")]);
    let lasted = started.elapsed();
    // The exit code is what it is without the wait; the step did not fail.
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(
        out.contains(
            "The service had not answered after 0.4 seconds. Whether it is running now: `tenawa status`."
        ),
        "{out}"
    );
    assert!(!out.contains("The service is running"), "{out}");
    assert!(!out.contains("FAILED"), "{out}");
    // It waited for the whole bound (the stand-in `launchctl` starts nothing) and not much longer.
    assert!(lasted >= std::time::Duration::from_millis(400), "{lasted:?}");
    assert!(lasted < std::time::Duration::from_secs(20), "{lasted:?}");
    // A bound of nothing asks once, as before: no mention of waiting.
    let bench = Bench::new();
    let (code, out, _) = bench.tenawa_with(&plain_setup(&[]), &[(WAIT_MS, "0")]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("and was asked to start now. Whether it is running now: `tenawa status`."), "{out}");
    assert!(!out.contains("had not answered"), "{out}");
}

#[test]
fn setup_finds_a_service_that_starts_answering_while_it_waits() {
    let bench = Bench::new();
    let (code, out, err) = std::thread::scope(|scope| {
        // The real service of this scratch computer opens its channel 400 ms into the wait.
        let late = scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(400));
            Service::start(&bench.space)
        });
        let ran = bench.tenawa_with(&plain_setup(&[]), &[(WAIT_MS, "20000")]);
        drop(late.join().unwrap());
        ran
    });
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("was asked to start now. The service is running: it answers."), "{out}");
    assert!(!out.contains("had not answered"), "{out}");
}

#[test]
fn the_address_line_says_it_is_the_address_to_give_a_chat_app_only_where_there_is_an_address() {
    let bench = Bench::new().with_tailscale();
    let (code, out, err) = bench.tenawa(&[
        "setup",
        "--engine-start",
        "external",
        "--role",
        "main",
        "--capture",
        "off",
        "--address",
        "tailscale",
        "--language",
        "en",
    ]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(
        out.contains(&format!("- Outside address: {FUNNEL} (Tailscale Funnel turned on, forwarding to http://127.0.0.1:8362). This is the address to give a chat app as its MCP server address.")),
        "{out}"
    );
    let (code, out, _) = bench.tenawa(&[
        "setup",
        "--engine-start",
        "external",
        "--role",
        "main",
        "--capture",
        "off",
        "--address",
        "none",
        "--language",
        "ko",
    ]);
    assert_eq!(code, 0, "{out}");
    let line = out.lines().find(|line| line.starts_with("- 바깥 주소:")).expect(&out);
    assert!(!line.contains("MCP"), "{line}");
    let (_, out, _) = bench.tenawa(&[
        "setup",
        "--engine-start",
        "external",
        "--role",
        "main",
        "--capture",
        "off",
        "--address",
        "tailscale",
        "--language",
        "ko",
    ]);
    assert!(out.contains("챗 앱에 MCP 서버 주소로 주는 주소가 이것입니다."), "{out}");
}

#[test]
fn without_a_tailscale_command_a_mac_is_told_how_to_get_it_on_path_and_linux_is_not() {
    // (The bench has no `tailscale` on its PATH.)
    let bench = Bench::new();
    for (language, hint) in [
        (
            "en",
            "If the Tailscale app is installed on this Mac: the app does not put the `tailscale` command on PATH by itself.",
        ),
        ("ko", "이 맥에 Tailscale 앱이 깔려 있다면: 앱은 `tailscale` 명령을 PATH 에 스스로 놓지 않습니다."),
    ] {
        let base = plain_setup(&["--language", language]);
        // (`plain_setup` says `--address none`: the answer is swapped for the one wanted.)
        let with = |answer: &'static str| -> Vec<&str> {
            base.iter().map(|word| if *word == "none" { answer } else { *word }).collect()
        };
        let words = with("tailscale");
        let (_, out, _) = bench.tenawa(&words);
        assert_eq!(out.contains(hint), cfg!(target_os = "macos"), "{language}: {out}");
        // `auto` with neither program: the same person meets the same sentence, and it is not a failure.
        let (code, out, _) = bench.tenawa(&with("auto"));
        assert_eq!(code, 0, "{out}");
        assert_eq!(out.contains(hint), cfg!(target_os = "macos"), "{language}: {out}");
    }
}

#[test]
fn a_computer_whose_engine_is_not_started_by_the_service_is_told_nothing_of_the_engine() {
    // `--engine-start external`: the service does not start the engine, so setup neither waits for
    // it nor says anything about it, whether or not it answers. (Nothing here runs an engine.)
    let bench = Bench::new();
    let (code, out, err) = std::thread::scope(|scope| {
        let late = scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            Service::start(&bench.space)
        });
        let ran = bench.tenawa_with(&plain_setup(&[]), &[(WAIT_MS, "3000")]);
        drop(late.join().unwrap());
        ran
    });
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("The service is running: it answers."), "{out}");
    assert!(!out.contains("The engine is running") && !out.contains("The engine was not answering"), "{out}");
}

#[test]
fn an_address_line_of_a_failed_step_does_not_say_it_is_the_address_to_give_a_chat_app() {
    // An address made earlier stays in the settings while a later run asks for a tunnel program
    // that is not there: the step fails, and an address is still in force, but the clause is for
    // the report of an address that was made or kept.
    let bench = Bench::new();
    let with = |answer: &'static str, language: &'static str| -> Vec<&'static str> {
        plain_setup(&["--language", language])
            .into_iter()
            .map(|word| if word == "none" { answer } else { word })
            .collect()
    };
    let (code, out, _) = bench.tenawa(&with("https://t.example.com", "en"));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("This is the address to give a chat app as its MCP server address."), "{out}");
    for (language, clause) in [("en", "MCP server address"), ("ko", "MCP 서버 주소")] {
        // (No `tailscale` on the bench's PATH.)
        let (code, out, _) = bench.tenawa(&with("tailscale", language));
        assert_eq!(code, 1, "{language}: {out}");
        let line = out
            .lines()
            .find(|line| line.starts_with("- Outside address:") || line.starts_with("- 바깥 주소:"))
            .expect(&out);
        assert!(line.contains("FAILED") || line.contains("실패"), "{line}");
        assert!(!line.contains(clause), "{language}: {line}");
    }
}

#[test]
fn an_answer_given_once_is_kept_by_a_later_setup_with_one_option() {
    let bench = Bench::new();
    // Where setup never ran, a missing answer stops it and is named.
    let (code, out, err) = bench.tenawa(&["setup", "--start-mode", "ask"]);
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    assert!(err.contains("--role, --capture, --address"), "{err}");

    // One complete setup, with "no outside address" as an answer.
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    let record = || fs::read_to_string(bench.space.data_dir().join("setup-made")).unwrap_or_default();
    assert!(record().contains("address\tnone\n"), "{}", record());
    // What the refusals of the tools name, run as named with nobody at a terminal: each
    // changes its one thing.
    for words in [&["setup", "--start-mode", "ask"][..], &["setup", "--default-agent", "claude"]] {
        let (code, out, err) = bench.tenawa(words);
        assert_eq!((code, err.as_str()), (0, ""), "{words:?}: {out}");
        assert!(out.contains("- Outside address: none, as chosen before."), "{out}");
    }
    let settings = bench.settings();
    assert_eq!(settings.start_mode.map(|mode| mode.as_str()), Some("ask"));
    assert_eq!((settings.default_agent.as_deref(), settings.outside), (Some("claude"), None));

    // An address since then: "none" is no longer the answer that is kept.
    assert_eq!(bench.tenawa(&["address", "set", "https://me.example"]).0, 0);
    assert!(!record().contains("address\tnone"), "{}", record());
    let (code, out, _) = bench.tenawa(&["setup", "--start-mode", "bypass"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("https://me.example (manual), as before."), "{out}");
}

#[test]
fn an_address_made_later_takes_the_place_of_the_answer_none() {
    let bench = Bench::new().with_tailscale();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    assert!(record_of(&bench).contains("address\tnone\n"), "{}", record_of(&bench));
    // A later run makes an address: "none" is no longer the answer that was given.
    let (code, out, err) = bench.tenawa(&["setup", "--address", "tailscale"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(bench.settings().outside.map(|outside| outside.address).as_deref(), Some(FUNNEL));
    assert!(!record_of(&bench).contains("address\t"), "{}", record_of(&bench));
    // So when that address is gone again, a run that is given no answer does not take "none"
    // for one: it names the missing answer.
    assert_eq!(bench.tenawa(&["uninstall"]).0, 0);
    let (code, out, err) = bench.tenawa(&["setup", "--start-mode", "ask"]);
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    assert!(err.contains("--address"), "{err}");
}

#[test]
fn auto_with_only_cloudflared_and_no_host_name_stops_before_anything_changes() {
    let bench = Bench::new();
    bench.stand_in("cloudflared", "exit 0\n");
    let before = tree(bench.root());
    let words =
        ["setup", "--role", "main", "--capture", "off", "--engine-start", "external", "--address", "auto"];
    let (code, out, err) = bench.tenawa(&words);
    // As when Cloudflare is asked for by name: a missing answer, not a failed step.
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    assert!(err.contains("--cloudflare-hostname") && err.contains("Nothing was changed"), "{err}");
    assert_eq!(tree(bench.root()), before);
}

#[test]
fn capture_on_with_settings_that_cannot_be_written_changes_no_start_up_file() {
    let bench = Bench::new();
    fs::write(bench.home().join(".bashrc"), "export A=1\n").unwrap();
    // The settings file has a mistake: it is never written over.
    let broken = "language = \"klingon\"\n";
    fs::write(bench.settings_file(), broken).unwrap();
    let before = tree(&bench.home());
    let (code, out, err) = bench.tenawa(&["capture", "on", "--shell", "bash"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("the setting `[capture] enabled` could not be written"), "{err}");
    assert!(err.contains("so capture stays off"), "{err}");
    assert!(
        err.contains("The start-up files this run had changed are what they were before again."),
        "{err}"
    );
    // The line is in no file: `.bashrc` is what it was, `.bash_profile` was not left behind.
    assert_eq!(tree(&bench.home()), before);
    assert_eq!(fs::read_to_string(bench.settings_file()).unwrap(), broken);
}

#[test]
fn switching_capture_off_does_not_say_no_file_held_the_line_when_one_could_not_be_rewritten() {
    let switch_off: [&[&str]; 2] = [
        &["capture", "off"],
        &["setup", "--capture", "off", "--role", "main", "--address", "none", "--engine-start", "external"],
    ];
    for words in switch_off {
        // The one file that holds the line is read-only.
        let bench = Bench::new();
        let zshrc = bench.home().join(".zshrc");
        let line = tenawa_capture::capture_line(tenawa_capture::Shell::Zsh, TENAWA).unwrap();
        fs::write(&zshrc, format!("{line}\n")).unwrap();
        fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o444)).unwrap();
        let (code, out, err) = bench.tenawa(words);
        assert_eq!(code, 1, "{words:?}: {out}{err}");
        let said = format!("{out}{err}");
        assert!(
            !said.contains("No start-up file held") && !said.contains("No start-up file holds"),
            "{said}"
        );
        assert!(
            said.contains("~/.zshrc is read-only") && said.contains("it still holds the capture line"),
            "{said}"
        );
        assert_eq!(capture_lines(&zshrc), 1);
    }
}

#[test]
fn what_the_commands_say_follows_the_language_also_where_the_reason_comes_from_below() {
    let bench = Bench::new();
    let zshrc = bench.home().join(".zshrc");
    fs::write(&zshrc, "export A=1\n").unwrap();
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o444)).unwrap();
    let words = [
        "setup",
        "--role",
        "main",
        "--capture",
        "on",
        "--shell",
        "zsh",
        "--address",
        "tailscale",
        "--engine-start",
        "external",
        "--language",
        "ko",
    ];
    let (code, out, _) = bench.tenawa(&words);
    assert_eq!(code, 1, "{out}");
    for said in [
        "- 붙잡기: 실패: ~/.zshrc 는 읽기 전용이라 tenawa 가 다시 쓰지 않습니다. 아무것도 바꾸지 않았습니다.",
        "- 바깥 주소: 실패: 만들지 못했습니다 (PATH 에서 `tailscale` 을 찾지 못했습니다).",
        "`start_session` 은 호출마다 `bypass` 를 직접 적어야 하고, 그런 입력이 없는 `new_project` 와 `new_branch` 는 거절됩니다.",
    ] {
        assert!(out.contains(said), "`{said}` missing from:\n{out}");
    }
    assert!(!out.contains("was not found on PATH") && !out.contains("is read-only"), "{out}");

    // The other commands, now that the language is chosen.
    let (code, _, err) = bench.tenawa(&["capture", "on", "--shell", "zsh"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("~/.zshrc 는 읽기 전용이라") && !err.contains("is read-only"), "{err}");
    let (code, _, err) = bench.tenawa(&["address", "set", "http://me.example"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("invalid_input: 바깥 주소는 암호화된 주소(https://...)여야 합니다."), "{err}");
    let (code, _, err) = bench.tenawa(&["setup", "--address", "ftp://x"]);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("`--address` 는 `auto`, `tailscale`, `cloudflare`, `none` 또는 https:// 주소입니다."),
        "{err}"
    );
    // A tunnel tool that is there and does not make the address.
    bench.stand_in("tailscale", "echo 'Tailscale is stopped.' >&2\nexit 1\n");
    let (code, out, _) = bench.tenawa(&["setup", "--address", "tailscale", "--capture", "off"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("Tailscale Funnel 가 바깥 주소를 만들지 못했습니다: Tailscale 에 물어볼 수 없었습니다: Tailscale is stopped. 고친 뒤"),
        "{out}"
    );
    // On a computer that is joined: the refusals.
    join(&bench);
    let (code, _, err) = bench.tenawa(&["address", "set", "https://me.example"]);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("unsupported: 이 컴퓨터는 대표 컴퓨터 (https://127.0.0.1:1) 에 합류해 있습니다."),
        "{err}"
    );
    let (code, _, err) = bench.tenawa(&["setup", "--role", "main", "--capture", "off"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("unsupported: 이 컴퓨터는 https://127.0.0.1:1 에 합류해 있습니다."), "{err}");
}

#[test]
fn a_service_manager_that_is_not_there_is_said_in_the_language_that_was_chosen() {
    let bench = Bench::new();
    for loader in ["launchctl", "systemctl"] {
        fs::remove_file(bench.bin().join(loader)).unwrap();
    }
    let program = if cfg!(target_os = "macos") { "launchctl" } else { "systemctl" };
    let not_found = format!("(PATH 에서 `{program}` 을 찾지 못했습니다)");
    let (_, out, _) = bench.tenawa(&plain_setup(&["--language", "ko"]));
    // Setup's auto-start step: why the entry could not be loaded (macOS) or enabled (Linux).
    let step = out.lines().find(|line| line.starts_with("- 자동 시작:")).unwrap_or_default();
    assert!(step.contains(&not_found), "{out}");
    assert!(!out.contains("was not found on PATH"), "{out}");
    // Uninstall with nobody to ask.
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    if cfg!(target_os = "macos") {
        assert_eq!(code, 1, "{out}{err}");
        assert!(
            err.contains(&format!(
                "자동 시작 등록 `tenawa.service` 을 내리지 못해 {not_found} 그대로 두었습니다"
            )),
            "{err}"
        );
        assert!(!err.contains("was not found on PATH"), "{err}");
    } else {
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(out.contains("준비 명령이 켜지도록 등록하지 않았고"), "{out}");
    }
}

#[test]
fn running_setup_twice_gives_the_same_result() {
    let bench = Bench::new().with_tailscale();
    fs::write(bench.home().join(".zshrc"), "export A=1\nalias l='ls -la'\n").unwrap();
    assert_eq!(bench.tenawa(&EVERY_OPTION).0, 0);
    let (home, settings) = (tree(&bench.home()), fs::read_to_string(bench.settings_file()).unwrap());
    assert_eq!(capture_lines(&bench.home().join(".zshrc")), 1);

    for _ in 0..2 {
        let (code, out, err) = bench.tenawa(&EVERY_OPTION);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        // One capture line, one auto-start entry, the same settings: the home is what it was.
        assert_eq!(capture_lines(&bench.home().join(".zshrc")), 1);
        assert_eq!(tree(&bench.home()), home);
        assert_eq!(fs::read_to_string(bench.settings_file()).unwrap(), settings);
    }
}

#[test]
fn who_starts_the_engine_stays_as_chosen_when_setup_runs_again() {
    // Whatever this computer has installed: a choice that was made is not picked anew.
    for chosen in ["self", "external"] {
        let bench = Bench::new();
        let words =
            ["setup", "--role", "main", "--capture", "off", "--address", "none", "--engine-start", chosen];
        assert_eq!(bench.tenawa(&words).0, 0);
        let (code, out, err) = bench.tenawa(&["setup", "--address", "none"]);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert_eq!(bench.settings().engine_start.map(|start| start.as_str()), Some(chosen));
        assert!(out.contains(&format!("- Engine start: {chosen} (as chosen before)")), "{out}");
    }
}

#[test]
fn who_starts_the_engine_is_picked_again_when_setup_picked_it_and_kept_when_it_was_chosen() {
    // The Herdr app is here (in the home, so whatever this computer has): `external` is picked.
    // What tells that it is here differs by the kind of computer: the app
    // itself on macOS, its desktop entry on Linux.
    let bench = Bench::new();
    if cfg!(target_os = "macos") {
        fs::create_dir_all(bench.home().join("Applications").join("Herdr.app")).unwrap();
    } else {
        let entries = bench.home().join(".local").join("share").join("applications");
        fs::create_dir_all(&entries).unwrap();
        fs::write(entries.join("herdr.desktop"), "[Desktop Entry]\n").unwrap();
    }
    let words = ["setup", "--role", "main", "--capture", "off", "--address", "none"];
    let picked = "- Engine start: external (the Herdr app is here: ";
    let (code, out, err) = bench.tenawa(&words);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains(picked), "{out}");
    // Again: picked again (not kept as if it had been chosen).
    let (code, out, _) = bench.tenawa(&words);
    assert_eq!(code, 0);
    assert!(out.contains(picked) && !out.contains("WARNING"), "{out}");

    // Setup had picked `self` (the app came since): picked again, and the change is said.
    let record = bench.space.data_dir().join("setup-made");
    let text = fs::read_to_string(&record).unwrap();
    assert!(text.contains("engine-start\tpicked\texternal\n"), "{text}");
    fs::write(&record, text.replace("engine-start\tpicked\texternal", "engine-start\tpicked\tself")).unwrap();
    let settings = fs::read_to_string(bench.settings_file()).unwrap();
    fs::write(
        bench.settings_file(),
        settings.replace("engine_start = \"external\"", "engine_start = \"self\""),
    )
    .unwrap();
    let (code, out, _) = bench.tenawa(&words);
    assert_eq!(code, 0);
    assert!(
        out.contains("- Engine start: external (picked again, it was `self` before: the Herdr app is here: "),
        "{out}"
    );
    assert_eq!(bench.settings().engine_start, Some(EngineStart::External));

    // `self` chosen by the option: it stays on every later run, and since the Herdr app is here,
    // every run says so plainly, with the way back.
    let warning = "WARNING: the Herdr app is on this computer (";
    let way_back = "tenawa will start the engine too, on a computer with the Herdr app. To leave it to the Herdr app: `tenawa setup --engine-start external`.";
    let (code, out, _) = bench.tenawa(&["setup", "--address", "none", "--engine-start", "self"]);
    assert_eq!(code, 0);
    assert!(out.contains("- Engine start: self (as asked).") && out.contains(warning), "{out}");
    for _ in 0..2 {
        let (code, out, _) = bench.tenawa(&words);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("- Engine start: self (as chosen before)."), "{out}");
        assert!(out.contains(warning) && out.contains(way_back), "{out}");
        assert_eq!(bench.settings().engine_start, Some(EngineStart::Own));
    }
}

#[test]
fn after_uninstall_nothing_of_tenawa_is_left_in_the_home() {
    let bench = Bench::new().with_tailscale();
    let own = "# mine\nexport PATH=\"$HOME/bin:$PATH\"\n\nprompt='%~ %# '";
    fs::write(bench.home().join(".zshrc"), own).unwrap();
    fs::write(bench.home().join("notes.txt"), "mine\n").unwrap();
    let before = tree(&bench.home());

    assert_eq!(bench.tenawa(&EVERY_OPTION).0, 0);
    assert_ne!(tree(&bench.home()), before);
    // An agent definition of the person's own, next to the settings.
    let agent = bench.space.config_dir().join("agents").join("mine.toml");
    fs::create_dir_all(agent.parent().unwrap()).unwrap();
    fs::write(&agent, "program = \"mine\"\n").unwrap();
    bench.forget_calls();

    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    // The home is, byte for byte, what it was before setup.
    assert_eq!(tree(&bench.home()), before);
    // The entry was unloaded and the funnel setup had turned on is off.
    let calls = bench.calls();
    assert_eq!(bench.unloads(), 1, "{calls:?}");
    assert!(calls.contains(&"tailscale funnel --https=443 --set-path=/ off".to_string()), "{calls:?}");
    assert!(!bench.root().join("funnel-on").exists());
    // tenawa's own files stay, without what is gone.
    let settings = bench.settings();
    assert_eq!((settings.outside, settings.capture.enabled), (None, Some(false)));
    assert_eq!((settings.role, settings.language), (Some(Role::Main), Some(Language::En)));
    assert!(agent.is_file());
    let entry_gone = format!("Auto-start entry: {ENTRY_GONE}");
    for said in ["Capture line: taken out of", entry_gone.as_str(), FUNNEL, "What stays: the engine"] {
        assert!(out.contains(said), "`{said}` missing from:\n{out}");
    }

    // Again: there is nothing left to take away, and nothing is changed.
    bench.forget_calls();
    let (code, out, _) = bench.tenawa(&["uninstall"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(tree(&bench.home()), before);

    // With `--purge` tenawa's two folders go as well, the person's agent definition included,
    // and named.
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{out}");
    assert!(out.contains(&format!("Your own agent definition files: deleted {}", agent.display())), "{out}");
    assert_eq!(tree(&bench.home()), before);
    // The engine is where it was.
    assert!(bench.bin().join("hc").is_file());
}

#[test]
fn purge_never_deletes_what_tenawa_did_not_put_into_its_folders() {
    // The data folder was pointed at a folder of the person's own.
    let bench = Bench::new();
    let documents = bench.home().join("Documents");
    fs::create_dir_all(documents.join("thesis")).unwrap();
    fs::write(documents.join("thesis").join("chapter1.md"), "mine\n").unwrap();
    let before = tree(&documents);
    let (code, out, err) =
        bench.tenawa_with(&["uninstall", "--purge"], &[("TENAWA_DATA_DIR", documents.to_str().unwrap())]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("Documents holds what tenawa did not put there (thesis)"), "{err}");
    assert!(err.contains("nothing in it was deleted"), "{err}");
    // Deleting the person's folder is never the advice.
    assert!(!err.contains("rm -r") && !out.contains("rm -r"), "{out}{err}");
    assert!(err.contains("Nothing in it carries a name tenawa uses."), "{err}");
    assert_eq!(tree(&documents), before);
}

#[test]
fn purge_takes_no_folder_for_tenawas_by_the_names_in_it() {
    // The data folder was pointed at a folder the person shares: it has a `tunnel` and an
    // `engine-install` of their own, and one file under a name tenawa uses.
    let bench = Bench::new();
    let shared = bench.home().join("shared");
    for (file, text) in [
        ("tunnel/wireguard.conf", "mine\n"),
        ("engine-install/notes.md", "mine\n"),
        ("history.jsonl", "mine\n"),
    ] {
        fs::create_dir_all(shared.join(file).parent().unwrap()).unwrap();
        fs::write(shared.join(file), text).unwrap();
    }
    let before = tree(&bench.home());
    let (code, out, err) =
        bench.tenawa_with(&["uninstall", "--purge"], &[("TENAWA_DATA_DIR", shared.to_str().unwrap())]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        err.contains(
            "shared holds what tenawa did not put there (engine-install/notes.md, tunnel/wireguard.conf), so nothing in it was deleted."
        ),
        "{err}"
    );
    // What is tenawa's by its name is named, as the thing to delete by hand; the folder is not.
    assert!(err.contains("What carries a name tenawa uses there: history.jsonl."), "{err}");
    assert!(err.contains("delete exactly those yourself"), "{err}");
    assert!(!err.contains("rm -r") && !out.contains("rm -r"), "{out}{err}");
    assert_eq!(tree(&bench.home()), before);

    // The config folder was pointed at another program's folder, with a settings file of its
    // own: tenawa cannot read it as its settings, and deletes nothing at all.
    let bench = Bench::new();
    let otherapp = bench.home().join("otherapp");
    fs::create_dir_all(&otherapp).unwrap();
    fs::write(otherapp.join("settings.toml"), "[window]\nwidth = 80\n").unwrap();
    let before = tree(&bench.home());
    let (code, out, err) =
        bench.tenawa_with(&["uninstall", "--purge"], &[("TENAWA_CONFIG_DIR", otherapp.to_str().unwrap())]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("the settings cannot be used") && err.contains("line 1"), "{err}");
    assert_eq!(tree(&bench.home()), before);
}

#[test]
fn purge_refuses_a_folder_that_is_a_link_however_its_name_is_written() {
    // A folder of the person's that holds names tenawa uses, and a link to it.
    let bench = Bench::new();
    let real = bench.home().join("real");
    fs::create_dir_all(&real).unwrap();
    fs::write(real.join("connections.json"), "[]\n").unwrap();
    fs::write(real.join("history.jsonl"), "").unwrap();
    std::os::unix::fs::symlink(&real, bench.home().join("link")).unwrap();
    let before = tree(&bench.home());
    for spelling in ["link", "link/", "link//", "link/.", "link/./"] {
        let named = format!("{}/{spelling}", bench.home().display());
        for variable in ["TENAWA_DATA_DIR", "TENAWA_CONFIG_DIR"] {
            let (code, out, err) = bench.tenawa_with(&["uninstall", "--purge"], &[(variable, &named)]);
            assert_eq!(code, 1, "{variable}={spelling}: {out}{err}");
            assert!(
                err.contains("is a symbolic link") && err.contains("Nothing was deleted."),
                "{variable}={spelling}: {err}"
            );
            // Nothing behind the link was deleted, the link is there, and tenawa's other
            // folder was not deleted either.
            assert_eq!(tree(&bench.home()), before, "{variable}={spelling}");
            assert!(bench.space.config_dir().is_dir() && bench.space.data_dir().is_dir(), "{spelling}");
        }
    }
    // A name with `..` in it is not followed either.
    let named = format!("{}/real/../link", bench.home().display());
    let (code, _, err) = bench.tenawa_with(&["uninstall", "--purge"], &[("TENAWA_DATA_DIR", &named)]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("is named with `..`") && err.contains("Nothing was deleted."), "{err}");
    assert_eq!(tree(&bench.home()), before);
}

#[test]
fn purge_deletes_nothing_while_something_setup_made_is_still_in_effect() {
    let not_deleted =
        "tenawa's folders were not deleted, because not everything setup made could be taken away";
    let again = "then run `tenawa uninstall --purge` again";

    // The funnel setup turned on cannot be turned off: Tailscale cannot be reached now.
    let bench = Bench::new().with_tailscale();
    assert_eq!(bench.tenawa(&EVERY_OPTION).0, 0);
    let on = bench.root().join("funnel-on");
    let (tailscale, away) = (bench.bin().join("tailscale"), bench.root().join("tailscale-away"));
    fs::rename(&tailscale, &away).unwrap();
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}{err}");
    // What is still in effect, how to finish, and to purge again afterwards.
    assert!(
        err.contains(&format!("the tunnel setup turned on for {FUNNEL} could not be turned off")),
        "{err}"
    );
    assert!(err.contains("tailscale funnel --https=443 --set-path=/ off"), "{err}");
    // (Tailscale could not be asked whether the funnel is on: that it is, is not claimed.)
    assert!(
        err.contains("(`tailscale` was not found on PATH). It may still be on, so it stays in the settings and nothing was changed. "),
        "{err}"
    );
    assert!(
        err.contains(not_deleted) && err.contains("(a tunnel setup turned on was not taken away completely)"),
        "{err}"
    );
    assert!(err.contains(again), "{err}");
    // Nothing of tenawa's own was deleted: the settings still hold the address and the setup
    // record still names the funnel, so a later run can turn it off.
    assert!(on.exists());
    assert_eq!(bench.settings().outside.map(|outside| outside.address).as_deref(), Some(FUNNEL));
    let record = fs::read_to_string(bench.space.data_dir().join("setup-made")).unwrap();
    assert!(record.contains("funnel\t443\t/\n"), "{record}");
    assert!(out.contains("What stays: the engine (tenawa never removes it), tenawa's own files"), "{out}");
    // Tailscale is back: the same command turns the funnel off, and then deletes the folders.
    fs::rename(&away, &tailscale).unwrap();
    bench.forget_calls();
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(
        bench.calls().contains(&"tailscale funnel --https=443 --set-path=/ off".to_string()),
        "{:?}",
        bench.calls()
    );
    assert!(!on.exists());
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{out}");

    // The auto-start entry cannot be unloaded: it stays as it is, file and all.
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    bench.loaders(false);
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("could not be unloaded") && err.contains("so it was left as it is"), "{err}");
    // By hand: two commands, each on a line of its own, each of which can be run alone.
    let first = if cfg!(target_os = "macos") {
        "\n  launchctl bootout gui/"
    } else {
        "\n  systemctl --user disable --now tenawa.service"
    };
    let second = format!("\n  rm {}\n", bench.entry_shown());
    if cfg!(target_os = "macos") {
        assert_eq!(second, "\n  rm ~/Library/LaunchAgents/tenawa.service.plist\n");
    }
    assert!(err.contains("take the entry away by hand: run each command on its own:"), "{err}");
    assert!(err.contains(first) && err.contains(&second) && !err.contains(" && rm "), "{err}");
    assert!(
        err.contains("Where the first cannot be run on this computer, the last alone removes the entry: it is then gone at the next login."),
        "{err}"
    );
    assert!(err.contains(not_deleted) && err.contains("(the auto-start entry is still there)"), "{err}");
    assert!(err.contains(again), "{err}");
    assert!(bench.entry().is_file());
    assert!(bench.space.config_dir().is_dir() && bench.space.data_dir().join("setup-made").is_file());
    // It unloads again: the next run takes the entry away and deletes the folders.
    bench.loaders(true);
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!bench.entry().exists());
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{out}");

    // A start-up file still holds the capture line (it is read-only now).
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&["capture", "on", "--shell", "zsh"]).0, 0);
    let zshrc = bench.home().join(".zshrc");
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o444)).unwrap();
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        err.contains(not_deleted) && err.contains("(the capture line may still be in ~/.zshrc)"),
        "{err}"
    );
    assert_eq!(capture_lines(&zshrc), 1);
    assert!(bench.space.config_dir().is_dir() && bench.space.data_dir().join("setup-made").is_file());
}

#[test]
fn where_the_service_manager_cannot_be_asked_uninstall_goes_by_what_setup_knows() {
    let no_loaders = |bench: &Bench| {
        for loader in ["launchctl", "systemctl"] {
            fs::remove_file(bench.bin().join(loader)).unwrap();
        }
    };
    // Setup loaded the entry; now no service manager is on PATH. The entry may be running:
    // it stays, file and all, and the folders are not purged.
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    assert!(record_of(&bench).contains("loaded\tservice\n"), "{}", record_of(&bench));
    no_loaders(&bench);
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("could not be unloaded") && err.contains("was not found on PATH"), "{err}");
    assert!(
        err.contains("run each command on its own:\n  ")
            && err.contains(&format!("\n  rm {}\n", bench.entry_shown())),
        "{err}"
    );
    assert!(bench.entry().is_file() && bench.space.data_dir().is_dir());
    // It is back: the entry is unloaded and everything goes.
    bench.loaders(true);
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains(&format!("Auto-start entry: {ENTRY_GONE}")), "{out}");
    assert!(!bench.entry().exists() && !bench.space.data_dir().exists());

    // Setup could not load the entry (no service manager on PATH then either), and nobody
    // can be asked now.
    let bench = Bench::new();
    no_loaders(&bench);
    let before = tree(&bench.home());
    bench.tenawa(&plain_setup(&[]));
    assert!(bench.entry().is_file());
    assert!(!record_of(&bench).contains("loaded\t"), "{}", record_of(&bench));
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    if cfg!(target_os = "macos") {
        // The agent file is a standing order: launchd loads it at the next login whatever
        // setup managed to do. It stays, the folders are not purged, and the by-hand lines
        // are the way on.
        assert_eq!(code, 1, "{out}{err}");
        assert!(
            err.contains(
                "could not be unloaded (`launchctl` was not found on PATH), so it was left as it is"
            ),
            "{err}"
        );
        assert!(
            err.contains("run each command on its own:\n  launchctl bootout gui/")
                && err.contains("\n  rm ~/Library/LaunchAgents/tenawa.service.plist\n"),
            "{err}"
        );
        assert!(
            err.contains("Where the first cannot be run on this computer, the last alone removes the entry: it is then gone at the next login."),
            "{err}"
        );
        assert!(err.contains("(the auto-start entry is still there)"), "{err}");
        assert!(!out.contains("Auto-start entry: deleted"), "{out}");
        assert!(bench.entry().is_file());
        assert!(bench.space.config_dir().is_dir() && bench.space.data_dir().join("setup-made").is_file());
        // The entry's file is removed as those lines say (the one command that can be run
        // here): the same command now finds nothing left to take away, and purges.
        fs::remove_file(bench.entry()).unwrap();
        let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(out.contains("Auto-start entry: there was none."), "{out}");
    } else {
        // A unit file alone starts nothing: setup did not enable it and nothing enables it
        // now, so uninstall takes its file away without asking.
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(
            out.contains("Auto-start entry: deleted")
                && out.contains(
                    "(setup did not enable it, nothing enables it now, and systemd could not be asked)"
                ),
            "{out}"
        );
    }
    assert!(!bench.entry().exists());
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{out}");
    // Nothing of tenawa's is left in the home: the folders setup had made for the entry are
    // gone too, also where the entry's file was removed by hand.
    assert_eq!(tree(&bench.home()), before);
}

/// What the setup record of the bench holds.
fn record_of(bench: &Bench) -> String {
    fs::read_to_string(bench.space.data_dir().join("setup-made")).unwrap_or_default()
}

#[test]
fn a_folder_that_is_kept_keeps_tenawas_other_folder_and_what_stays_is_said_as_it_is() {
    // Somebody put a file of their own into tenawa's config folder.
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    let notes = bench.space.config_dir().join("notes.txt");
    fs::write(&notes, "mine\n").unwrap();
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("holds what tenawa did not put there (notes.txt)"), "{err}");
    // Nothing was deleted in the data folder either: the setup record is what the next run needs.
    assert!(err.contains("Nothing was deleted in tenawa's other folder either."), "{err}");
    assert!(bench.settings_file().is_file() && bench.space.data_dir().join("setup-made").is_file());
    assert!(!out.contains("tenawa's folders: deleted"), "{out}");
    // What stays is said as it is: both folders.
    assert!(
        out.contains(&format!(
            "tenawa's own files ({} and {}; `tenawa uninstall --purge` deletes them)",
            bench.space.config_dir().display(),
            bench.space.data_dir().display()
        )),
        "{out}"
    );
    // The file moved out: the next run deletes both, and says that nothing of tenawa's stays.
    fs::remove_file(&notes).unwrap();
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{out}");
    assert!(out.contains("What stays: the engine (tenawa never removes it) and the program itself"), "{out}");
}

/// What uninstall says of lingering comes from the setup record and from
/// nothing else: a record that holds `linger turned-on` (written by setup on
/// Linux when it saw lingering go from off to on) makes the line, a record
/// without it (every earlier record) makes none, and `--purge` says it before
/// the record goes with the folder. (The record is written by hand here, so
/// that this runs on every computer; the loader stand-ins are the ones of the bench.)
const LINGER_LINE_EN: &str = "Lingering for your account was turned on while tenawa setup ran";
const LINGER_LINE_KO: &str = "계정의 lingering 은 tenawa 준비 명령이 도는 사이에 켜졌고";

fn note_lingering_in_the_record(bench: &Bench) {
    let record = bench.space.data_dir().join("setup-made");
    let mut text = fs::read_to_string(&record).unwrap_or_default();
    text.push_str("linger\tturned-on\n");
    fs::write(&record, text).unwrap();
}

#[test]
fn uninstall_says_that_lingering_stays_on_only_when_the_record_says_it_was_turned_on_while_setup_ran() {
    // A record without the line (as every earlier record is): nothing is said.
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("What stays: the engine"), "{out}");
    assert!(!out.contains("ingering") && !out.contains("disable-linger"), "{out}");

    // With the line: said in the last line, once, with the command to turn it off.
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    note_lingering_in_the_record(&bench);
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(out.matches(LINGER_LINE_EN).count(), 1, "{out}");
    assert!(out.contains("`loginctl disable-linger`"), "{out}");
    let last = out.lines().rev().find(|line| line.contains("What stays")).unwrap();
    assert!(last.contains(LINGER_LINE_EN), "it is part of the line about what stays: {out}");
    // The record stays after a plain uninstall (the next `--purge` says it again).
    assert!(
        fs::read_to_string(bench.space.data_dir().join("setup-made")).unwrap().contains("linger\tturned-on")
    );

    // Korean says the same.
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&["--language", "ko"])).0, 0);
    note_lingering_in_the_record(&bench);
    let (code, out, _) = bench.tenawa(&["uninstall"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(LINGER_LINE_KO) && out.contains("`loginctl disable-linger`"), "{out}");
}

#[test]
fn a_purge_says_that_lingering_stays_on_before_the_record_goes() {
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    note_lingering_in_the_record(&bench);
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!bench.space.data_dir().exists(), "the record went with the folder: {out}");
    assert!(out.contains(LINGER_LINE_EN) && out.contains("`loginctl disable-linger`"), "{out}");
    // The folders are gone, and the line is part of the line that says nothing of tenawa's stays.
    assert!(out.contains("What stays: the engine (tenawa never removes it) and the program itself"), "{out}");
}

#[test]
fn a_purge_that_stops_midway_says_what_went_and_is_finished_by_running_it_again() {
    let bench = Bench::new();
    assert_eq!(bench.tenawa(&plain_setup(&[])).0, 0);
    // One of tenawa's own folders cannot be emptied (it takes no changes).
    let stuck = bench.space.data_dir().join("tunnel");
    fs::create_dir_all(&stuck).unwrap();
    fs::write(stuck.join("config.yml"), "tunnel: x\n").unwrap();
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
    if fs::write(stuck.join("probe"), "").is_ok() {
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"SKIPPED: a folder that takes no changes (the tests run as root)\n",
        );
        return;
    }
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(code, 1, "{out}{err}");
    // Not only the system's error: what was deleted already, and that the same command finishes.
    assert!(err.contains("tenawa's folders could not be deleted completely: "), "{err}");
    assert!(err.contains(&format!("Already deleted: {}", bench.space.config_dir().display())), "{err}");
    assert!(
        err.contains("Run `tenawa uninstall --purge` again when that is fixed: it deletes the rest."),
        "{err}"
    );
    // The config folder went; the data folder is there, with the setup record: it goes last.
    assert!(!bench.space.config_dir().exists());
    assert!(bench.space.data_dir().join("setup-made").is_file());
    // What stays is said as it is: the data folder, and no longer the config folder.
    assert!(
        out.contains(&format!(
            "tenawa's own files ({}; `tenawa uninstall --purge` deletes them)",
            bench.space.data_dir().display()
        )),
        "{out}"
    );

    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!bench.space.data_dir().exists(), "{out}");
}

#[test]
fn uninstall_where_setup_never_ran_changes_and_creates_nothing() {
    let bench = Bench::new().with_tailscale();
    fs::remove_dir(bench.space.config_dir()).unwrap();
    fs::remove_dir(bench.space.data_dir()).unwrap();
    fs::write(bench.home().join(".zshrc"), "export A=1\n").unwrap();
    let before = tree(&bench.home());
    for words in [&["uninstall"][..], &["uninstall", "--purge"], &["capture", "off"]] {
        let (code, out, err) = bench.tenawa(words);
        assert_eq!((code, err.as_str()), (0, ""), "{words:?}: {out}");
        // Nothing in the home changed, and tenawa's own folders were not made for it.
        assert_eq!(tree(&bench.home()), before, "{words:?}: {out}");
        assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{words:?}");
    }
}

#[test]
fn with_nobody_to_ask_setup_does_not_wait_for_an_answer() {
    let bench = Bench::new().with_tailscale();
    let before = tree(bench.root());
    // Standard input is no terminal, and it stays open: a setup that asked would wait forever.
    let mut child = bench
        .space
        .command(TENAWA)
        .args(["setup", "--role", "main"])
        .env("PATH", bench.bin())
        .env("SHELL", "/bin/zsh")
        .current_dir(bench.home())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let held_open = child.stdin.take();
    let started = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > common::PATIENCE {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("setup waited for an answer nobody can give");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    drop(held_open);
    let (out, err) = (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap());
    // It asked nothing, said why it stopped, and touched nothing: no file, no program.
    assert_eq!((output.status.code(), out.as_str()), (Some(2), ""), "{err}");
    assert!(err.contains("not attached to a terminal") && err.contains("Nothing was changed"), "{err}");
    assert_eq!(tree(bench.root()), before);
}

#[test]
fn a_shell_that_cannot_be_told_is_asked_for_before_anything_changes() {
    let bench = Bench::new().with_tailscale();
    let before = tree(bench.root());
    let words = ["setup", "--role", "main", "--capture", "on", "--address", "none"];
    let (code, _, err) = bench.tenawa_with(&words, &[("SHELL", "/bin/tcsh")]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--shell") && err.contains("Nothing was changed"), "{err}");
    assert_eq!(tree(bench.root()), before);
}

#[test]
fn settings_with_a_mistake_stop_setup_before_anything_is_done() {
    let bench = Bench::new().with_tailscale();
    let broken = "# mine\nlanguage = \"korean\"\n";
    fs::write(bench.settings_file(), broken).unwrap();
    let before = tree(bench.root());
    let (code, out, err) = bench.tenawa(&EVERY_OPTION);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("the settings cannot be used") && err.contains("line 2"), "{err}");
    // Not even the engine was looked at; the person's file is as it was.
    assert_eq!(tree(bench.root()), before);
}

#[test]
fn an_engine_that_is_too_old_stops_setup() {
    // (A version that cannot be read counts as too old.)
    for version in ["0.1.20", "0.0.99", "garbage"] {
        let bench = Bench::new().with_tailscale();
        bench.stand_in("hc", &format!("echo 'hc {version}'\n"));
        let before = tree(&bench.home());
        let (code, out, err) = bench.tenawa(&EVERY_OPTION);
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        assert!(err.contains("engine_too_old") && err.contains(version) && err.contains("0.1.21"), "{err}");
        assert!(err.contains("Upgrade the engine with `hc update`."), "{err}");
        // Nothing was set up around an engine that cannot be used, and nobody's engine was
        // upgraded: it was asked for its version and nothing else was run.
        assert_eq!(tree(&bench.home()), before);
        assert!(!bench.settings_file().exists());
        assert_eq!(bench.calls(), ["hc --version"]);
    }
}

#[test]
fn a_program_that_is_there_is_not_installed_over_and_no_install_is_suggested() {
    // Something named `hc` that is not the engine, and an engine that does not answer.
    for (body, said) in [
        ("echo 'herbstclient 0.9.5'\n", "is not the engine"),
        ("echo 'cannot run here' >&2\nexit 126\n", "could not be asked for its version"),
    ] {
        let bench = Bench::new();
        bench.stand_in("hc", body);
        let (code, out, err) = bench.tenawa(&EVERY_OPTION);
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        assert!(err.contains(said), "{err}");
        assert!(err.contains("does not install an engine over a program that is there"), "{err}");
        assert!(err.contains("hc --version`"), "{err}");
        // Installing the engine by hand would put a second one next to it: it is not suggested.
        assert!(!err.contains("install.sh"), "{err}");
        assert_eq!(bench.calls(), ["hc --version"]);
    }
}

/// The scratch release folder of the engine: a build (a gzipped tar archive
/// holding `engine` as the program `herdr-core`, and the app bundle
/// `Herdr Core.app` with the same program in it) and the release list that
/// describes the build. A build that is `damaged` after it was listed no
/// longer matches its SHA-256.
fn release_folder(bench: &Bench, engine: &str, damaged: bool) -> String {
    use sha2::{Digest, Sha256};
    let releases = bench.root().join("releases");
    let version = releases.join("core").join(tenawa_core::engine::TESTED_VERSION);
    let source = bench.root().join("build-source");
    for program in [source.join("herdr-core"), source.join("Herdr Core.app/Contents/MacOS/herdr-core")] {
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        tenawa_testkit::write_program(&program, engine).unwrap();
    }
    fs::create_dir_all(&version).unwrap();
    let archive = version.join("hc.tar.gz");
    let packed = std::process::Command::new("/usr/bin/tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .args(["herdr-core", "Herdr Core.app"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("COPYFILE_DISABLE", "1")
        .status()
        .unwrap();
    assert!(packed.success());
    fs::remove_dir_all(&source).unwrap();
    let sha256: String =
        Sha256::digest(fs::read(&archive).unwrap()).iter().map(|byte| format!("{byte:02x}")).collect();
    if damaged {
        let mut bytes = fs::read(&archive).unwrap();
        bytes.push(0);
        fs::write(&archive, bytes).unwrap();
    }
    let target =
        format!("{}-{}", if cfg!(target_os = "macos") { "macos" } else { "linux" }, std::env::consts::ARCH);
    fs::write(
        version.join("manifest.json"),
        format!(
            "{{\"version\":\"{}\",\"{target}\":{{\"url\":\"file://{}\",\"sha256\":\"{sha256}\"}}}}\n",
            tenawa_core::engine::TESTED_VERSION,
            archive.display()
        ),
    )
    .unwrap();
    format!("file://{}", releases.display())
}

/// Put the programs an engine install reaches on the bench's `PATH`: the
/// `tar` that unpacks the build, and the `codesign` that checks its
/// signature on macOS (here `tar` unpacks for real and `codesign` finds the
/// bundle signed).
fn install_programs(bench: &Bench) {
    bench.stand_in("tar", "PATH=/usr/bin:/bin exec /usr/bin/tar \"$@\"\n");
    bench.stand_in("codesign", "exit 0\n");
}

/// Whether setup installs the app bundle on this computer (macOS, not as root).
fn app_bundle_here() -> bool {
    cfg!(target_os = "macos") && !rustix::process::getuid().is_root()
}

#[test]
fn what_the_service_does_about_an_engine_off_the_path_is_said_in_both_languages() {
    // No engine yet: setup installs the stand-in build into ~/.local/bin, which is not on the PATH.
    // Where the service starts the engine (`self`) it looks in that folder itself, and the line
    // says so; where it does not (`external`), the line says only what is true there.
    for (language, start) in [("en", "self"), ("ko", "self"), ("en", "external"), ("ko", "external")] {
        let bench = Bench::new();
        fs::remove_file(bench.bin().join("hc")).unwrap();
        install_programs(&bench);
        let engine = format!(
            "#!/bin/sh\necho \"installed-hc $*\" >> '{}'\nif [ \"$1\" = --hc-install-bundle ]; then exec /bin/cp \"$2\" \"$3\"; fi\necho 'hc 0.1.21'\n",
            bench.log().display()
        );
        let releases = release_folder(&bench, &engine, false);
        let words: Vec<&str> = plain_setup(&["--language", language])
            .into_iter()
            .map(|word| if word == "external" { start } else { word })
            .collect();
        let (code, out, err) = bench.tenawa_with(&words, &[("HERDR_RELEASES_URL", &releases)]);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        let looks_there = if language == "en" {
            "(it looks there itself)"
        } else {
            "(그 폴더를 스스로 찾습니다)"
        };
        let only_typing = if language == "en" {
            "it matters only for typing `hc` yourself"
        } else {
            "PATH 에 넣는 것은 `hc` 를 직접 입력하려는 경우에만 필요합니다"
        };
        let only_typing_external = if language == "en" {
            "That matters only for typing `hc` yourself"
        } else {
            "`hc` 를 직접 입력하려는 경우에만 필요합니다"
        };
        let old_rule = if language == "en" {
            "the PATH of your login shell must contain"
        } else {
            "로그인 셸의 PATH 에 `hc` 가 있어야 합니다"
        };
        assert!(!out.contains(old_rule), "{language}/{start}: the old rule is still said: {out}");
        if start == "self" {
            assert!(out.contains(looks_there) && out.contains(only_typing), "{language}/{start}: {out}");
            let meaning = if language == "en" {
                "It uses the `hc` that your login shell finds on its PATH; when the login shell finds none, it uses the `hc` or `herdr-core` in ~/.local/bin, where the engine is installed."
            } else {
                "로그인 셸이 PATH 에서 찾은 `hc` 를 쓰고, 로그인 셸이 찾지 못하면 엔진을 설치하는 폴더 ~/.local/bin 의 `hc` 나 `herdr-core` 를 씁니다."
            };
            assert!(out.contains(meaning), "{language}/{start}: {out}");
        } else {
            // Nobody of tenawa's starts the engine here: nothing is said of where the service looks.
            assert!(out.contains(only_typing_external), "{language}/{start}: {out}");
            assert!(!out.contains(looks_there), "{language}/{start}: claims more than the code does: {out}");
        }
    }
}

#[test]
fn setup_and_uninstall_reach_nothing_outside_the_scratch_folders() {
    // A computer without an engine: setup installs the stand-in build from a scratch release folder.
    let bench = Bench::new().with_tailscale();
    fs::remove_file(bench.bin().join("hc")).unwrap();
    install_programs(&bench);
    // The build's program: it answers its version, and asked to install its app bundle (on
    // macOS) it puts itself where it is told.
    let engine = format!(
        "#!/bin/sh\necho \"installed-hc $*\" >> '{}'\nif [ \"$1\" = --hc-install-bundle ]; then exec /bin/cp \"$2\" \"$3\"; fi\necho 'hc 0.1.21'\n",
        bench.log().display()
    );
    let releases = release_folder(&bench, &engine, false);
    // The scratch folders next to the home that setup has no business in.
    let untouched = |bench: &Bench| {
        let mut all = tree(bench.root());
        let ours = ["home/", "tenawa-config/", "tenawa-data/", "calls.log", "funnel-on", "loaded"];
        all.retain(|name, _| !ours.iter().any(|prefix| name.starts_with(prefix)));
        all
    };
    let (before_home, before_rest) = (tree(&bench.home()), untouched(&bench));

    let (code, out, err) = bench.tenawa_with(&EVERY_OPTION, &[("HERDR_RELEASES_URL", &releases)]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("version 0.1.21 was installed") && out.contains("SHA-256"), "{out}");
    assert!(out.contains("is not on PATH. That does not stop the tenawa service from starting the engine (it looks there itself); it matters only for typing `hc` yourself"), "{out}");
    // On macOS the signature of the build's app bundle was checked as well, and the bundle
    // installed by the build's own program; on Linux neither.
    assert_eq!(
        out.contains("The signature of its app bundle was checked too (codesign)"),
        app_bundle_here(),
        "{out}"
    );
    // (macOS as root: the plain program is installed, which no signature covers.
    // Linux: no signature is checked at all.)
    assert_eq!(out.contains("this install rests on the SHA-256 alone"), !app_bundle_here(), "{out}");
    assert_eq!(out.contains("On Linux no signature is checked"), cfg!(target_os = "linux"), "{out}");
    // The way back for an engine installed as the app bundle does not pretend to know where
    // the bundle is.
    assert_eq!(out.contains("Where that program put the bundle Herdr Core.app"), app_bundle_here(), "{out}");
    assert_eq!(
        out.contains("It was installed as the app bundle Herdr Core.app, by the build's own program"),
        app_bundle_here(),
        "{out}"
    );
    // The engine that is in the scratch home now is, byte for byte, the one of the build that was checked.
    let installed = bench.home().join(".local").join("bin");
    assert_eq!(fs::read_to_string(installed.join("herdr-core")).unwrap(), engine);

    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");

    // Every program setup and uninstall needed was reached, and through its stand-in:
    // the log the stand-ins write is the only place any of them was called.
    let calls = bench.calls();
    let loader = if cfg!(target_os = "macos") { "launchctl" } else { "systemctl" };
    let mut reached = vec![
        "tar -xzf ",
        "installed-hc --version",
        loader,
        "tailscale funnel --bg 8362",
        "tailscale funnel --https=443 --set-path=/ off",
    ];
    if cfg!(target_os = "macos") {
        reached.push("codesign --verify ");
    } else {
        assert!(!calls.iter().any(|call| call.starts_with("codesign ")), "{calls:?}");
    }
    if app_bundle_here() {
        reached.push("installed-hc --hc-install-bundle ");
    } else {
        assert!(!calls.iter().any(|call| call.contains("--hc-install-bundle")), "{calls:?}");
    }
    // No script was run: nothing but the build's own program installed anything. (A shell
    // is on the scratch PATH, and would have noted its call.)
    assert!(bench.bin().join("sh").is_file() && bench.bin().join("bash").is_file());
    assert!(!calls.iter().any(|call| call.starts_with("sh ") || call.starts_with("bash ")), "{calls:?}");
    for program in reached {
        assert!(
            calls.iter().any(|call| call.starts_with(program)),
            "`{program}` was not reached through its stand-in: {calls:?}"
        );
    }
    // Every path any of them was given is inside the scratch folder.
    let root = bench.root().display().to_string();
    for call in &calls {
        // (`/` after `--set-path=` of `tailscale` is a path of a funnel, not of this computer.)
        let call = &match call.starts_with("tailscale ") {
            true => call.replace("--set-path=/", "--set-path"),
            false => call.to_string(),
        };
        for word in call.split([' ', '=']).filter(|word| word.starts_with('/') || word.starts_with("file://"))
        {
            let path = word.trim_start_matches("file://");
            assert!(path.starts_with(&root), "`{word}` is outside the scratch folder, in: {call}");
        }
    }
    // The app bundle was installed into the scratch home.
    if app_bundle_here() {
        let command = calls.iter().find(|call| call.contains("--hc-install-bundle")).unwrap();
        assert!(command.ends_with(&format!(" {}", installed.join("herdr-core").display())), "{command}");
    }

    // What is left in the home is the engine and nothing of tenawa; tenawa's folders are gone;
    // and nothing else in the scratch folder changed.
    let mut left = tree(&bench.home());
    for engine in [".local/", ".local/bin/", ".local/bin/hc", ".local/bin/herdr-core"] {
        assert!(left.remove(engine).is_some(), "the engine stays: {engine}");
    }
    assert_eq!(left, before_home);
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists());
    assert_eq!(untouched(&bench), before_rest);
}

#[test]
fn a_build_that_does_not_match_its_release_list_is_not_installed() {
    let bench = Bench::new();
    fs::remove_file(bench.bin().join("hc")).unwrap();
    install_programs(&bench);
    let releases = release_folder(&bench, "#!/bin/sh\necho 'hc 0.1.21'\n", true);
    let before = tree(&bench.home());
    let (code, out, err) = bench.tenawa_with(&EVERY_OPTION, &[("HERDR_RELEASES_URL", &releases)]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("SHA-256") && err.contains("Nothing was installed"), "{err}");
    // It says that the build did not pass the check, and names no other way to install it.
    assert!(err.contains("The build did not pass this check"), "{err}");
    assert!(!err.contains("install.sh") && !err.contains("curl"), "{err}");
    // Nothing ran (the build was not even unpacked), and the home is untouched.
    assert_eq!(bench.calls(), Vec::<String>::new());
    assert_eq!(tree(&bench.home()), before);
    assert!(!bench.settings_file().exists());
}

#[test]
fn capture_on_and_off_put_the_line_in_and_take_it_out() {
    let bench = Bench::new();
    let zshrc = bench.home().join(".zshrc");
    fs::write(&zshrc, "export A=1\n").unwrap();

    let (code, out, err) = bench.tenawa(&["capture", "on"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("Capture is on for zsh") && out.contains("~/.zshrc: changed"), "{out}");
    assert_eq!(capture_lines(&zshrc), 1);
    assert_eq!(bench.settings().capture.enabled, Some(true));
    // What the line runs still works as before: here nothing can be captured, so it says nothing.
    let (code, out, err) = bench.tenawa(&["capture", "run", "--shell", "zsh"]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));

    let (code, out, err) = bench.tenawa(&["capture", "off"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(fs::read_to_string(&zshrc).unwrap(), "export A=1\n");
    assert_eq!(bench.settings().capture.enabled, Some(false));
    // Capture never needed a program of the PATH.
    assert_eq!(bench.calls(), Vec::<String>::new());

    // A shell nobody named and `SHELL` does not tell.
    let (code, out, err) = bench.tenawa_with(&["capture", "on"], &[("SHELL", "/bin/tcsh")]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("--shell"), "{err}");
    assert_eq!(capture_lines(&zshrc), 0);
}

#[test]
fn a_shell_file_that_cannot_be_rewritten_says_which_line_to_add_by_hand() {
    let bench = Bench::new();
    let zshrc = bench.home().join(".zshrc");
    fs::write(&zshrc, "export A=1\n").unwrap();
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o444)).unwrap();
    let (code, out, err) = bench.tenawa(&["capture", "on", "--shell", "zsh"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("is read-only") && err.contains("Nothing was changed."), "{err}");
    assert!(err.contains("add this line to ~/.zshrc yourself, as its first line:\n  "), "{err}");
    assert!(err.contains("capture run --shell zsh"), "the line itself is given: {err}");
    // The file is named in one form all through the message.
    assert!(err.contains("~/.zshrc is read-only") && !err.contains(&zshrc.display().to_string()), "{err}");
    // The line alone does not switch capture on: the second step is said too.
    assert!(err.contains("then run `tenawa capture on --shell zsh` again"), "{err}");
    assert_eq!(fs::read_to_string(&zshrc).unwrap(), "export A=1\n");
    assert_ne!(bench.settings().capture.enabled, Some(true));
    // `setup --capture on` says the same two steps, and leaves the setting as it is.
    let (code, out, _) =
        bench.tenawa(&["setup", "--role", "main", "--capture", "on", "--shell", "zsh", "--address", "none"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("- Capture: FAILED: ") && out.contains("as its first line:\n  "), "{out}");
    assert!(out.contains("then run `tenawa capture on --shell zsh` again"), "{out}");
    assert_ne!(bench.settings().capture.enabled, Some(true));

    // Both steps done: the line added by hand (the one that was given, as the first line),
    // then `capture on` again. It finds the line, rewrites nothing, and switches the setting on.
    let line = err.lines().find(|line| line.contains("capture run --shell zsh")).unwrap().trim();
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&zshrc, format!("{line}\nexport A=1\n")).unwrap();
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o444)).unwrap();
    let by_hand = fs::read_to_string(&zshrc).unwrap();
    let (code, out, err) = bench.tenawa(&["capture", "on", "--shell", "zsh"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("~/.zshrc: already as it should be"), "{out}");
    assert_eq!(bench.settings().capture.enabled, Some(true));
    assert_eq!(fs::read_to_string(&zshrc).unwrap(), by_hand);
}

#[test]
fn switching_capture_off_is_not_stopped_by_one_file_and_the_setting_goes_off_first() {
    let switch_off: [&[&str]; 3] = [
        &["capture", "off"],
        &["setup", "--capture", "off", "--role", "main", "--address", "none", "--engine-start", "external"],
        &["uninstall"],
    ];
    for words in switch_off {
        let bench = Bench::new();
        assert_eq!(bench.tenawa(&["capture", "on", "--shell", "bash"]).0, 0);
        assert_eq!(bench.settings().capture.enabled, Some(true));
        // A link to nothing where `.zshrc` would be, and a read-only `.profile` that holds the
        // line (put there by hand).
        std::os::unix::fs::symlink("dotfiles-gone/zshrc", bench.home().join(".zshrc")).unwrap();
        let profile = bench.home().join(".profile");
        let line = tenawa_capture::capture_line(tenawa_capture::Shell::Bash, TENAWA).unwrap();
        fs::write(&profile, format!("export P=1\n{line}\n")).unwrap();
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o444)).unwrap();

        let (code, out, err) = bench.tenawa(words);
        assert_eq!(code, 1, "{words:?}: {out}{err}");
        // Capture is off whatever is left, and every other file is done.
        assert_eq!(bench.settings().capture.enabled, Some(false), "{words:?}");
        assert!(!bench.home().join(".bashrc").exists() && !bench.home().join(".bash_profile").exists());
        // What is left is named, with what to do by hand.
        let said = format!("{out}{err}");
        assert!(
            said.contains(".profile is read-only") && said.contains("it still holds the capture line"),
            "{said}"
        );
        assert!(said.contains(&format!("the line that holds `{}`", line_marker())), "{said}");
        assert_eq!(capture_lines(&profile), 1);
    }
}

#[test]
fn an_address_written_by_hand_is_stored_and_its_tunnel_is_never_touched() {
    let bench = Bench::new().with_tailscale();
    let (code, out, err) = bench.tenawa(&["address", "set", "https://Me.Example/"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("https://me.example") && out.contains("http://127.0.0.1:8362"), "{out}");
    let outside = bench.settings().outside.unwrap();
    assert_eq!((outside.address.as_str(), outside.made_by), ("https://me.example", AddressSource::Manual));
    // The person's tunnel is theirs: no tunnel program was asked for anything.
    assert_eq!(bench.calls(), Vec::<String>::new());

    // Setup keeps it: without an answer for the address, and also when asked to make one
    // with whatever tunnel is there. And uninstall leaves the person's tunnel alone.
    for more in [&[][..], &["--address", "auto"]] {
        let mut words = vec!["setup", "--role", "main", "--capture", "off", "--engine-start", "external"];
        words.extend(more);
        let (code, out, _) = bench.tenawa(&words);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("https://me.example (manual), as before"), "{words:?}: {out}");
        assert_eq!(bench.settings().outside.unwrap().made_by, AddressSource::Manual);
    }
    let (code, out, _) = bench.tenawa(&["uninstall"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(bench.settings().outside, None);
    assert!(!bench.calls().iter().any(|call| call.starts_with("tailscale")), "{:?}", bench.calls());
}

#[test]
fn an_address_set_by_hand_takes_over_from_the_tunnel_setup_turned_on() {
    let bench = Bench::new().with_tailscale();
    assert_eq!(bench.tenawa(&EVERY_OPTION).0, 0);
    assert!(bench.root().join("funnel-on").exists());
    bench.forget_calls();
    let (code, out, err) = bench.tenawa(&["address", "set", "https://me.example"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("The tunnel setup had turned on is off"), "{out}");
    assert!(!bench.root().join("funnel-on").exists());
    assert_eq!(bench.settings().outside.unwrap().made_by, AddressSource::Manual);

    // `--address none` forgets it.
    let (code, out, _) = bench.tenawa(&["setup", "--address", "none"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(bench.settings().outside, None);
}

#[test]
fn a_tunnel_setup_turned_on_that_cannot_be_turned_off_stays_recorded_and_is_tried_again() {
    let bench = Bench::new().with_tailscale();
    assert_eq!(bench.tenawa(&EVERY_OPTION).0, 0);
    let on = bench.root().join("funnel-on");
    assert!(on.exists());
    let funnel = || {
        let outside = bench.settings().outside.unwrap();
        (outside.address, outside.made_by)
    };
    // Tailscale cannot be reached now.
    let (tailscale, away) = (bench.bin().join("tailscale"), bench.root().join("tailscale-away"));
    fs::rename(&tailscale, &away).unwrap();
    bench.stand_in("cloudflared", "exit 0\n");
    bench.forget_calls();
    let wanting_it_off: [&[&str]; 4] = [
        &["setup", "--address", "none"],
        &["address", "set", "https://me.example"],
        &["setup", "--address", "cloudflare", "--cloudflare-hostname", "t.example.com"],
        &["uninstall"],
    ];
    for words in wanting_it_off {
        let (code, out, err) = bench.tenawa(words);
        assert_eq!(code, 1, "{words:?}: {out}{err}");
        let said = format!("{out}{err}");
        assert!(
            said.contains(&format!("the tunnel setup turned on for {FUNNEL} could not be turned off")),
            "{said}"
        );
        assert!(
            said.contains("`tailscale` was not found on PATH")
                && said.contains("tailscale funnel --https=443 --set-path=/ off")
        );
        // Nobody could be asked whether it is on.
        assert!(said.contains("It may still be on, so it stays") && !said.contains("is still on"), "{said}");
        // What setup turned on stays recorded, and on; no other tunnel was even asked for.
        assert_eq!(funnel(), (FUNNEL.to_string(), AddressSource::Tailscale), "{words:?}");
        assert!(on.exists());
        assert!(!bench.calls().iter().any(|call| call.starts_with("cloudflared")), "{:?}", bench.calls());
    }
    // Back: the next run turns it off.
    fs::rename(&away, &tailscale).unwrap();
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(bench.settings().outside, None);
    assert!(!on.exists());
}

#[test]
fn a_tunnel_program_that_is_there_but_fails_is_a_failed_step() {
    let setup = |bench: &Bench, address: &str| {
        let words = [
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--address",
            address,
            "--cloudflare-hostname",
            "t.example.com",
        ];
        bench.tenawa(&words)
    };
    // Tailscale is there, but stopped: asked for by name, or chosen by `auto`.
    let bench = Bench::new();
    bench.stand_in("tailscale", "echo 'Tailscale is stopped.' >&2\nexit 1\n");
    for address in ["tailscale", "auto"] {
        let (code, out, _) = setup(&bench, address);
        assert_eq!(code, 1, "{address}: {out}");
        assert!(
            out.contains("- Outside address: FAILED: Tailscale Funnel did not make the outside address: Tailscale could not be asked: Tailscale is stopped."),
            "{address}: {out}"
        );
        assert!(out.contains("`--address none`"), "{out}");
        // (What Tailscale said ends with a period: the sentence goes on without doubling it.)
        assert!(out.contains("Tailscale is stopped. Fix that") && !out.contains(".."), "{out}");
        assert_eq!(bench.settings().outside, None);
    }
    // Switching from the funnel setup turned on to a Cloudflare tunnel that cannot be made: the
    // funnel is off, so its address is out of the settings as well.
    let bench = Bench::new().with_tailscale();
    assert_eq!(bench.tenawa(&EVERY_OPTION).0, 0);
    bench.stand_in("cloudflared", "echo 'Cannot determine default origin certificate path.' >&2\nexit 1\n");
    let (code, out, _) = setup(&bench, "cloudflare");
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("The tunnel setup had turned on is off.") && !bench.root().join("funnel-on").exists(),
        "{out}"
    );
    assert_eq!(bench.settings().outside, None);

    // cloudflared is there, but not logged in.
    let bench = Bench::new();
    bench.stand_in("cloudflared", "echo 'Cannot determine default origin certificate path.' >&2\nexit 1\n");
    for address in ["cloudflare", "auto"] {
        let (code, out, _) = setup(&bench, address);
        assert_eq!(code, 1, "{address}: {out}");
        assert!(out.contains("FAILED: Cloudflare Tunnel did not make the outside address"), "{out}");
        assert!(out.contains("origin certificate"), "{out}");
    }
}

#[test]
fn a_tunnel_program_asked_for_by_name_that_is_not_there_is_a_failed_step() {
    for (address, program) in [("tailscale", "tailscale"), ("cloudflare", "cloudflared")] {
        let bench = Bench::new();
        let (code, out, _) = bench.tenawa(&[
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--address",
            address,
            "--cloudflare-hostname",
            "t.example.com",
        ]);
        assert_eq!(code, 1, "{address}: {out}");
        assert!(
            out.contains(&format!(
                "- Outside address: FAILED: none was made (`{program}` was not found on PATH)."
            )),
            "{address}: {out}"
        );
        // With how to get one all the same.
        assert!(out.contains("tenawa setup --address tailscale"), "{out}");
        assert!(out.contains("tenawa address set https://<its address>"), "{out}");
        assert_eq!(bench.settings().outside, None);
    }
    // An address made earlier is kept, and the step fails all the same.
    let bench = Bench::new().with_tailscale();
    assert_eq!(bench.tenawa(&EVERY_OPTION).0, 0);
    fs::rename(bench.bin().join("tailscale"), bench.root().join("tailscale-away")).unwrap();
    let (code, out, _) = bench.tenawa(&["setup", "--address", "tailscale"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains(&format!(
            "- Outside address: FAILED: `tailscale` was not found on PATH, so nothing was made and nothing was changed: the outside address stays {FUNNEL} (Tailscale Funnel), as it was."
        )),
        "{out}"
    );
    assert_eq!(bench.settings().outside.map(|outside| outside.address).as_deref(), Some(FUNNEL));
}

/// A Tailscale whose `funnel --bg` also leaves the settings file with a
/// mistake in it (as somebody saving it half-edited at that moment would):
/// the step after the funnel is on, writing its address down, then fails.
/// While the file `stuck` is there, its funnel cannot be turned off.
fn tailscale_before_a_failing_step(bench: &Bench) -> PathBuf {
    let (on, status, stuck) =
        (bench.root().join("funnel-on"), bench.root().join("funnel.json"), bench.root().join("stuck"));
    fs::write(
        &status,
        "{\"TCP\":{\"443\":{\"HTTPS\":true}},\"Web\":{\"box.tail1234.ts.net:443\":{\"Handlers\":{\"/\":{\"Proxy\":\"http://127.0.0.1:8362\"}}}},\"AllowFunnel\":{\"box.tail1234.ts.net:443\":true}}\n",
    )
    .unwrap();
    bench.stand_in(
        "tailscale",
        &format!(
            "case \"$*\" in\n  'status --json') echo '{{\"BackendState\":\"Running\"}}' ;;\n  'funnel status --json') if [ -f '{0}' ]; then /bin/cat '{1}'; else echo '{{}}'; fi ;;\n  'funnel --bg 8362') : > '{0}'; echo 'language = \"klingon\"' > '{3}' ;;\n  'funnel --https=443 --set-path=/ off') if [ -f '{2}' ]; then echo 'Tailscale is stopped.' >&2; exit 1; fi; /bin/rm -f '{0}' ;;\n  *) echo \"unexpected: $*\" >&2; exit 64 ;;\nesac\n",
            on.display(),
            status.display(),
            stuck.display(),
            bench.settings_file().display()
        ),
    );
    stuck
}

#[test]
fn a_funnel_whose_address_cannot_be_kept_is_turned_off_again_or_stays_in_the_record() {
    let words = [
        "setup",
        "--role",
        "main",
        "--capture",
        "off",
        "--engine-start",
        "external",
        "--address",
        "tailscale",
    ];
    let bench = Bench::new();
    let stuck = tailscale_before_a_failing_step(&bench);
    let on = bench.root().join("funnel-on");
    let record = || fs::read_to_string(bench.space.data_dir().join("setup-made")).unwrap_or_default();

    // The funnel is on, then the settings cannot be written: it is turned off again at once.
    let (code, out, _) = bench.tenawa(&words);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("- Outside address: FAILED: the outside address could not be written to the settings: "),
        "{out}"
    );
    assert!(out.contains("Tailscale Funnel, which this run had turned on, was turned off again."), "{out}");
    assert!(
        bench.calls().contains(&"tailscale funnel --https=443 --set-path=/ off".to_string()),
        "{:?}",
        bench.calls()
    );
    assert!(!on.exists() && !record().lines().any(|line| line.starts_with("funnel")), "{}", record());

    // It cannot be turned off again either: it stays on, and in the setup record.
    fs::remove_file(bench.settings_file()).unwrap();
    fs::write(&stuck, "").unwrap();
    let (code, out, _) = bench.tenawa(&words);
    assert_eq!(code, 1, "{out}");
    for said in [
        // (Tailscale said that the funnel is on, and did not turn it off: it is on.)
        "Tailscale Funnel, which this run had turned on, could not be turned off again (Tailscale did not turn Funnel off: Tailscale is stopped): it is still on, and stays in the setup record",
        "`tenawa setup --address none` or `tenawa uninstall` turns it off",
        "`tailscale funnel --https=443 --set-path=/ off`",
    ] {
        assert!(out.contains(said), "`{said}` missing from:\n{out}");
    }
    assert!(on.exists() && record().contains("funnel\t443\t/\n"), "{}", record());

    // The settings never held its address. A later run turns it off all the same, from the
    // record: first one that cannot (it stays recorded), then one that can.
    fs::remove_file(bench.settings_file()).unwrap();
    assert_eq!(bench.settings().outside, None);
    let (code, out, err) =
        bench.tenawa(&["setup", "--address", "none", "--role", "main", "--capture", "off"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        out.contains("the Tailscale Funnel an earlier run of setup turned on (its address never reached the settings) could not be turned off (Tailscale did not turn Funnel off: Tailscale is stopped). It is still on, so it stays in the setup record and nothing was changed: "),
        "{out}"
    );
    assert!(on.exists() && record().contains("funnel\t443\t/\n"), "{}", record());
    fs::remove_file(&stuck).unwrap();
    bench.forget_calls();
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("the setup record named what an earlier run had turned on"), "{out}");
    assert!(out.contains("The tunnel setup had turned on is off."), "{out}");
    assert!(
        bench.calls().contains(&"tailscale funnel --https=443 --set-path=/ off".to_string()),
        "{:?}",
        bench.calls()
    );
    assert!(!on.exists() && !record().lines().any(|line| line.starts_with("funnel")), "{}", record());
}

#[test]
fn without_a_tunnel_program_setup_says_how_and_ends_well_without_an_address() {
    let bench = Bench::new();
    let (code, out, err) = bench.tenawa(&[
        "setup",
        "--role",
        "main",
        "--capture",
        "off",
        "--address",
        "auto",
        "--engine-start",
        "self",
    ]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(bench.settings().outside, None);
    for said in [
        "- Outside address: none was made (`tailscale` was not found on PATH; `cloudflared` was not found on PATH)",
        "tenawa setup --address tailscale",
        "tenawa address set https://<its address>",
        "Callers on this computer work without it",
        "- Start mode: not chosen. There is no built-in start mode: until one is chosen, `start_session` has to say `bypass` itself in each call, and `new_project` and `new_branch`, which have no such input, are refused.",
        "- Default agent: not chosen",
        "undo: tenawa setup --default-agent <name>",
    ] {
        assert!(out.contains(said), "`{said}` missing from:\n{out}");
    }
    // The start mode and the default agent were not chosen for the person. (The language is
    // not asked and is the one of the environment's locale: its own tests are
    // `setup_*` in onboarding.rs.)
    let settings = bench.settings();
    assert_eq!((settings.start_mode, settings.default_agent), (None, None));
}

#[test]
fn the_report_is_in_the_language_that_was_chosen() {
    let bench = Bench::new();
    let (code, out, _) = bench.tenawa(&[
        "setup",
        "--role",
        "main",
        "--capture",
        "off",
        "--address",
        "none",
        "--engine-start",
        "external",
        "--language",
        "ko",
    ]);
    assert_eq!(code, 0, "{out}");
    for said in [
        "준비 명령이 한 일과 되돌리는 법:",
        "- 엔진:",
        "- 엔진 켜기: external",
        "- 자동 시작:",
        "- 역할: main",
        "- 붙잡기: 꺼짐",
        "- 시작 모드:",
        "- 기본 에이전트: 고르지 않았습니다",
        "- 바깥 주소: 없음",
        "- 언어: ko",
    ] {
        assert!(out.contains(said), "`{said}` missing from:\n{out}");
    }
    assert_eq!(bench.settings().language, Some(Language::Ko));
}

#[test]
fn a_computer_that_joins_is_given_the_join_command_and_no_outside_address() {
    let bench = Bench::new().with_tailscale();
    let words = [
        "setup",
        "--role",
        "member",
        "--main-address",
        "https://main.example/",
        "--host",
        "mb",
        "--capture",
        "off",
        "--engine-start",
        "self",
    ];
    let (code, out, err) = bench.tenawa(&words);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    // Setup did not wait for anybody: it ends with the exact command.
    assert!(out.contains("- Role: member: not joined yet"), "{out}");
    assert!(out.contains("Run: tenawa join https://main.example --host mb"), "{out}");
    // What `tenawa status` shows until then, and what the role is afterwards.
    assert!(
        out.contains("Until the join is approved this computer has no role (`tenawa status` shows `Role: none`); once it is approved, its role is `member`."),
        "{out}"
    );
    // It is not told to get an outside address: the main computer has it.
    assert!(
        out.contains("- Outside address: none: a computer that joins a main computer has no outside address of its own; the main computer has it."),
        "{out}"
    );
    assert!(!out.contains("To get one"), "{out}");
    let settings = bench.settings();
    assert_eq!((settings.role, settings.outside), (None, None), "the join itself writes the role");
    // "No outside address" is not kept as an answer here: a computer that joins was never
    // asked for one.
    assert!(!record_of(&bench).contains("address\t"), "{}", record_of(&bench));
    assert!(!bench.calls().iter().any(|call| call.starts_with("tailscale")), "{:?}", bench.calls());
}

#[test]
fn a_cloudflare_tunnel_and_its_entry_are_made_by_setup_and_taken_away_by_uninstall() {
    let bench = Bench::new();
    let made = bench.root().join("tunnel-made");
    bench.stand_in(
        "cloudflared",
        &format!(
            "case \"$*\" in\n  'tunnel list --output json') if [ -f '{0}' ]; then echo '[{{\"id\":\"6ff42ae2-765d-4adf-8112-31c55c1551ef\",\"name\":\"tenawa\"}}]'; else echo '[]'; fi ;;\n  'tunnel create tenawa') : > '{0}' ;;\n  'tunnel route dns 6ff42ae2-765d-4adf-8112-31c55c1551ef t.example.com') ;;\n  *) echo \"unexpected: $*\" >&2; exit 64 ;;\nesac\n",
            made.display()
        ),
    );
    let before = tree(&bench.home());
    let words = [
        "setup",
        "--role",
        "main",
        "--capture",
        "off",
        "--engine-start",
        "external",
        "--address",
        "cloudflare",
        "--cloudflare-hostname",
        "t.example.com",
    ];
    let (code, out, err) = bench.tenawa(&words);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("https://t.example.com (Cloudflare Tunnel turned on"), "{out}");
    let outside = bench.settings().outside.unwrap();
    assert_eq!(
        (outside.address.as_str(), outside.made_by),
        ("https://t.example.com", AddressSource::Cloudflare)
    );
    let tunnel_entry = bench.entry().with_file_name(if cfg!(target_os = "macos") {
        "tenawa.tunnel.plist"
    } else {
        "tenawa-tunnel.service"
    });
    assert!(tunnel_entry.is_file());
    let config = fs::read_to_string(bench.space.data_dir().join("tunnel").join("config.yml")).unwrap();
    assert!(config.contains("service: http://127.0.0.1:8362"), "{config}");

    // The settings forget the address (edited by hand): the entry is still setup's own, and goes.
    let kept: String = fs::read_to_string(bench.settings_file())
        .unwrap()
        .lines()
        .take_while(|line| *line != "[outside]")
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(bench.settings_file(), kept).unwrap();
    assert_eq!(bench.settings().outside, None);
    // (And the setup record does not name it either: it was lost.)
    let record = bench.space.data_dir().join("setup-made");
    let held = fs::read_to_string(&record).unwrap();
    assert!(held.contains("tunnel\thttps://t.example.com\n"), "{held}");
    fs::write(&record, held.replace("tunnel\thttps://t.example.com\n", "")).unwrap();
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains(&format!("Tunnel entry: {ENTRY_GONE}")), "{out}");
    assert_eq!(tree(&bench.home()), before);
    // The tunnel in the person's account was not deleted.
    assert!(made.exists());
    assert!(!bench.calls().iter().any(|call| call.contains("delete")), "{:?}", bench.calls());
}

/// Have setup make a Cloudflare tunnel on `bench` (through a stand-in
/// `cloudflared`), saying what it says in `language`. The answer is the
/// tunnel's auto-start entry and the tunnel's configuration file.
fn cloudflare_tunnel(bench: &Bench, language: &str) -> (PathBuf, PathBuf) {
    let made = bench.root().join("tunnel-made");
    bench.stand_in(
        "cloudflared",
        &format!(
            "case \"$*\" in\n  'tunnel list --output json') if [ -f '{0}' ]; then echo '[{{\"id\":\"6ff42ae2-765d-4adf-8112-31c55c1551ef\",\"name\":\"tenawa\"}}]'; else echo '[]'; fi ;;\n  'tunnel create tenawa') : > '{0}' ;;\n  'tunnel route dns 6ff42ae2-765d-4adf-8112-31c55c1551ef t.example.com') ;;\n  *) echo \"unexpected: $*\" >&2; exit 64 ;;\nesac\n",
            made.display()
        ),
    );
    let words = [
        "setup",
        "--role",
        "main",
        "--capture",
        "off",
        "--engine-start",
        "external",
        "--address",
        "cloudflare",
        "--cloudflare-hostname",
        "t.example.com",
        "--language",
        language,
    ];
    let (code, out, err) = bench.tenawa(&words);
    assert_eq!(code, 0, "{language}: {out}{err}");
    let tunnel_entry = bench.entry().with_file_name(if cfg!(target_os = "macos") {
        "tenawa.tunnel.plist"
    } else {
        "tenawa-tunnel.service"
    });
    let config = bench.space.data_dir().join("tunnel").join("config.yml");
    assert!(tunnel_entry.is_file() && config.is_file(), "{language}");
    (tunnel_entry, config)
}

#[test]
fn a_tunnel_whose_entry_file_cannot_be_deleted_is_said_to_be_off_and_the_next_run_finishes() {
    let bench = Bench::new();
    let (tunnel_entry, config) = cloudflare_tunnel(&bench, "en");
    let address = || bench.settings().outside.map(|outside| outside.address);
    // The folder of the entries takes no change now: the service manager unloads the tunnel's
    // entry, and then the entry's file cannot be deleted.
    let folder = tunnel_entry.parent().unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    let (code, out, err) = bench.tenawa(&["setup", "--address", "none"]);
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(code, 1, "{out}{err}");
    // What is true is said: the tunnel is off, and not everything is as it was. Neither that
    // it is (or may be) still on, nor that nothing was changed.
    assert!(
        out.contains("- Outside address: FAILED: the tunnel setup turned on for https://t.example.com is off now, but could not be taken away completely: the file of its auto-start entry could not be deleted ("),
        "{out}"
    );
    assert!(
        out.contains("). So it stays in the settings: run this again when that is fixed, or take the entry away by hand and run this again. By hand: run each command on its own:\n"),
        "{out}"
    );
    assert!(!out.contains("still on") && !out.contains("still be on"), "{out}");
    assert!(!out.contains("nothing was changed"), "{out}");
    // The entry was told to unload; its file, the tunnel's own files and the address stay.
    assert_eq!(bench.unloads(), 1, "{:?}", bench.calls());
    assert!(tunnel_entry.is_file() && config.is_file());
    assert_eq!(address().as_deref(), Some("https://t.example.com"));

    // The folder takes changes again: the same command finishes.
    let (code, out, err) = bench.tenawa(&["setup", "--address", "none"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!tunnel_entry.exists() && !config.exists(), "{out}");
    assert_eq!(address(), None);
}

#[test]
fn a_tunnel_whose_entry_cannot_be_taken_away_is_not_said_to_be_on() {
    let entry = if cfg!(target_os = "macos") { "tenawa.tunnel" } else { "tenawa-tunnel.service" };
    for (language, sentence, in_short) in [
        (
            "en",
            "so it was left as it is). It may still be on, so it stays in the settings and nothing was changed: ",
            "a tunnel setup turned on was not taken away completely",
        ),
        (
            "ko",
            "그대로 두었습니다). 아직 켜져 있을 수 있으므로 설정에 그대로 두었고 아무것도 바꾸지 않았습니다.",
            "준비 명령이 켠 터널을 끝까지 걷어 내지 못했습니다",
        ),
    ] {
        // A Cloudflare tunnel setup made, with its auto-start entry.
        let bench = Bench::new();
        let (tunnel_entry, config) = cloudflare_tunnel(&bench, language);

        // The service manager does not unload entries now: the tunnel's entry stays, with
        // the tunnel's files. An entry that is in place (and loaded) is not known to be
        // running: the sentence says that the tunnel may still be on, and the few words
        // about what keeps the folders from being deleted say that it was not taken away
        // completely (which holds also where it is off and only its entry's file is left).
        bench.loaders(false);
        let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
        assert_eq!(code, 1, "{language}: {out}{err}");
        assert!(err.contains(&format!("`{entry}`")) && err.contains(sentence), "{language}: {err}");
        assert!(err.contains(in_short), "{language}: {err}");
        assert!(!err.contains("is still on") && !err.contains("아직 켜져 있으므로"), "{language}: {err}");
        assert!(!err.contains("아직 켜져 있습니다"), "{language}: {err}");
        assert!(tunnel_entry.is_file() && config.is_file(), "{language}");
        assert_eq!(
            bench.settings().outside.map(|outside| outside.address).as_deref(),
            Some("https://t.example.com"),
            "{language}"
        );

        // It unloads again: the same command takes everything away.
        bench.loaders(true);
        let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
        assert_eq!((code, err.as_str()), (0, ""), "{language}: {out}");
        assert!(!tunnel_entry.exists() && !bench.space.data_dir().exists(), "{language}");
    }
}

/// Setup for a main computer without capture or outside address, with
/// `more` options.
fn plain_setup<'a>(more: &[&'a str]) -> Vec<&'a str> {
    let mut words = vec![
        "setup",
        "--role",
        "main",
        "--capture",
        "off",
        "--address",
        "none",
        "--engine-start",
        "external",
    ];
    words.extend(more);
    words
}

/// (Only a Linux computer has systemd: on another one this test has nothing to look at.)
#[test]
#[cfg(target_os = "linux")]
fn on_linux_a_unit_systemd_cannot_take_fails_setup_with_the_commands_to_run() {
    let bench = Bench::new();
    bench.stand_in("systemctl", "echo 'Failed to connect to bus' >&2\nexit 1\n");
    let (code, out, _) = bench.tenawa(&plain_setup(&[]));
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("- Auto-start: FAILED: "), "{out}");
    assert!(
        out.contains("`systemctl --user daemon-reload && systemctl --user enable --now tenawa.service`"),
        "{out}"
    );
    assert!(!out.contains("log in next"), "{out}");
}

#[test]
fn the_default_agent_is_stored_kept_by_a_later_run_and_left_by_uninstall() {
    let bench = Bench::new();
    let (code, out, err) = bench.tenawa(&plain_setup(&["--default-agent", "claude"]));
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(bench.settings().default_agent.as_deref(), Some("claude"));
    assert!(out.contains("- Default agent: claude\n"), "{out}");

    // A later run without the option keeps it, and says so.
    let (code, out, err) = bench.tenawa(&["setup", "--address", "none"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(bench.settings().default_agent.as_deref(), Some("claude"));
    assert!(out.contains("- Default agent: claude\n"), "{out}");

    // Uninstall leaves it, as it leaves the start mode.
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(bench.settings().default_agent.as_deref(), Some("claude"));

    // One whose definition is gone since (a file deleted, or broken) is kept, and said to be gone.
    let dirs = tenawa_core::names::Dirs { config: bench.space.config_dir(), data: bench.space.data_dir() };
    Store::open(&dirs)
        .unwrap()
        .update_settings(|settings| settings.default_agent = Some("gone".into()))
        .unwrap();
    let (code, out, err) = bench.tenawa(&["setup", "--address", "none"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(
        out.contains("- Default agent: gone, but tenawa knows no agent definition of that name now"),
        "{out}"
    );
    assert!(out.contains("undo: tenawa setup --default-agent <name>"), "{out}");
    assert_eq!(bench.settings().default_agent.as_deref(), Some("gone"));
}

#[test]
fn a_default_agent_tenawa_does_not_know_is_a_usage_error_that_changes_nothing() {
    let bench = Bench::new();
    // An agent definition of the person's own, and a file that is not one.
    let agents = bench.space.config_dir().join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(agents.join("robo.toml"), "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\"]\n")
        .unwrap();
    fs::write(agents.join("broken.toml"), "name = \"broken\"\ncolour = \"red\"\n").unwrap();
    let before = tree(bench.root());
    for name in ["nope", "broken", "Claude"] {
        let (code, out, err) = bench.tenawa(&plain_setup(&["--default-agent", name]));
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        assert!(err.contains(&format!("`--default-agent {name}`")), "{err}");
        assert!(
            err.contains(
                "It knows: claude, codex, agy, opencode, cursor-agent, grok, devin, gemini, qwen, kiro, copilot, goose, amp, aider, cline, crush, droid, kilo, vibe, auggie, cn, pi, robo"
            ) && err.contains("Nothing was changed"),
            "{err}"
        );
        // Nothing was changed, and no program was reached.
        assert_eq!(tree(bench.root()), before, "{name}");
        assert_eq!(bench.calls(), Vec::<String>::new());
    }
    // A definition of the person's own is one tenawa knows.
    let (code, out, err) = bench.tenawa(&plain_setup(&["--default-agent", "robo"]));
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
}

/// The message of the error a tool answered with (`invalid_input`).
fn refusal(bench: &Bench, words: &[&str]) -> String {
    let (code, out, err) = bench.tenawa(words);
    assert_eq!(code, 1, "{out}{err}");
    let answer: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(answer["error"], "invalid_input", "{answer}");
    answer["message"].as_str().unwrap().to_string()
}

/// The `tenawa setup ...` command a message names (between backticks).
fn named_setup(message: &str) -> String {
    let named = message.split('`').find(|part| part.starts_with("tenawa setup "));
    named.unwrap_or_else(|| panic!("no `tenawa setup ...` in: {message}")).to_string()
}

#[test]
fn what_the_tools_say_when_no_start_mode_or_default_agent_is_chosen_is_a_way_that_exists() {
    // The service answers the tools; nothing is chosen yet. Each refusal
    // names a setup command, and that command, run as named, is accepted.
    // (No agent is started here: a call that got past both refusals would
    // start a real one. That setup stores what it is given is tested on
    // its own.)
    let bench = Bench::new();
    let _service = Service::start(&bench.space);
    let home = bench.home().display().to_string();
    let start = ["start_session", "--folder", home.as_str()];

    // No start mode: the refusal names the setup option that chooses one, and it works.
    let message = refusal(&bench, &start);
    let named = named_setup(&message);
    assert_eq!(named, "tenawa setup --start-mode ask|bypass", "{message}");
    assert!(
        message.contains("`start_mode` in the settings file") && message.contains("`bypass` in the call")
    );
    let chosen = named.replace("ask|bypass", "ask");
    let (code, out, err) = bench.tenawa(&plain_setup(&chosen.split(' ').skip(2).collect::<Vec<_>>()));
    assert_eq!((code, err.as_str()), (0, ""), "{out}");

    // No default agent: the same.
    let message = refusal(&bench, &start);
    let named = named_setup(&message);
    assert_eq!(named, "tenawa setup --default-agent <name>", "{message}");
    assert!(
        message.contains("`agent` in the call") && message.contains("`default_agent` in the settings file")
    );
    let chosen = named.replace("<name>", "codex");
    let (code, out, err) = bench.tenawa(&plain_setup(&chosen.split(' ').skip(2).collect::<Vec<_>>()));
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
}

/// Make the bench a computer that is joined to a main computer nobody
/// can reach.
fn join(bench: &Bench) {
    let dirs = tenawa_core::names::Dirs { config: bench.space.config_dir(), data: bench.space.data_dir() };
    let store = Store::open(&dirs).unwrap();
    store.save_join_key(&Secret::new("tnw_join_for_a_test")).unwrap();
    store
        .update_settings(|settings| {
            settings.role = Some(Role::Member);
            settings.host = Some("mb".to_string());
            settings.main_address = Some("https://127.0.0.1:1".to_string());
        })
        .unwrap();
}

#[test]
fn a_joined_computer_is_not_joined_again() {
    let bench = Bench::new().with_tailscale();
    join(&bench);
    // Setup without a role: it stays what it is, and is not joined a second time.
    let (code, out, err) = bench.tenawa(&["setup", "--capture", "off", "--engine-start", "self"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("member: already joined to https://127.0.0.1:1; it was not joined again"), "{out}");
    let settings = bench.settings();
    assert_eq!((settings.role, settings.outside), (Some(Role::Member), None));
    assert_eq!(settings.main_address.as_deref(), Some("https://127.0.0.1:1"));
    assert!(bench.space.data_dir().join("join-key").is_file());
}

#[test]
fn address_set_on_a_joined_computer_is_refused_with_what_to_do() {
    let bench = Bench::new().with_tailscale();
    join(&bench);
    let before = fs::read_to_string(bench.settings_file()).unwrap();
    let (code, out, err) = bench.tenawa(&["address", "set", "https://me.example"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("unsupported"), "{err}");
    assert!(err.contains("https://127.0.0.1:1") && err.contains("tenawa leave"), "{err}");
    assert_eq!(fs::read_to_string(bench.settings_file()).unwrap(), before);
    assert_eq!(bench.calls(), Vec::<String>::new());
}

#[test]
fn uninstall_on_a_joined_computer_leaves_the_main_computer_first() {
    let bench = Bench::new();
    join(&bench);
    assert_eq!(bench.tenawa(&["setup", "--capture", "off", "--engine-start", "self"]).0, 0);
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(out.contains("Left the main computer (it could not be told)"), "{out}");
    // What is left to do there is said exactly.
    assert!(err.contains("tenawa connections revoke <id>"), "{err}");
    let settings = bench.settings();
    assert_eq!((settings.role, settings.main_address), (None, None));
    assert!(!bench.space.data_dir().join("join-key").exists());
    // The key was never shown.
    assert!(!out.contains("tnw_join_for_a_test") && !err.contains("tnw_join_for_a_test"));
}

#[test]
fn tenawas_folders_are_not_deleted_from_under_a_running_service() {
    // A service somebody started by hand: no auto-start entry ran it, so nothing ends it.
    let bench = Bench::new();
    let mut service = Service::start(&bench.space);
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains(&format!("still running (pid {})", service.pid())), "{out}");
    assert!(err.contains("were not deleted: the service is still running"), "{err}");
    assert!(bench.space.config_dir().is_dir() && bench.space.data_dir().is_dir());

    service.stop();
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists());
}

#[test]
fn a_service_that_says_it_is_stopping_is_not_taken_for_gone_and_nothing_is_deleted() {
    // A stand-in that answers every request with the refusal of a service that is stopping.
    use std::io::{BufRead, Write};
    let bench = Bench::new();
    fs::create_dir_all(bench.space.data_dir()).unwrap();
    let listener =
        std::os::unix::net::UnixListener::bind(bench.space.data_dir().join("service.sock")).unwrap();
    let refusal = r#"{"ok":false,"error":{"error":"server_unreachable","message":"The tenawa service is stopping; this request was not run.","service":"stopping"}}"#;
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut line = String::new();
            let _ = std::io::BufReader::new(&stream).read_line(&mut line);
            let _ = writeln!(stream, "{refusal}");
        }
    });
    // The first thing a purge would delete: it takes the config folder first, and in it the
    // settings file. The socket is an item of the data folder that a purge deletes too.
    fs::create_dir_all(bench.space.config_dir()).unwrap();
    let settings = bench.space.config_dir().join("settings.toml");
    fs::write(&settings, "").unwrap();
    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("still running") && out.contains("stopping or starting over"), "{out}");
    assert!(err.contains("were not deleted: the service is still running"), "{err}");
    assert!(bench.space.config_dir().is_dir() && bench.space.data_dir().is_dir());
    assert!(settings.is_file(), "the first file a purge deletes is gone: the purge began");
    assert!(bench.space.data_dir().join("service.sock").exists(), "something in the data folder is gone");
}

/// A computer that was set up, whose stand-in service manager unloads the entry and leaves `booted-out` behind when it
/// did; and the service lock of its data folder, held by this process as a service that answers nothing holds it.
fn set_up_with_a_held_lock() -> (Bench, fs::File) {
    let bench = Bench::new();
    let words =
        ["setup", "--role", "main", "--capture", "off", "--address", "none", "--engine-start", "external"];
    assert_eq!(bench.tenawa(&words).0, 0);
    let loaded = format!("'{}/loaded-'\"${{2##*/}}\"", bench.root().display());
    let done = format!("/usr/bin/touch '{}/booted-out'", bench.root().display());
    bench.stand_in(
        "launchctl",
        &format!("case \"$1\" in\n  print) [ -f {loaded} ] || exit 113 ;;\n  bootout) /bin/rm -f {loaded}\n {done} ;;\nesac\n"),
    );
    bench.stand_in(
        "systemctl",
        &format!("case \"$*\" in\n  *is-active*) exit 3 ;;\n  *disable*) {done} ;;\nesac\n"),
    );
    let lock = fs::File::create(bench.space.data_dir().join("service.lock")).unwrap();
    lock.try_lock().unwrap();
    (bench, lock)
}

/// Run `uninstall --purge` while this process holds `lock`, which it lets go when the command has returned, or
/// `after` the stand-in service manager left the file `asked` behind, if the command has not returned by then: exit
/// code, output, error output, and whether the command returned while the lock was still held. A command that waits
/// longer than `after` (or for ever) gets the lock and shows it by what it then does. The time is counted from the
/// stand-in's file and not from the start of the program, so that a busy computer that is slow to start it takes
/// nothing from `after`.
fn purge_while_the_lock_is_held(
    bench: &Bench,
    lock: fs::File,
    asked: &Path,
    after: std::time::Duration,
) -> (i32, String, String, bool) {
    let (returned, waiting) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let holder = scope.spawn(move || {
            let tick = std::time::Duration::from_millis(20);
            while !asked.exists() {
                if waiting.recv_timeout(tick).is_ok() {
                    drop(lock);
                    return true;
                }
            }
            let in_time = waiting.recv_timeout(after).is_ok();
            drop(lock);
            in_time
        });
        let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
        returned.send(()).ok();
        (code, out, err, holder.join().unwrap())
    })
}

/// Every name in tenawa's two folders.
fn names_of_tenawa_folders(bench: &Bench) -> (BTreeSet<std::ffi::OsString>, BTreeSet<std::ffi::OsString>) {
    let of =
        |folder: PathBuf| fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    (of(bench.space.config_dir()), of(bench.space.data_dir()))
}

const SERVICE_LOCK_IS_HELD: &str = "tenawa: tenawa's folders were not deleted: a tenawa service holds the service lock of the data folder (it is running, or it is starting). Stop it and run `tenawa uninstall --purge` again.\n";

#[test]
fn a_held_service_lock_is_tried_once_where_this_run_unloads_nothing() {
    let bench = Bench::new();
    let words =
        ["setup", "--role", "main", "--capture", "off", "--address", "none", "--engine-start", "external"];
    assert_eq!(bench.tenawa(&words).0, 0);
    // An earlier run took the entry away: the next one has nothing to unload. From here on the stand-in says that
    // nothing is loaded, and leaves a file behind when it is asked.
    assert_eq!(bench.tenawa(&["uninstall"]).0, 0);
    let asked = bench.root().join("asked");
    let touch = format!("/usr/bin/touch '{}'", asked.display());
    bench.stand_in("launchctl", &format!("{touch}\ncase \"$1\" in\n  print) exit 113 ;;\nesac\n"));
    bench.stand_in("systemctl", &format!("{touch}\ncase \"$*\" in\n  *is-active*) exit 3 ;;\nesac\n"));
    let lock = fs::File::create(bench.space.data_dir().join("service.lock")).unwrap();
    lock.try_lock().unwrap();
    let before = names_of_tenawa_folders(&bench);

    // Between the manager being asked and the lock being tried the command has one question to a service that is not
    // there: eight seconds is far more than that takes on a busy computer, and less than the ten it would wait had it
    // stopped a service. One that waits gets the lock after eight, and deletes.
    let (code, out, err, returned_first) =
        purge_while_the_lock_is_held(&bench, lock, &asked, std::time::Duration::from_secs(8));
    assert!(out.contains("Auto-start entry: there was none."), "{out}");
    assert!(asked.exists(), "the stand-in was never asked: {out}");
    assert_eq!((code, err.as_str()), (1, SERVICE_LOCK_IS_HELD), "{out}");
    assert!(returned_first, "the command was still waiting when the lock was let go: {out}");
    assert_eq!(names_of_tenawa_folders(&bench), before, "{out}");
}

#[test]
fn a_service_lock_that_is_never_let_go_after_the_entry_was_unloaded_keeps_every_file() {
    let (bench, lock) = set_up_with_a_held_lock();
    let before = names_of_tenawa_folders(&bench);

    // Once the entry is unloaded the command waits its ten seconds and gives up; thirty leaves a busy computer twenty.
    // A wait with no end gets the lock after thirty and deletes.
    let booted_out = bench.root().join("booted-out");
    let (code, out, err, returned_first) =
        purge_while_the_lock_is_held(&bench, lock, &booted_out, std::time::Duration::from_secs(30));
    assert_eq!((code, err.as_str()), (1, SERVICE_LOCK_IS_HELD), "{out}");
    assert!(returned_first, "the command was still waiting when the lock was let go: {out}");
    assert!(bench.root().join("booted-out").exists(), "the entry was not unloaded: {out}");
    assert_eq!(names_of_tenawa_folders(&bench), before, "{out}");
}

#[test]
fn a_service_lock_that_is_let_go_a_while_after_the_entry_was_unloaded_does_not_stop_the_purge() {
    let (bench, lock) = set_up_with_a_held_lock();
    let booted_out = bench.root().join("booted-out");
    let (code, out, err) = std::thread::scope(|scope| {
        // The process of the service ends a while after its channel is gone: the command is a program of its own, with
        // no clock to hand it, so this is real time, well inside the ten seconds the command gives.
        scope.spawn(move || {
            let began = std::time::Instant::now();
            while !booted_out.exists() && began.elapsed() < std::time::Duration::from_secs(60) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
            drop(lock);
        });
        bench.tenawa(&["uninstall", "--purge"])
    });
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{out}");
}

#[test]
fn the_service_its_entry_ran_is_given_a_moment_to_end_before_the_folders_go() {
    let bench = Bench::new();
    let words =
        ["setup", "--role", "main", "--capture", "off", "--address", "none", "--engine-start", "external"];
    assert_eq!(bench.tenawa(&words).0, 0);
    let mut service = Service::start(&bench.space);
    // What unloading an entry does to the service it runs: the service is told to end, and
    // is gone a moment later, not at once.
    let end_it = format!("( /bin/sleep 0.5; /bin/kill -TERM {} ) >/dev/null 2>&1 &\n", service.pid());
    let loaded = format!("'{}/loaded-'\"${{2##*/}}\"", bench.root().display());
    bench.stand_in(
        "launchctl",
        &format!(
            "case \"$1\" in\n  print) [ -f {loaded} ] || exit 113 ;;\n  bootout) /bin/rm -f {loaded}\n{end_it} ;;\nesac\n"
        ),
    );
    bench.stand_in(
        "systemctl",
        &format!("case \"$*\" in\n  *is-active*) exit 3 ;;\n  *disable*)\n{end_it} ;;\nesac\n"),
    );

    let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!out.contains("still running"), "{out}");
    assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{out}");
    service.wait_ended();
}

// ---------------------------------------------------------------------------
// A Tailscale port 443 that others use: the three lines a person made by hand
// under `/tenawa` (each forwarding to tenawa's port with its own path repeated
// at the end of the target). Setup uses them when all three are there, and
// otherwise only says which lines are missing; the only command that ever
// reaches the stand-in Tailscale in these tests is the status question.

const SET_PATHS: [&str; 3] = [
    "/tenawa",
    "/.well-known/oauth-protected-resource/tenawa",
    "/.well-known/oauth-authorization-server/tenawa",
];

/// What the stand-in Tailscale says when the person's own site is on 443 under `/` and
/// `lines` (paths of the set) are there too, with the path repeated in their targets.
/// `funnel` is what `AllowFunnel` says of the host.
fn shared_status(lines: &[&str], funnel: bool) -> String {
    let mut handlers = serde_json::json!({ "/": { "Proxy": "http://127.0.0.1:3000" } });
    for path in lines {
        handlers[*path] = serde_json::json!({ "Proxy": format!("http://127.0.0.1:8362{path}") });
    }
    serde_json::json!({
        "TCP": { "443": { "HTTPS": true } },
        "Web": { "box.tail1234.ts.net:443": { "Handlers": handlers } },
        "AllowFunnel": { "box.tail1234.ts.net:443": funnel },
    })
    .to_string()
}

fn add_line(path: &str) -> String {
    format!("tailscale funnel --bg --set-path {path} http://127.0.0.1:8362{path}")
}

fn off_line(path: &str) -> String {
    format!("tailscale funnel --https=443 --set-path={path} off")
}

impl Bench {
    /// The stand-in Tailscale says `status` of what it serves, which is on already.
    fn serving(&self, status: &str) {
        fs::write(self.root().join("funnel.json"), status).unwrap();
        fs::write(self.root().join("funnel-on"), "").unwrap();
    }

    /// What the stand-in Tailscale was asked since the calls were last forgotten.
    fn tailscale_calls(&self) -> Vec<String> {
        self.calls().into_iter().filter(|call| call.starts_with("tailscale")).collect()
    }

    /// Whether Tailscale was asked what it serves, and nothing else.
    fn tailscale_was_only_asked_what_it_serves(&self) -> bool {
        let calls = self.tailscale_calls();
        !calls.is_empty() && calls.iter().all(|call| call == "tailscale funnel status --json")
    }
}

#[test]
fn the_three_hand_made_lines_are_used_for_the_address_and_stay_on_when_it_is_taken_away() {
    let bench = Bench::new().with_tailscale();
    bench.serving(&shared_status(&SET_PATHS, true));
    let status_file = bench.root().join("funnel.json");
    let served = fs::read(&status_file).unwrap();

    let (code, out, err) = bench.tenawa(&EVERY_OPTION);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let outside = bench.settings().outside.unwrap();
    assert_eq!(
        (outside.address.as_str(), outside.made_by),
        ("https://box.tail1234.ts.net/tenawa", AddressSource::Tailscale)
    );
    assert!(
        out.contains("- Outside address: https://box.tail1234.ts.net/tenawa (the three Tailscale Funnel lines under that path, each forwarding to tenawa, that setup has no record of turning on"),
        "{out}"
    );
    // No line was turned on: Tailscale was asked what it serves, once, and nothing else.
    assert_eq!(bench.tailscale_calls(), ["tailscale funnel status --json"]);
    // Not setup's: the record names no funnel.
    let record = fs::read_to_string(bench.space.data_dir().join("setup-made")).unwrap_or_default();
    assert!(!record.contains("funnel\t"), "{record}");

    // `--address none` takes the address out of the settings, leaves the three lines on, and
    // says how to turn all three off.
    bench.forget_calls();
    let (code, out, err) = bench.tenawa(&["setup", "--address", "none"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert_eq!(bench.settings().outside, None);
    for path in SET_PATHS {
        assert!(out.contains(&off_line(path)), "`{}` missing from:\n{out}", off_line(path));
    }
    assert!(bench.tailscale_was_only_asked_what_it_serves(), "{:?}", bench.tailscale_calls());
    assert_eq!(fs::read(&status_file).unwrap(), served);
    assert!(bench.root().join("funnel-on").exists());

    // `uninstall` leaves them on as well.
    assert_eq!(bench.tenawa(&["setup", "--address", "tailscale"]).0, 0);
    assert!(bench.settings().outside.is_some());
    bench.forget_calls();
    let (code, out, err) = bench.tenawa(&["uninstall"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    for path in SET_PATHS {
        assert!(out.contains(&off_line(path)), "`{}` missing from:\n{out}", off_line(path));
    }
    assert!(bench.tailscale_was_only_asked_what_it_serves(), "{:?}", bench.tailscale_calls());
    assert_eq!(fs::read(&status_file).unwrap(), served);
    assert!(bench.root().join("funnel-on").exists());
}

#[test]
fn without_all_three_lines_the_step_fails_as_for_a_busy_port_and_shows_the_lines_that_are_missing() {
    // None of the three, and two of the three: the same failed step either way (the exit code
    // is the one of a busy 443), the commands for what is missing and for nothing else.
    for present in [&[][..], &SET_PATHS[..2]] {
        let bench = Bench::new().with_tailscale();
        bench.serving(&shared_status(present, true));
        let status_file = bench.root().join("funnel.json");
        let served = fs::read(&status_file).unwrap();

        let (code, out, _) = bench.tenawa(&EVERY_OPTION);
        assert_eq!(code, 1, "{present:?}: {out}");
        assert!(
            out.contains("- Outside address: FAILED: Tailscale Funnel did not make the outside address: Tailscale already serves something else on port 443"),
            "{present:?}: {out}"
        );
        for path in SET_PATHS {
            assert_eq!(
                out.contains(&add_line(path)),
                !present.contains(&path),
                "{path} with {present:?}:\n{out}"
            );
        }
        assert!(
            out.contains("Then run `tenawa setup` again: it finds the three lines and writes the address https://box.tail1234.ts.net/tenawa"),
            "{out}"
        );
        // Setup ran none of them: Tailscale was only asked what it serves, and says the same.
        assert!(bench.tailscale_was_only_asked_what_it_serves(), "{:?}", bench.tailscale_calls());
        assert_eq!(fs::read(&status_file).unwrap(), served);
        assert_eq!(bench.settings().outside, None);

        // The person runs the commands (here: the status now holds all three); setup finds them.
        bench.serving(&shared_status(&SET_PATHS, true));
        bench.forget_calls();
        let (code, out, _) = bench.tenawa(&EVERY_OPTION);
        assert_eq!(code, 0, "{present:?}: {out}");
        assert_eq!(bench.settings().outside.unwrap().address, "https://box.tail1234.ts.net/tenawa");
        assert_eq!(bench.tailscale_calls(), ["tailscale funnel status --json"]);
    }
}

#[test]
fn where_443_is_not_open_to_the_internet_no_line_is_shown_and_the_warning_is_given() {
    let bench = Bench::new().with_tailscale();
    // Used inside the tailnet only: a line added would open everything on 443 to the internet.
    bench.serving(&shared_status(&[], false));
    let (code, out, _) = bench.tenawa(&EVERY_OPTION);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("- Outside address: FAILED: Tailscale Funnel did not make the outside address: Tailscale already serves something else on port 443"),
        "{out}"
    );
    assert!(!out.contains("--set-path") && !out.contains("funnel --bg"), "{out}");
    assert!(
        out.contains("not open to the internet") && out.contains("per host and port, not per path"),
        "{out}"
    );
    assert!(bench.tailscale_was_only_asked_what_it_serves(), "{:?}", bench.tailscale_calls());
    assert_eq!(bench.settings().outside, None);
    // The same in Korean.
    let mut korean = EVERY_OPTION.to_vec();
    *korean.last_mut().unwrap() = "ko";
    let (code, out, _) = bench.tenawa(&korean);
    assert_eq!(code, 1, "{out}");
    assert!(!out.contains("--set-path"), "{out}");
    assert!(out.contains("인터넷에 열려 있지 않습니다"), "{out}");
}

#[test]
fn the_lines_that_are_missing_are_shown_in_korean_too() {
    let bench = Bench::new().with_tailscale();
    bench.serving(&shared_status(&[], true));
    let mut korean = EVERY_OPTION.to_vec();
    *korean.last_mut().unwrap() = "ko";
    let (code, out, _) = bench.tenawa(&korean);
    assert_eq!(code, 1, "{out}");
    for path in SET_PATHS {
        assert!(out.contains(&add_line(path)), "{out}");
    }
    assert!(out.contains("그 뒤 `tenawa setup` 을 다시 실행하면 세 줄을 알아보고"), "{out}");
    assert!(bench.tailscale_was_only_asked_what_it_serves(), "{:?}", bench.tailscale_calls());
}

#[test]
fn a_stale_funnel_record_next_to_the_three_lines_is_dropped_and_nothing_is_turned_off() {
    // The record names a funnel that setup turned on earlier: the root (`443 /`), or a single plain
    // `/tenawa` line. It is gone from Tailscale now, and only the three lines stand there. They are
    // used; the record is dropped as for any funnel that was there before; nothing is turned off;
    // and the way off that is told afterwards is all three commands, not the one a kept record
    // would lead to.
    for record in ["funnel\t443\t/\n", "funnel\t443\t/tenawa\n"] {
        let bench = Bench::new().with_tailscale();
        bench.serving(&shared_status(&SET_PATHS, true));
        let status_file = bench.root().join("funnel.json");
        let served = fs::read(&status_file).unwrap();
        let record_file = bench.space.data_dir().join("setup-made");
        fs::write(&record_file, record).unwrap();

        let (code, out, err) = bench.tenawa(&EVERY_OPTION);
        assert_eq!((code, err.as_str()), (0, ""), "{record:?}: {out}");
        // A funnel that forwards elsewhere stands where the record says setup turned one on, and
        // the record carried no port: it is left on, the person is told what is on, no failure.
        assert_eq!(
            out.contains("tenawa's record of a funnel there carried no port"),
            record == "funnel\t443\t/\n",
            "{record:?}: {out}"
        );
        assert_eq!(bench.settings().outside.unwrap().address, "https://box.tail1234.ts.net/tenawa");
        let kept = fs::read_to_string(&record_file).unwrap_or_default();
        assert!(!kept.contains("funnel\t"), "{record:?}: {kept}");
        assert_eq!(bench.tailscale_calls(), ["tailscale funnel status --json"], "{record:?}");

        bench.forget_calls();
        let (code, out, err) = bench.tenawa(&["setup", "--address", "none"]);
        assert_eq!((code, err.as_str()), (0, ""), "{record:?}: {out}");
        assert_eq!(bench.settings().outside, None);
        for path in SET_PATHS {
            assert!(out.contains(&off_line(path)), "{record:?}: `{}` missing from:\n{out}", off_line(path));
        }
        assert!(bench.tailscale_was_only_asked_what_it_serves(), "{record:?}: {:?}", bench.tailscale_calls());
        assert_eq!(fs::read(&status_file).unwrap(), served);
        assert!(bench.root().join("funnel-on").exists());
    }
}

// ---- an outside address that may hold a secret is not printed ---------------------------------

/// An outside address in the settings that is not a plain address: a user
/// part and a query, which can carry a secret (the words are fake). In the
/// language named.
fn bench_with_an_unusable_address(language: &str) -> Bench {
    let bench = Bench::new();
    common::write_settings(
        &bench.space,
        &format!(
            "language = \"{language}\"\nrole = \"main\"\n\n[outside]\naddress = \"https://user:fake-pass-word@box.example/mcp?key=fake-key-word\"\nmade_by = \"manual\"\n"
        ),
    );
    bench
}

/// What a command printed has not a word of that address and says that it
/// is not shown, in the language of the settings.
fn says_the_address_is_not_shown(said: &str, language: &str) {
    assert!(!said.contains("fake-") && !said.contains("box.example"), "{said}");
    let sentence = match language {
        "ko" => "쓸 수 없음 (설정에 적힌 주소가 평범한 `https://` 주소가 아니어서 보여 주지 않습니다)",
        _ => "not usable (the address in the settings is not a plain `https://` address, so it is not shown)",
    };
    assert!(said.contains(sentence), "{said}");
}

#[test]
fn setup_that_keeps_an_address_that_is_not_plain_does_not_print_it() {
    for language in ["en", "ko"] {
        let bench = bench_with_an_unusable_address(language);
        let (code, out, err) = bench.tenawa(&["setup", "--capture", "off", "--engine-start", "external"]);
        assert_eq!(code, 0, "{out}{err}");
        says_the_address_is_not_shown(&format!("{out}{err}"), language);
        assert!(out.contains(if language == "ko" { "전과 같습니다" } else { ", as before." }), "{out}");
    }
}

#[test]
fn setup_that_cannot_make_an_address_does_not_print_the_one_that_stays_if_it_is_not_plain() {
    for language in ["en", "ko"] {
        let bench = bench_with_an_unusable_address(language);
        // (No Tailscale on the scratch PATH: nothing can be made, and the address stays.)
        let (code, out, err) = bench.tenawa(&[
            "setup",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--address",
            "tailscale",
        ]);
        assert_eq!(code, 1, "{out}{err}");
        says_the_address_is_not_shown(&format!("{out}{err}"), language);
        assert!(out.contains(if language == "ko" { "그대로입니다" } else { "as it was" }), "{out}");
    }
}

#[test]
fn setup_that_takes_an_address_out_of_the_settings_does_not_print_it_if_it_is_not_plain() {
    for language in ["en", "ko"] {
        let bench = bench_with_an_unusable_address(language);
        let (code, out, err) =
            bench.tenawa(&["setup", "--capture", "off", "--engine-start", "external", "--address", "none"]);
        assert_eq!(code, 0, "{out}{err}");
        says_the_address_is_not_shown(&format!("{out}{err}"), language);
        assert!(
            out.contains(if language == "ko" {
                "설정에서 뺐습니다"
            } else {
                "was taken out of the settings"
            }),
            "{out}"
        );
        assert_eq!(bench.settings().outside, None);
    }
}

#[test]
fn uninstall_that_takes_an_address_out_of_the_settings_does_not_print_it_if_it_is_not_plain() {
    for language in ["en", "ko"] {
        let bench = bench_with_an_unusable_address(language);
        let (code, out, err) = bench.tenawa(&["uninstall"]);
        assert_eq!(code, 0, "{out}{err}");
        says_the_address_is_not_shown(&format!("{out}{err}"), language);
        assert!(
            out.contains(if language == "ko" {
                "설정에서 뺐습니다"
            } else {
                "taken out of the settings"
            }),
            "{out}"
        );
    }
}

// ---- the main computer's address of the settings, and what a tunnel reports ---------------------

/// A computer that is joined to a main computer whose address in the settings
/// is not a plain one (a hand-edited file: a user part and a query, which can
/// carry a secret; the words are fake). In the language named.
fn bench_joined_to_an_unusable_address(language: &str) -> Bench {
    let bench = Bench::new();
    common::write_settings(
        &bench.space,
        &format!(
            "language = \"{language}\"\nrole = \"member\"\nhost = \"box\"\nmain_address = \"https://user:fake-pass-word@main.example/?key=fake-key-word\"\n"
        ),
    );
    bench
}

fn names_no_secret(said: &str) {
    assert!(!said.contains("fake-") && !said.contains("main.example"), "{said}");
}

#[test]
fn join_on_a_joined_computer_does_not_print_a_main_address_that_is_not_plain() {
    for language in ["en", "ko"] {
        let bench = bench_joined_to_an_unusable_address(language);
        let (code, out, err) = bench.tenawa(&["join", "https://other.example"]);
        assert_ne!(code, 0, "{out}{err}");
        names_no_secret(&format!("{out}{err}"));
        assert!(err.contains("already") || err.contains("a main computer"), "{err}");
    }
}

#[test]
fn setup_for_a_main_computer_on_a_joined_computer_does_not_print_a_main_address_that_is_not_plain() {
    for language in ["en", "ko"] {
        let bench = bench_joined_to_an_unusable_address(language);
        let (code, out, err) =
            bench.tenawa(&["setup", "--role", "main", "--capture", "off", "--engine-start", "external"]);
        assert_eq!(code, 1, "{out}{err}");
        names_no_secret(&format!("{out}{err}"));
        assert!(
            err.contains(if language == "ko" {
                "대표 컴퓨터에 합류해 있습니다"
            } else {
                "joined to a main computer."
            }),
            "{err}"
        );
    }
}

#[test]
fn setup_for_a_member_that_is_joined_does_not_print_a_main_address_that_is_not_plain() {
    for language in ["en", "ko"] {
        let bench = bench_joined_to_an_unusable_address(language);
        let (code, out, err) = bench.tenawa(&[
            "setup",
            "--role",
            "member",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--start-mode",
            "ask",
        ]);
        assert_eq!(code, 0, "{out}{err}");
        names_no_secret(&format!("{out}{err}"));
        assert!(
            out.contains(if language == "ko" {
                "이미 대표 컴퓨터에 합류해"
            } else {
                "already joined to a main computer"
            }),
            "{out}"
        );
    }
}

#[test]
fn a_host_name_taken_from_a_tunnel_address_that_is_not_plain_is_not_named_in_a_refusal() {
    for language in ["en", "ko"] {
        let bench = Bench::new();
        bench.stand_in("cloudflared", "exit 0\n");
        common::write_settings(
            &bench.space,
            &format!(
                "language = \"{language}\"\nrole = \"main\"\n\n[outside]\naddress = \"https://user:fake-pass-word@box.example/?key=fake-key-word\"\nmade_by = \"cloudflare\"\n"
            ),
        );
        let (code, out, err) = bench.tenawa(&[
            "setup",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--start-mode",
            "ask",
            "--address",
            "cloudflare",
        ]);
        assert_ne!(code, 0, "{out}{err}");
        names_no_secret(&format!("{out}{err}"));
    }
}

/// A copy of the program in a folder named like the one a package manager makes
/// (`<home>/lib/node_modules/tenawa-x/bin/tenawa`), and the same under a folder whose name only
/// holds the word: a hard link where the file system lets one, else a copy.
fn program_in(bench: &Bench, folder: &str) -> PathBuf {
    let program = bench.home().join(folder).join("bin").join("tenawa");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    if fs::hard_link(TENAWA, &program).is_err() {
        fs::copy(TENAWA, &program).unwrap();
    }
    program
}

#[test]
fn the_order_to_take_tenawa_away_in_is_said_by_setup_and_uninstall_for_a_program_in_a_package_folder_only() {
    let setup_en =
        ["setup", "--role", "main", "--capture", "off", "--address", "none", "--engine-start", "external"];
    let setup_ko = [
        "setup",
        "--role",
        "main",
        "--capture",
        "off",
        "--address",
        "none",
        "--engine-start",
        "external",
        "--language",
        "ko",
    ];
    let setup_line = |ko: bool| {
        if ko {
            "나중에 tenawa 를 지울 때는 `tenawa uninstall` 을 먼저 실행하고, 그다음에 프로그램을 설치한 패키지 관리자로 프로그램을 지우세요 (npm 이면 `npm uninstall -g tenawa`). 프로그램이 `node_modules` 폴더 안에 있고, 패키지 관리자는 설치한 것을 그 폴더에 둡니다."
        } else {
            "To take tenawa away later, run `tenawa uninstall` first, and only then remove the program with the package manager that installed it (with npm: `npm uninstall -g tenawa`): the program is inside a `node_modules` folder, where a package manager puts what it installs."
        }
    };
    let uninstall_line = |ko: bool| {
        if ko {
            " 프로그램이 `node_modules` 폴더 안에 있고, 패키지 관리자는 설치한 것을 그 폴더에 둡니다. 이제 프로그램을 설치한 패키지 관리자로 지우세요 (npm 이면 `npm uninstall -g tenawa`)."
        } else {
            " The program is inside a `node_modules` folder, where a package manager puts what it installs: now remove it with the package manager that installed it (with npm: `npm uninstall -g tenawa`)."
        }
    };
    for ko in [false, true] {
        let bench = Bench::new();
        let words: &[&str] = if ko { &setup_ko } else { &setup_en };
        // A program somewhere ordinary, and one whose folder only has the word in its name: no line.
        for folder in ["lib/mynode_modules/tenawa-x", "bin-node_modules"] {
            let program = program_in(&bench, folder);
            let (code, out, err) = bench.program_with(&program, words, &[]);
            assert_eq!(code, 0, "{out}{err}");
            assert!(!out.contains(setup_line(ko)), "{out}");
            let (_, out, err) = bench.program_with(&program, &["uninstall"], &[]);
            assert!(out.contains(if ko { "남는 것:" } else { "What stays:" }), "{out}{err}");
            assert!(!out.contains(uninstall_line(ko)), "{out}");
        }
        // A program inside a `node_modules` folder: setup says it as its closing line before `Next:`,
        // and uninstall as the end of what stays.
        let program = program_in(&bench, "lib/node_modules/tenawa-x");
        let (code, out, err) = bench.program_with(&program, words, &[]);
        assert_eq!(code, 0, "{out}{err}");
        let line = setup_line(ko);
        let at = out.find(line).unwrap_or_else(|| panic!("{out}"));
        assert!(out[..at].ends_with('\n') && out[at + line.len()..].starts_with('\n'), "{out}");
        assert!(out[at + line.len()..].contains(if ko { "다음:" } else { "Next:" }), "{out}");
        let (code, out, err) = bench.program_with(&program, &["uninstall"], &[]);
        assert_eq!(code, 0, "{out}{err}");
        let stays =
            out.lines().find(|line| line.starts_with(if ko { "남는 것:" } else { "What stays:" })).unwrap();
        assert!(stays.ends_with(uninstall_line(ko)), "{stays}");
    }
}

#[test]
fn doctor_says_when_the_registration_setup_made_names_a_program_that_is_not_there_and_otherwise_nothing() {
    for ko in [false, true] {
        let bench = Bench::new();
        let mut words = vec![
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--address",
            "none",
            "--engine-start",
            "external",
        ];
        if ko {
            words.extend(["--language", "ko"]);
        }
        assert_eq!(bench.tenawa(&words).0, 0);
        let mark = if ko { "✘ 등록" } else { "✘ Registration" };
        let registration = |out: &str| out.lines().filter(|line| line.trim_start().starts_with(mark)).count();
        // The program the registration names is there: nothing is said.
        let (_, out, _) = bench.tenawa(&["doctor"]);
        assert_eq!(registration(&out), 0, "{out}");
        let (_, json, _) = bench.tenawa(&["doctor", "--json"]);
        assert!(!json.contains("\"registration\""), "{json}");

        // The file names a program that is not there.
        let original = fs::read_to_string(bench.entry()).unwrap();
        assert!(original.contains(TENAWA), "{original}");
        let gone = bench.home().join("gone").join("tenawa");
        fs::write(bench.entry(), original.replace(TENAWA, &gone.display().to_string())).unwrap();
        let (code, out, _) = bench.tenawa(&["doctor"]);
        assert_eq!(code, 1, "{out}");
        let shown = "~/gone/tenawa";
        let (said, fix) = if ko {
            (
                format!("서비스 등록이 없는 프로그램을 가리킵니다 ({shown})"),
                "고치는 법: `tenawa setup` 을 다시 실행하세요. 그 명령을 실행하는 프로그램으로 서비스 등록이 다시 만들어집니다.",
            )
        } else {
            (
                format!("the service's registration names a program that is not there ({shown})"),
                "How to fix: Run `tenawa setup` again: it registers the service again with the program that runs it.",
            )
        };
        assert_eq!(registration(&out), 1, "{out}");
        assert!(out.contains(&said) && out.contains(fix), "{out}");
        let (_, json, _) = bench.tenawa(&["doctor", "--json"]);
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        let check =
            json["checks"].as_array().unwrap().iter().find(|check| check["check"] == "registration").unwrap();
        assert_eq!((check["state"].as_str(), check["text"].as_str()), (Some("fix"), Some(said.as_str())));
        assert!(check["fix"].as_str().is_some_and(|text| fix.ends_with(text)), "{check}");
        // Asking wrote nothing.
        assert_eq!(
            fs::read_to_string(bench.entry()).unwrap(),
            original.replace(TENAWA, &gone.display().to_string())
        );

        // Silent where the code cannot be sure, or where nothing says that setup registered it.
        let changed = original.replace(TENAWA, &gone.display().to_string()).replace("serve", "run");
        fs::write(bench.entry(), changed).unwrap();
        let (_, out, _) = bench.tenawa(&["doctor"]);
        assert_eq!(registration(&out), 0, "{out}");
        fs::write(bench.entry(), original.replace(TENAWA, &gone.display().to_string())).unwrap();
        let record = bench.space.data_dir().join("setup-made");
        let kept = fs::read_to_string(&record).unwrap();
        fs::write(&record, kept.replace("loaded\tservice\n", "")).unwrap();
        let (_, out, _) = bench.tenawa(&["doctor"]);
        assert_eq!(registration(&out), 0, "{out}");
        fs::write(&record, &kept).unwrap();
        fs::remove_file(bench.entry()).unwrap();
        let (_, out, _) = bench.tenawa(&["doctor"]);
        assert_eq!(registration(&out), 0, "{out}");
    }
}

/// Tailscale is gone, or signed out: `uninstall` cannot finish and says the way out, and with the
/// `funnel` lines of the setup record deleted by hand, `uninstall` and `--purge` finish and take
/// away what setup made.
#[test]
fn with_the_funnel_lines_deleted_by_hand_uninstall_and_purge_finish() {
    for (language, removed, way) in
        [("en", true, "If you removed Tailscale"), ("ko", false, "다시는 쓰지 않는다면")]
    {
        let bench = Bench::new().with_tailscale();
        let record_file = bench.space.data_dir().join("setup-made");
        let record = || fs::read_to_string(&record_file).unwrap_or_default();
        let (code, out, err) = bench.tenawa(&[
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--address",
            "tailscale",
            "--language",
            language,
        ]);
        assert_eq!(code, 0, "{out}{err}");
        let other: Vec<String> =
            record().lines().filter(|line| !line.starts_with("funnel")).map(str::to_string).collect();
        assert!(
            record().lines().any(|line| line.starts_with("funnel\t")) && !other.is_empty(),
            "{}",
            record()
        );

        if removed {
            fs::remove_file(bench.root().join("stand-ins/tailscale")).unwrap();
        } else {
            bench.stand_in(
                "tailscale",
                "case \"$*\" in\n  'status --json') echo '{\"BackendState\":\"NeedsLogin\"}' ;;\n  'funnel status --json') echo '{}' ;;\n  *) exit 64 ;;\nesac\n",
            );
        }
        for words in [&["uninstall"][..], &["uninstall", "--purge"]] {
            let (code, out, err) = bench.tenawa(words);
            assert_eq!(code, 1, "{words:?}: {out}{err}");
            let said = format!("{out}{err}");
            assert!(said.contains(way) && said.contains(&record_file.display().to_string()), "{said}");
            assert!(record().lines().any(|line| line.starts_with("funnel\t")), "{}", record());
        }

        let kept: String = record()
            .lines()
            .filter(|line| !line.starts_with("funnel"))
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(&record_file, kept).unwrap();
        let (code, out, err) = bench.tenawa(&["uninstall"]);
        assert_eq!(code, 0, "{out}{err}");
        assert!(!bench.entry().exists(), "{out}");
        // With the lines gone, all that is known is that nothing records it.
        let said = format!("{out}{err}");
        let (known, claim) = match language {
            "en" => ("Setup has no record of turning this tunnel on", "before setup"),
            _ => ("켠 것으로 기록돼 있지 않아", "전부터"),
        };
        assert!(said.contains(known) && !said.contains(claim), "{said}");
        let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
        assert_eq!(code, 0, "{out}{err}");
        assert!(!bench.space.config_dir().exists() && !bench.space.data_dir().exists(), "{out}");
    }
}

/// The record as an editor may save it: a byte order mark and CRLF line ends, here with the
/// funnel's lines at the top. `uninstall` and `--purge` say and do what they do with the file
/// as setup wrote it.
#[test]
fn a_record_saved_with_a_byte_order_mark_is_uninstalled_and_purged_like_the_untouched_one() {
    let run = |edited: bool| {
        let bench = Bench::new().with_tailscale();
        let (code, out, err) = bench.tenawa(&[
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--address",
            "tailscale",
            "--language",
            "en",
        ]);
        assert_eq!(code, 0, "{out}{err}");
        let record_file = bench.space.data_dir().join("setup-made");
        let record = fs::read_to_string(&record_file).unwrap();
        let (funnel, other): (Vec<&str>, Vec<&str>) =
            record.lines().partition(|line| line.starts_with("funnel"));
        assert!(!funnel.is_empty() && !other.is_empty(), "{record}");
        let (mark, end) = if edited { ("\u{feff}", "\r\n") } else { ("", "\n") };
        let lines: String = funnel.iter().chain(&other).map(|line| format!("{line}{end}")).collect();
        fs::write(&record_file, format!("{mark}{lines}")).unwrap();

        let said: Vec<(i32, String)> = [&["uninstall"][..], &["uninstall", "--purge"]]
            .iter()
            .map(|words| {
                let (code, out, err) = bench.tenawa(words);
                (code, format!("{out}{err}").replace(&bench.root().display().to_string(), "<root>"))
            })
            .collect();
        let left = [
            bench.root().join("funnel-on").exists(),
            bench.entry().exists(),
            bench.space.config_dir().exists(),
            bench.space.data_dir().exists(),
        ];
        (said, left)
    };
    let untouched = run(false);
    assert!(untouched.0.iter().all(|(code, _)| *code == 0), "{untouched:?}");
    assert_eq!(untouched.1, [false; 4], "{untouched:?}");
    assert_eq!(run(true), untouched);
}

/// A person may edit the record. A line of it that cannot be understood is not passed over:
/// `setup`, `uninstall` and `--purge` say which file and which line, print nothing of the line,
/// and change and forget nothing.
#[test]
fn a_line_of_the_record_that_cannot_be_understood_stops_setup_uninstall_and_purge() {
    for (language, line_2, way) in
        [("en", "line 2 of it", "Put line 2 right"), ("ko", "2번째 줄", "2번째 줄을 바로잡")]
    {
        let bench = Bench::new().with_tailscale();
        let setup = [
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--address",
            "tailscale",
            "--language",
            language,
        ];
        let (code, out, err) = bench.tenawa(&setup);
        assert_eq!(code, 0, "{out}{err}");
        let record_file = bench.space.data_dir().join("setup-made");
        // The funnel's line has lost its tabs and comes second; its path stands for an address.
        let record = fs::read_to_string(&record_file).unwrap();
        let mut lines: Vec<&str> = record.lines().filter(|line| !line.starts_with("funnel")).collect();
        lines.insert(1, "funnel 443 /secret-word");
        let edited = format!("{}\n", lines.join("\n"));
        fs::write(&record_file, &edited).unwrap();

        for words in [&setup[..], &["uninstall"], &["uninstall", "--purge"]] {
            let (code, out, err) = bench.tenawa(words);
            assert_eq!(code, 1, "{words:?}: {out}{err}");
            let said = format!("{out}{err}");
            // ... which lines only remember something and may go, and what a right line looks like.
            let (tab, may_go) = match language {
                "en" => ("<TAB>", "may simply be deleted"),
                _ => ("<탭>", "그냥 지워도 됩니다"),
            };
            let example = format!("`funnel{tab}443{tab}/`");
            for part in [
                line_2,
                way,
                "setup-made",
                may_go,
                &example,
                "`engine-start`",
                "`address`",
                "`linger`",
                "`engine-placed`",
            ] {
                assert!(said.contains(part), "{words:?} lacks {part}: {said}");
            }
            // Of those three tenawa claims only that it switches nothing off for them; the `linger` line
            // stands for something that is on, and what goes with it is said.
            let (true_of_all, of_linger, claim) = match language {
                "en" => (
                    "tenawa switches nothing off on account of a line that begins with",
                    "without the `linger` line, `uninstall` no longer reminds you that lingering stays on",
                    "hangs on it",
                ),
                _ => (
                    "줄 때문에 tenawa 가 끄는 것은 없으니",
                    "lingering 이 켜진 채 남는다고 더는 알려 주지 않습니다",
                    "달려 있지",
                ),
            };
            assert!(
                said.contains(true_of_all) && said.contains(of_linger) && !said.contains(claim),
                "{said}"
            );
            // ... and the new word stands among them (it is in the sentence about its loss as well).
            let listed = match language {
                "en" => "`linger` or `engine-placed`, so such a line may simply be deleted",
                _ => "`linger`, `engine-placed` 로 시작하는 줄",
            };
            assert!(said.contains(listed), "{said}");
            let of_placed = match language {
                "en" => {
                    "without the `engine-placed` line, `uninstall` no longer says that setup put the engine there"
                }
                _ => "`uninstall` 이 준비 명령이 엔진을 놓았다고 더는 알려 주지 않습니다",
            };
            assert!(said.contains(of_placed), "{said}");
            assert!(!said.contains("secret-word"), "{said}");
            assert_eq!(fs::read_to_string(&record_file).unwrap(), edited, "{words:?}");
            assert!(bench.root().join("funnel-on").exists() && bench.entry().exists(), "{words:?}: {said}");
        }
    }
}

/// A whole install with the stand-in build, then `uninstall`: it names what setup put there, and says
/// nothing of it once the program is another.
#[test]
fn uninstall_names_what_setup_put_there_until_the_engine_is_another() {
    for (language, words, others) in [
        ("en", "tenawa setup put the engine on this computer", "delete these only when you know of none"),
        ("ko", "tenawa 준비 명령이 이 컴퓨터에 엔진을 놓았습니다", "쓰는 것이 없다고 알 때만 지우세요"),
    ] {
        let bench = Bench::new();
        fs::remove_file(bench.bin().join("hc")).unwrap();
        install_programs(&bench);
        let engine = format!(
            "#!/bin/sh\necho \"installed-hc $*\" >> '{}'\nif [ \"$1\" = --hc-install-bundle ]; then exec /bin/cp \"$2\" \"$3\"; fi\necho 'hc 0.1.21'\n",
            bench.log().display()
        );
        let releases = release_folder(&bench, &engine, false);
        let setup = plain_setup(&["--language", language]);
        let (code, out, err) = bench.tenawa_with(&setup, &[("HERDR_RELEASES_URL", &releases)]);
        assert_eq!(code, 0, "{out}{err}");

        let (code, out, err) = bench.tenawa(&["uninstall"]);
        assert_eq!(code, 0, "{out}{err}");
        for part in [words, others, "~/.local/bin/herdr-core", "~/.local/bin/hc"] {
            assert!(out.contains(part), "{part}: {out}");
        }

        // The folders are not among the things to delete: only "if empty then", the inner one first.
        let folders = if language == "en" {
            "and these folders, if they are empty then: ~/.local/bin, ~/.local."
        } else {
            "그리고 그 뒤에 비어 있으면 이 폴더: ~/.local/bin, ~/.local."
        };
        assert!(out.contains(folders), "{out}");
        assert!(!out.lines().any(|line| line == "  ~/.local/bin" || line == "  ~/.local"), "{out}");
        // With the Herdr app on the computer, it is named as something that may use the engine. (One of
        // this computer's own `/Applications` is seen too, so nothing is claimed of a run without ours.)
        let app = if cfg!(target_os = "macos") {
            let app = bench.home().join("Applications/Herdr.app");
            fs::create_dir_all(&app).unwrap();
            app
        } else {
            let entry = bench.home().join(".local/share/applications/herdr.desktop");
            fs::create_dir_all(entry.parent().unwrap()).unwrap();
            fs::write(&entry, "").unwrap();
            entry
        };
        let (code, out, err) = bench.tenawa(&["uninstall"]);
        assert_eq!(code, 0, "{out}{err}");
        let shown = app.file_name().unwrap().to_str().unwrap();
        assert!(out.contains(shown) && (out.contains("Herdr app") || out.contains("Herdr 앱")), "{out}");

        // Another program's engine stands there now.
        let program = bench.home().join(".local/bin/herdr-core");
        tenawa_testkit::write_program(&program, "#!/bin/sh\necho 'hc 9.9.9'\n").unwrap();
        let (code, out, err) = bench.tenawa(&["uninstall", "--purge"]);
        assert_eq!(code, 0, "{out}{err}");
        assert!(!out.contains(words) && !out.contains(".local/bin/h"), "{out}");
    }
}
