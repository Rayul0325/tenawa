#![cfg(unix)]
//! The ways to install, run for real against scratch folders: the packing
//! scripts the release workflow uses, the install script, the Homebrew formula
//! command and the npm packages.
//!
//! Nothing here reaches the network, a registry or the home folder of the
//! person running the tests: archives are served from `127.0.0.1` on a port
//! the system picks (or from a `file://` folder), and every script runs with a
//! clean environment whose `HOME` and `TMPDIR` are scratch folders.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::Value;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

// The lists of what is published and what is left out of the public tree are the program's own.
#[path = "../src/public.rs"]
#[allow(dead_code)]
mod public;

/// The builds for macOS and Linux. The install script, the Homebrew formula
/// and the release workflow know exactly these.
const TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "aarch64-unknown-linux-musl",
    "x86_64-unknown-linux-musl",
];

/// The build for Windows. It goes to npm alone.
const WINDOWS_TARGET: &str = "x86_64-pc-windows-msvc";

/// The builds the npm packages are made of: `TARGETS`, then Windows.
const NPM_TARGETS: [&str; 5] = [TARGETS[0], TARGETS[1], TARGETS[2], TARGETS[3], WINDOWS_TARGET];

/// The workspace version: the one the built program reports.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A stand-in for a build this computer cannot run: says what tenawa says.
const FAKE_PROGRAM: &str = "#!/bin/sh\necho \"tenawa 0.0.0-fake\"\n";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn archive(target: &str) -> String {
    format!("tenawa-{target}.tar.gz")
}

/// The name the program has inside the archive of a build.
fn program_name(target: &str) -> &'static str {
    if target == WINDOWS_TARGET { "tenawa.exe" } else { "tenawa" }
}

/// The build for the computer running the tests.
fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        other => panic!("tenawa has no build for {other:?}"),
    }
}

fn find_program(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|folder| folder.join(name)).find(|candidate| candidate.is_file())
}

/// The optional program `name`, or a visible line saying the check is skipped.
fn optional_program(name: &str) -> Option<PathBuf> {
    let found = find_program(name);
    if found.is_none() {
        let _ = writeln!(std::io::stderr(), "SKIPPED: {name} is not installed");
    }
    found
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The `tenawa` program this test run built. `cargo test --workspace` (what
/// `just check` runs) builds it before any test starts, into the folder where
/// cargo puts the programs of the workspace: next to `xtask`. No second cargo
/// is started for it: a cargo started from inside a test sees a different
/// environment and would rebuild half the workspace, every run.
fn program() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let built = Path::new(env!("CARGO_BIN_EXE_xtask")).with_file_name("tenawa");
        assert!(
            built.is_file(),
            "{} is not built. Run `just dist-test` or `cargo test --workspace`, which build it first.",
            built.display()
        );
        built
    })
}

/// A scratch folder inside cargo's own temporary folder, deleted when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let name = format!("dist-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&folder);
        for inside in ["home", "tmp", "cwd", "fakebin"] {
            fs::create_dir_all(folder.join(inside)).unwrap();
        }
        Scratch(folder)
    }

    fn path(&self, inside: &str) -> PathBuf {
        self.0.join(inside)
    }

    /// A command with a clean environment: scratch home, scratch temporary
    /// folder, and only the system folders (after `fakebin`) on `PATH`.
    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.path("fakebin").display()))
            .env("HOME", self.path("home"))
            .env("TMPDIR", self.path("tmp"))
            .current_dir(self.path("cwd"))
            .stdin(Stdio::null());
        command
    }

    /// Runs a script of `dist/` with `sh`.
    fn script(&self, name: &str, args: &[&str]) -> Output {
        self.command("/bin/sh").arg(root().join("dist").join(name)).args(args).output().unwrap()
    }

    /// Packs `program` as the build `target` into `<scratch>/<into>`, through
    /// the script the release workflow uses.
    fn pack(&self, target: &str, program: &Path, into: &str) -> Output {
        let out = self.path(into);
        self.script("pack.sh", &[target, program.to_str().unwrap(), out.to_str().unwrap()])
    }

    /// Writes an executable file and returns its path.
    fn executable(&self, inside: &str, content: &str) -> PathBuf {
        let path = self.path(inside);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        tenawa_testkit::write_program(&path, content).unwrap();
        path
    }

    /// Makes `uname` say this computer is something else.
    fn pretend_to_be(&self, system: &str, processor: &str) {
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in\n  -s) echo '{system}' ;;\n  -m) echo '{processor}' ;;\n  *) exit 1 ;;\nesac\n"
        );
        self.executable("fakebin/uname", &script);
    }

    /// A release folder laid out like the releases address: the real program
    /// packed for this computer, under `download/v<VERSION>/` and
    /// `latest/download/`.
    fn release(&self) -> PathBuf {
        let (name, serve) = (archive(host_target()), self.path("serve"));
        for folder in [format!("download/v{VERSION}"), "latest/download".to_string()] {
            fs::create_dir_all(serve.join(&folder)).unwrap();
            for file in [name.clone(), format!("{name}.sha256")] {
                fs::copy(packed_program().join(&file), serve.join(&folder).join(&file)).unwrap();
            }
        }
        serve
    }

    /// Runs the install script with `shell`.
    fn install(&self, shell: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.command(shell)
            .arg(root().join("dist/install.sh"))
            .args(args)
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    /// Nothing is left behind in the scratch temporary folder or next to the
    /// installed program.
    fn assert_no_leftovers(&self, install_dir: &Path) {
        assert_eq!(fs::read_dir(self.path("tmp")).unwrap().count(), 0, "the temporary folder is empty again");
        if install_dir.exists() {
            for entry in fs::read_dir(install_dir).unwrap() {
                let name = entry.unwrap().file_name();
                assert_eq!(name, "tenawa", "only the program is in the install folder");
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The real program packed once for this computer; every test copies from it.
fn packed_program() -> &'static Path {
    static PACKED: OnceLock<PathBuf> = OnceLock::new();
    PACKED.get_or_init(|| {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dist-packed");
        let _ = fs::remove_dir_all(&folder);
        let scratch = Scratch::new();
        let output = scratch.pack(host_target(), program(), "out");
        assert!(output.status.success(), "{}", text(&output.stderr));
        fs::rename(scratch.path("out"), &folder).unwrap();
        folder
    })
}

/// A small file server on `127.0.0.1`, on a port the system picks, that
/// remembers what was asked for.
struct Server {
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start(folder: PathBuf) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    head.push(byte[0]);
                }
                let path = text(&head).split_whitespace().nth(1).unwrap_or("/").to_string();
                seen.lock().unwrap().push(path.clone());
                let file = folder.join(path.trim_start_matches('/'));
                let response = match fs::read(&file) {
                    Ok(body) if !path.contains("..") => {
                        let mut response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        response.extend(body);
                        response
                    }
                    _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                };
                let _ = stream.write_all(&response);
            }
        });
        Server { address, requests }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

/// `tenawa --version` of an installed copy, run with a clean environment.
fn reported_version(scratch: &Scratch, installed: &Path) -> String {
    let output = scratch.command(installed).arg("--version").output().unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
    text(&output.stdout).trim().to_string()
}

// ---------------------------------------------------------------------------
// Packing
// ---------------------------------------------------------------------------

#[test]
fn the_archive_holds_the_program_and_both_notices_and_matches_its_checksum() {
    let scratch = Scratch::new();
    let fake = scratch.executable("built/tenawa", FAKE_PROGRAM);
    for target in NPM_TARGETS {
        let output = scratch.pack(target, &fake, "out");
        assert!(output.status.success(), "{target}: {}", text(&output.stderr));

        let listing = scratch
            .command("tar")
            .arg("-tzf")
            .arg(scratch.path("out").join(archive(target)))
            .output()
            .unwrap();
        let mut files: Vec<String> =
            text(&listing.stdout).lines().filter(|line| !line.ends_with('/')).map(str::to_string).collect();
        files.sort();
        let inside = |file: &str| format!("tenawa-{target}/{file}");
        assert_eq!(
            files,
            [inside("LICENSE"), inside("THIRD-PARTY-NOTICES.md"), inside(program_name(target))]
        );
    }

    // The combined list repeats each archive's own checksum file.
    let output = scratch.script("checksums.sh", &[scratch.path("out").to_str().unwrap()]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let sums = fs::read_to_string(scratch.path("out/SHA256SUMS")).unwrap();
    assert_eq!(sums.lines().count(), NPM_TARGETS.len());
    for target in NPM_TARGETS {
        let own =
            fs::read_to_string(scratch.path("out").join(format!("{}.sha256", archive(target)))).unwrap();
        assert!(sums.contains(own.trim()), "{target}: {own} is not in\n{sums}");
        let sum = own.split_whitespace().next().unwrap();
        assert!(sum.len() == 64 && sum.chars().all(|c| c.is_ascii_hexdigit()), "{own}");
    }
}

#[test]
fn packing_refuses_a_build_tenawa_does_not_ship() {
    let scratch = Scratch::new();
    let fake = scratch.executable("built/tenawa", FAKE_PROGRAM);
    let output = scratch.pack("aarch64-pc-windows-msvc", &fake, "out");
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("is not a build tenawa ships"), "{}", text(&output.stderr));
    assert!(!scratch.path("out").exists());
}

#[test]
fn the_combined_list_refuses_a_changed_or_a_missing_archive() {
    let scratch = Scratch::new();
    let fake = scratch.executable("built/tenawa", FAKE_PROGRAM);
    for target in NPM_TARGETS {
        assert!(scratch.pack(target, &fake, "out").status.success());
    }
    let out = scratch.path("out");
    let victim = out.join(archive(TARGETS[1]));

    let mut changed = fs::read(&victim).unwrap();
    changed.push(0);
    fs::write(&victim, changed).unwrap();
    let output = scratch.script("checksums.sh", &[out.to_str().unwrap()]);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("does not match its checksum file"), "{}", text(&output.stderr));

    fs::remove_file(&victim).unwrap();
    let output = scratch.script("checksums.sh", &[out.to_str().unwrap()]);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("is missing"), "{}", text(&output.stderr));
    assert!(!out.join("SHA256SUMS").exists());

    // The Windows build is one of them.
    assert!(scratch.pack(TARGETS[1], &fake, "out").status.success());
    fs::remove_file(out.join(archive(WINDOWS_TARGET))).unwrap();
    let output = scratch.script("checksums.sh", &[out.to_str().unwrap()]);
    assert!(!output.status.success());
    let complained = text(&output.stderr);
    assert!(complained.contains(&archive(WINDOWS_TARGET)), "{complained}");
    assert!(!out.join("SHA256SUMS").exists());
}

// ---------------------------------------------------------------------------
// The install script
// ---------------------------------------------------------------------------

#[test]
fn the_script_installs_the_program_and_it_prints_its_version() {
    // `sh` is a different shell on macOS and on Linux; `dash` is the strict one.
    let mut shells = vec!["/bin/sh".to_string()];
    shells.extend(optional_program("dash").map(|dash| dash.to_str().unwrap().to_string()));
    for shell in shells {
        let scratch = Scratch::new();
        let server = Server::start(scratch.release());
        let install_dir = scratch.path("programs");
        let output = scratch.install(
            &shell,
            &[
                "--base-url",
                &server.address,
                "--version",
                VERSION,
                "--install-dir",
                install_dir.to_str().unwrap(),
            ],
            &[],
        );
        let (said, complained) = (text(&output.stdout), text(&output.stderr));
        assert!(output.status.success(), "{shell}: {said}{complained}");

        let installed = install_dir.join("tenawa");
        assert_eq!(reported_version(&scratch, &installed), format!("tenawa {VERSION}"));
        assert_eq!(fs::metadata(&installed).unwrap().permissions().mode() & 0o777, 0o755);

        // It says what it did, where the program is and how to undo it.
        assert!(said.contains(&format!("tenawa {VERSION} is installed.")), "{said}");
        assert!(said.contains(&format!("put the program at {}", installed.display())), "{said}");
        assert!(said.contains(&format!("To undo: rm \"{}\"", installed.display())), "{said}");
        assert!(said.contains("is not on your PATH"), "{said}");
        let next = format!("Next:    \"{}\" setup", installed.display());
        assert_eq!(said.lines().last(), Some(next.as_str()), "{said}");
        let name = archive(host_target());
        assert_eq!(
            server.requests(),
            [format!("/download/v{VERSION}/{name}"), format!("/download/v{VERSION}/{name}.sha256")]
        );

        // It put one file in one place: the home folder it was given is untouched.
        assert_eq!(
            fs::read_dir(scratch.path("home")).unwrap().count(),
            0,
            "nothing was written into the home"
        );
        scratch.assert_no_leftovers(&install_dir);
    }
}

#[test]
fn everything_can_come_from_the_environment_and_the_default_folder_is_in_the_home() {
    let scratch = Scratch::new();
    let server = Server::start(scratch.release());
    let local_bin = scratch.path("home/.local/bin");
    let path = format!("/usr/bin:/bin:{}", local_bin.display());
    // No option at all: the latest version, into ~/.local/bin of the home it was given.
    let output = scratch.install("/bin/sh", &[], &[("TENAWA_BASE_URL", &server.address), ("PATH", &path)]);
    let said = text(&output.stdout);
    assert!(output.status.success(), "{said}{}", text(&output.stderr));
    assert_eq!(reported_version(&scratch, &local_bin.join("tenawa")), format!("tenawa {VERSION}"));
    assert!(server.requests()[0].starts_with("/latest/download/"), "{:?}", server.requests());
    assert!(!said.contains("is not on your PATH"), "{said}");

    // An option wins over its environment variable, and a second install says it replaced the first.
    let output = scratch.install(
        "/bin/sh",
        &[&format!("--version=v{VERSION}"), &format!("--base-url={}/", server.address)],
        &[("TENAWA_VERSION", "9.9.9"), ("TENAWA_BASE_URL", "http://127.0.0.1:1"), ("PATH", &path)],
    );
    let said = text(&output.stdout);
    assert!(output.status.success(), "{said}{}", text(&output.stderr));
    assert!(said.contains("replacing the copy that was there"), "{said}");
    assert!(server.requests()[2].starts_with(&format!("/download/v{VERSION}/")), "{:?}", server.requests());
    scratch.assert_no_leftovers(&local_bin);
}

#[test]
fn a_folder_on_this_computer_can_be_the_address() {
    let scratch = Scratch::new();
    let address = format!("file://{}", scratch.release().display());
    let install_dir = scratch.path("programs");
    let output = scratch.install(
        "/bin/sh",
        &["--base-url", &address, "--install-dir", install_dir.to_str().unwrap()],
        &[],
    );
    assert!(output.status.success(), "{}{}", text(&output.stdout), text(&output.stderr));
    assert_eq!(reported_version(&scratch, &install_dir.join("tenawa")), format!("tenawa {VERSION}"));
}

#[test]
fn a_wrong_checksum_stops_before_unpacking_and_installs_nothing() {
    let scratch = Scratch::new();
    let serve = scratch.release();
    let sum_file = serve.join(format!("download/v{VERSION}/{}.sha256", archive(host_target())));
    let honest = fs::read_to_string(&sum_file).unwrap();
    let first = honest.chars().next().unwrap();
    let wrong = format!("{}{}", if first == '0' { '1' } else { '0' }, &honest[1..]);
    fs::write(&sum_file, wrong).unwrap();

    let server = Server::start(serve);
    let install_dir = scratch.path("programs");
    let old_copy = scratch.executable("programs/tenawa", "the copy that was already here\n");
    let output = scratch.install(
        "/bin/sh",
        &[
            "--base-url",
            &server.address,
            "--version",
            VERSION,
            "--install-dir",
            install_dir.to_str().unwrap(),
        ],
        &[],
    );
    let complained = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{complained}");
    assert!(complained.contains("does not match its checksum, so it was not unpacked"), "{complained}");
    assert!(complained.contains("Nothing was installed."), "{complained}");
    assert_eq!(text(&output.stdout), "");
    assert_eq!(fs::read_to_string(old_copy).unwrap(), "the copy that was already here\n");
    scratch.assert_no_leftovers(&install_dir);

    // A checksum file that holds something else (an error page) is not trusted either.
    fs::write(&sum_file, "<html>not found</html>\n").unwrap();
    let output = scratch.install(
        "/bin/sh",
        &[
            "--base-url",
            &server.address,
            "--version",
            VERSION,
            "--install-dir",
            install_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("does not hold a SHA-256 checksum"), "{}", text(&output.stderr));
    scratch.assert_no_leftovers(&install_dir);
}

#[test]
fn a_system_without_a_build_gets_a_sentence_before_anything_is_downloaded() {
    for (system, processor, sentence) in [
        (
            "MINGW64_NT-10.0-19045",
            "x86_64",
            "This script is for macOS and Linux. How tenawa gets onto Windows, if it does yet, is in the \
             README: https://github.com/Rayul0325/tenawa.",
        ),
        ("FreeBSD", "amd64", "no build for the operating system 'FreeBSD'"),
        ("Linux", "riscv64", "no build for the processor 'riscv64'"),
    ] {
        let scratch = Scratch::new();
        let server = Server::start(scratch.release());
        scratch.pretend_to_be(system, processor);
        let install_dir = scratch.path("programs");
        let output = scratch.install(
            "/bin/sh",
            &["--base-url", &server.address, "--install-dir", install_dir.to_str().unwrap()],
            &[],
        );
        let complained = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{system}: {complained}");
        assert!(complained.contains(sentence), "{system}: {complained}");
        assert!(complained.contains("Nothing was installed."), "{system}: {complained}");
        // Nothing is promised that may not be there: no command of a package manager is named.
        for command in ["npm ", "npx ", "bun ", "brew ", "cargo "] {
            assert!(!complained.contains(command), "{system}: names `{command}`: {complained}");
        }
        assert_eq!(server.requests(), Vec::<String>::new(), "{system}: nothing was asked for");
        assert!(!install_dir.exists(), "{system}: no install folder was made");
    }
}

#[test]
fn each_supported_system_asks_for_its_own_build() {
    // The server has nothing, so every run ends at the download; what it asked for is the point.
    for (system, processor, target) in [
        ("Darwin", "arm64", "aarch64-apple-darwin"),
        ("Darwin", "x86_64", "x86_64-apple-darwin"),
        ("Linux", "aarch64", "aarch64-unknown-linux-musl"),
        ("Linux", "x86_64", "x86_64-unknown-linux-musl"),
    ] {
        let scratch = Scratch::new();
        let server = Server::start(scratch.path("cwd"));
        scratch.pretend_to_be(system, processor);
        let output = scratch.install("/bin/sh", &["--base-url", &server.address, "--version", "1.2.3"], &[]);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            server.requests(),
            [format!("/download/v1.2.3/{}", archive(target))],
            "{system} {processor}"
        );
    }
}

#[test]
fn a_missing_archive_or_checksum_installs_nothing() {
    let scratch = Scratch::new();
    let serve = scratch.release();
    let server = Server::start(serve.clone());
    let install_dir = scratch.path("programs");
    let install = |version: &str| {
        scratch.install(
            "/bin/sh",
            &[
                "--base-url",
                &server.address,
                "--version",
                version,
                "--install-dir",
                install_dir.to_str().unwrap(),
            ],
            &[],
        )
    };

    let output = install("9.9.9");
    let complained = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{complained}");
    assert!(complained.contains("could not download"), "{complained}");
    assert!(complained.contains("version '9.9.9' exists"), "{complained}");
    assert!(complained.contains("Nothing was installed."), "{complained}");
    assert!(!install_dir.exists());

    fs::remove_file(serve.join(format!("download/v{VERSION}/{}.sha256", archive(host_target())))).unwrap();
    let output = install(VERSION);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("could not download the checksum"), "{}", text(&output.stderr));
    assert!(!install_dir.exists());
    scratch.assert_no_leftovers(&install_dir);
}

#[test]
fn a_fetcher_is_not_taken_at_its_word_and_what_it_left_is_looked_at() {
    // A stand-in for `curl` in front of the real one. It reads where the
    // download is to go and then does one of three things: says it worked
    // and leaves nothing, says it worked and leaves an empty file, or says it
    // failed and leaves a piece. (A curl that ends with 0 after a 404 was
    // seen on one macOS build, with `--fail` and `--retry` together.)
    const FIND_THE_FILE: &str = "#!/bin/sh\nout=''\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in --output) out=\"$2\"; shift ;; esac\n  shift\ndone\n";
    for (what, does) in [
        ("says it worked and leaves nothing", "exit 0\n"),
        ("says it worked and leaves an empty file", ": >\"$out\"\nexit 0\n"),
        ("says it failed and leaves a piece", "printf 'a piece' >\"$out\"\nexit 18\n"),
    ] {
        let scratch = Scratch::new();
        scratch.executable("fakebin/curl", &format!("{FIND_THE_FILE}{does}"));
        let install_dir = scratch.path("programs");
        let output = scratch.install(
            "/bin/sh",
            &[
                "--base-url",
                "http://127.0.0.1:9/releases",
                "--version",
                VERSION,
                "--install-dir",
                install_dir.to_str().unwrap(),
            ],
            &[],
        );
        let complained = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{what}: {complained}");
        assert!(
            complained.contains("could not download http://127.0.0.1:9/releases"),
            "{what}: {complained}"
        );
        assert!(!complained.contains("checksum"), "{what}: it stopped at the archive: {complained}");
        assert!(complained.contains("Nothing was installed."), "{what}: {complained}");
        assert!(!install_dir.exists(), "{what}");
        scratch.assert_no_leftovers(&install_dir);
    }
}

#[test]
fn a_program_that_does_not_start_never_replaces_one_that_is_there() {
    let scratch = Scratch::new();
    let broken = scratch.executable("built/tenawa", "#!/bin/sh\nexit 1\n");
    let folder = format!("serve/download/v{VERSION}");
    assert!(scratch.pack(host_target(), &broken, &folder).status.success());
    let server = Server::start(scratch.path("serve"));

    let install_dir = scratch.path("programs");
    let old_copy = scratch.executable("programs/tenawa", "the copy that was already here\n");
    let output = scratch.install(
        "/bin/sh",
        &[
            "--base-url",
            &server.address,
            "--version",
            VERSION,
            "--install-dir",
            install_dir.to_str().unwrap(),
        ],
        &[],
    );
    let complained = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{complained}");
    assert!(complained.contains("does not start on this computer"), "{complained}");
    assert_eq!(fs::read_to_string(old_copy).unwrap(), "the copy that was already here\n");
    scratch.assert_no_leftovers(&install_dir);
}

#[test]
fn without_an_address_or_with_a_wrong_option_it_says_so() {
    let scratch = Scratch::new();

    // The address built into the script is the placeholder until the owner
    // fills it in at release time, and afterwards an https address. Either
    // way this test runs a copy that has the placeholder, so it never asks a
    // real address for anything.
    let script = fs::read_to_string(root().join("dist/install.sh")).unwrap();
    let built_in: Vec<&str> = script.lines().filter(|line| line.starts_with("DEFAULT_BASE_URL=")).collect();
    assert_eq!(built_in.len(), 1, "one line holds the address");
    let address = built_in[0].trim_start_matches("DEFAULT_BASE_URL=").trim_matches('"');
    assert!(
        address == "__TENAWA_RELEASES_BASE_URL__"
            || (address.starts_with("https://") && !address.ends_with('/')),
        "the built-in address is the placeholder or an https address without a trailing slash: {address}"
    );
    let unfilled = script.replace(built_in[0], "DEFAULT_BASE_URL=\"__TENAWA_RELEASES_BASE_URL__\"");
    let copy = scratch.executable("copy/install.sh", &unfilled);
    let output = scratch.command("/bin/sh").arg(copy).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let complained = text(&output.stderr);
    assert!(complained.contains("this copy of the script has no download address yet"), "{complained}");
    assert!(complained.contains("--base-url"), "{complained}");
    assert_eq!(fs::read_dir(scratch.path("home")).unwrap().count(), 0);

    for (args, sentence) in [
        (&["--base-url", "ftp://example.invalid"][..], "must start with https://, http:// or file://"),
        (&["--base-url", "http://127.0.0.1:1", "--version", "1.0;rm"], "does not look like a version"),
        (&["--sudo"], "'--sudo' is not an option of this script"),
        (&["--version"], "--version needs a value"),
    ] {
        let output = scratch.install("/bin/sh", args, &[]);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(text(&output.stderr).contains(sentence), "{args:?}: {}", text(&output.stderr));
        assert_eq!(fs::read_dir(scratch.path("home")).unwrap().count(), 0, "{args:?}");
    }

    let output = scratch.install("/bin/sh", &["--help"], &[]);
    assert!(output.status.success());
    for word in [
        "--version",
        "--install-dir",
        "--base-url",
        "TENAWA_VERSION",
        "TENAWA_INSTALL_DIR",
        "TENAWA_BASE_URL",
    ] {
        assert!(text(&output.stdout).contains(word), "the help names {word}");
    }
}

// ---------------------------------------------------------------------------
// Homebrew
// ---------------------------------------------------------------------------

#[test]
fn the_formula_command_fills_the_template_from_the_checksum_file() {
    let scratch = Scratch::new();
    let fake = scratch.executable("built/tenawa", FAKE_PROGRAM);
    for target in NPM_TARGETS {
        assert!(scratch.pack(target, &fake, "out").status.success());
    }
    let out = scratch.path("out");
    assert!(scratch.script("checksums.sh", &[out.to_str().unwrap()]).status.success());
    let sums = fs::read_to_string(out.join("SHA256SUMS")).unwrap();

    let formula_file = scratch.path("tenawa.rb");
    let formula = |checksums: &Path| {
        scratch
            .command(env!("CARGO_BIN_EXE_xtask"))
            .args(["formula", "--version", "9.8.7", "--base-url", "https://example.invalid/releases"])
            .arg("--checksums")
            .arg(checksums)
            .arg("--out")
            .arg(&formula_file)
            .output()
            .unwrap()
    };
    let output = formula(&out.join("SHA256SUMS"));
    assert!(output.status.success(), "{}", text(&output.stderr));
    let written = fs::read_to_string(&formula_file).unwrap();
    assert!(!written.contains("__"), "no placeholder is left:\n{written}");
    assert!(written.contains("version \"9.8.7\""), "{written}");
    // The list has a line for the Windows build, which the formula passes over.
    assert_eq!(sums.lines().count(), NPM_TARGETS.len());
    for line in sums.lines() {
        let (sum, name) = line.split_once("  ").unwrap();
        let url = format!("url \"https://example.invalid/releases/download/v9.8.7/{name}\"");
        let sum = format!("sha256 \"{sum}\"");
        let in_formula = name != archive(WINDOWS_TARGET);
        assert_eq!(written.contains(&url), in_formula, "{name}:\n{written}");
        assert_eq!(written.contains(&sum), in_formula, "{name}:\n{written}");
    }
    if let Some(ruby) = optional_program("ruby") {
        let checked = scratch.command(ruby).arg("-c").arg(&formula_file).output().unwrap();
        assert!(checked.status.success(), "the formula is not Ruby: {}", text(&checked.stderr));
    }

    // A checksum file without one of the four builds of the formula writes none.
    fs::remove_file(&formula_file).unwrap();
    let fewer = scratch.path("fewer");
    for target in TARGETS {
        let left: Vec<&str> = sums.lines().filter(|line| !line.ends_with(&archive(target))).collect();
        assert_eq!(left.len(), NPM_TARGETS.len() - 1, "{target}");
        fs::write(&fewer, left.join("\n")).unwrap();
        let output = formula(&fewer);
        assert!(!output.status.success(), "{target}");
        let complained = text(&output.stderr);
        assert!(complained.contains("has no line for"), "{target}: {complained}");
        assert!(complained.contains(&archive(target)), "{complained}");
        assert!(!formula_file.exists(), "{target}");
    }
}

// ---------------------------------------------------------------------------
// The release page
// ---------------------------------------------------------------------------

/// The one `sh` block that holds `holding`, in the section of the release steps whose heading
/// starts with `heading`, or `None` in the public tree, which has neither the internal documents
/// nor that file.
fn owner_step(heading: &str, holding: &str) -> Option<String> {
    if !root().join("docs").is_dir() {
        let _ = writeln!(std::io::stderr(), "SKIPPED: the owner's release steps are not in this tree");
        return None;
    }
    let steps = fs::read_to_string(root().join("dist/RELEASING.md")).unwrap();
    let section = steps
        .split("\n## ")
        .find(|part| part.starts_with(heading))
        .unwrap_or_else(|| panic!("a section `{heading}`"));
    let blocks: Vec<&str> = section
        .split("```sh\n")
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap())
        .filter(|block| block.contains(holding))
        .collect();
    assert_eq!(blocks.len(), 1, "{heading} one block with `{holding}`");
    Some(blocks[0].to_string())
}

/// The step that makes the release page, run as it is written, with a stand-in for `gh`.
#[test]
fn the_release_page_step_uploads_the_macos_and_linux_files_and_nothing_of_windows() {
    let Some(block) = owner_step("Step 3:", "gh release create") else { return };

    let scratch = Scratch::new();
    let fake = scratch.executable("built/tenawa", FAKE_PROGRAM);
    for target in NPM_TARGETS {
        assert!(scratch.pack(target, &fake, "cwd/release-9.8.7").status.success());
    }
    let release = scratch.path("cwd/release-9.8.7");
    assert!(scratch.script("checksums.sh", &[release.to_str().unwrap()]).status.success());
    scratch.executable("fakebin/gh", "#!/bin/sh\nprintf '%s\\n' \"$@\" >>\"$HOME/gh-was-told\"\n");
    let output = scratch
        .command("/bin/sh")
        .args(["-e", "-c", &block])
        .env("VERSION", "9.8.7")
        .env("REPO", "someone/something")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));

    let told = fs::read_to_string(scratch.path("home/gh-was-told")).unwrap();
    // Every argument that is a file, by its name.
    let mut uploaded: Vec<String> = told
        .lines()
        .filter(|word| scratch.path("cwd").join(word).is_file())
        .map(|word| Path::new(word).file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    uploaded.sort();
    let mut expected = vec!["SHA256SUMS".to_string()];
    for target in TARGETS {
        expected.extend([archive(target), format!("{}.sha256", archive(target))]);
    }
    expected.sort();
    assert_eq!(uploaded, expected, "{told}");
    let sums = fs::read_to_string(scratch.path("cwd/page-9.8.7/SHA256SUMS")).unwrap();
    assert_eq!(sums.lines().count(), TARGETS.len(), "{sums}");
    assert!(!sums.contains("-windows-"), "{sums}");
}

/// The release folder as it is when the packages are to be published: assembled into
/// `cwd/npm-<version>`, with a stand-in for `npm` that writes down what it was asked and from
/// which folder, "packs" a folder into the file it is asked for (but not the folder `$UNPACKED`)
/// and writes down every file it is told to publish that is there; a stand-in for `node` that
/// answers for `dist/npm/verify.js` with the exit codes of `$VERIFY`, one per call, the last one
/// again and again, says `$SAYS`, and takes `$LOOK` seconds of the clock (its look at the files,
/// `--assembled`, ends with `$FILES` and is no look at the registry); and a `date` and a
/// `sleep` that keep that clock without waiting. A wait that does not end by itself is stopped at
/// the 200th sleep.
fn ready_to_publish(node: &Path) -> Scratch {
    let scratch = Scratch::new();
    let fake = scratch.executable("built/tenawa", FAKE_PROGRAM);
    for target in NPM_TARGETS {
        assert!(scratch.pack(target, &fake, "archives").status.success());
    }
    let archives = scratch.path("archives");
    assert!(scratch.script("checksums.sh", &[archives.to_str().unwrap()]).status.success());
    let out = scratch.path(&format!("cwd/npm-{VERSION}"));
    let output = assemble(&scratch, node, &archives, &out);
    assert!(output.status.success(), "{}", text(&output.stderr));
    scratch.executable(
        "fakebin/npm",
        "#!/bin/sh\necho \"$(basename \"$PWD\") $*\" >>\"$HOME/npm-was-told\"\n\
         if [ \"$1\" = pack ]; then\n\
         if [ \"$(basename \"$PWD\")\" = \"$UNPACKED\" ]; then exit 1; fi\n\
         : >\"$3/$(basename \"$PWD\")-$VERSION.tgz\"\n\
         fi\n\
         if [ \"$1\" = publish ] && [ -f \"$2\" ]; then echo \"$2\" >>\"$HOME/published\"; fi\n",
    );
    // The commands run the release helper by its path in the checkout.
    std::os::unix::fs::symlink(root().join("dist"), scratch.path("cwd/dist")).unwrap();
    scratch.executable(
        "fakebin/node",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = dist/npm/verify.js ]; then\n\
             case \"$*\" in *--assembled*) echo \"files $*\" >>\"$HOME/npm-was-told\"; exit \"$FILES\" ;; esac\n\
             echo \"verify $*\" >>\"$HOME/npm-was-told\"\n\
             n=$(grep -c '^verify ' \"$HOME/npm-was-told\")\n\
             now=$(cat \"$HOME/clock\")\necho $((now + LOOK)) >\"$HOME/clock\"\n\
             printf '%s\\n' \"$SAYS\"\n\
             set -- $VERIFY\n\
             while [ \"$n\" -gt 1 ] && [ \"$#\" -gt 1 ]; do shift; n=$((n - 1)); done\n\
             exit \"$1\"\nfi\nexec '{}' \"$@\"\n",
            node.display()
        ),
    );
    scratch.executable(
        "fakebin/sleep",
        "#!/bin/sh\necho . >>\"$HOME/sleeps\"\n\
         now=$(cat \"$HOME/clock\")\necho $((now + $1)) >\"$HOME/clock\"\n\
         if [ \"$(wc -l <\"$HOME/sleeps\")\" -ge 200 ]; then kill \"$PPID\"; fi\n",
    );
    scratch.executable("fakebin/date", "#!/bin/sh\ncat \"$HOME/clock\"\n");
    fs::create_dir_all(scratch.path("work")).unwrap();
    fs::write(scratch.path("work/npmrc"), "").unwrap();
    scratch
}

/// What one run of the publishing commands did.
struct Published {
    /// Every `npm` call (the folder, then the arguments) and every call of `verify.js`
    /// (`verify`, then the arguments), in order.
    told: Vec<String>,
    /// The files `npm publish` was given, in order.
    files: Vec<String>,
    said: String,
    sleeps: usize,
}

impl Published {
    /// The folders `npm publish` was run in, in order.
    fn folders(&self) -> Vec<&str> {
        self.told
            .iter()
            .filter(|line| line.split(' ').nth(1) == Some("publish"))
            .map(|line| line.split(' ').next().unwrap())
            .collect()
    }

    fn looks(&self) -> usize {
        self.told.iter().filter(|line| line.starts_with("verify ")).count()
    }
}

/// What `verify.js` says last when the launcher may be published.
const MAY_PUBLISH: &str = "The launcher may be published.";

/// Runs the publishing commands as they are written, in `shell`. `told` changes what the
/// stand-ins do (see [`ready_to_publish`]); with `AGAIN` the files of the run before stay.
fn publish_as_written(scratch: &Scratch, shell: &Path, block: &str, told: &[(&str, &str)]) -> Published {
    for record in ["home/npm-was-told", "home/sleeps", "home/published"] {
        fs::write(scratch.path(record), "").unwrap();
    }
    fs::write(scratch.path("home/clock"), "1000000\n").unwrap();
    if !told.iter().any(|(name, _)| *name == "AGAIN") {
        let _ = fs::remove_dir_all(scratch.path(&format!("work/tgz-{VERSION}")));
    }
    let mut command = scratch.command(shell);
    if shell.ends_with("zsh") {
        command.arg("-f");
    }
    let output = command
        .args(["-c", block])
        .env("VERSION", VERSION)
        .env("WORK", scratch.path("work"))
        .envs([("VERIFY", "0"), ("UNPACKED", ""), ("SAYS", MAY_PUBLISH), ("LOOK", "0"), ("FILES", "0")])
        .envs(told.iter().copied())
        // Were the real npm ever reached, it would find no registry and no login.
        .env("npm_config_registry", "http://127.0.0.1:9/")
        .output()
        .unwrap();
    let lines = |record: &str| -> Vec<String> {
        fs::read_to_string(scratch.path(record)).unwrap().lines().map(str::to_string).collect()
    };
    let told = lines("home/npm-was-told");
    let said = format!("{}{}", text(&output.stdout), text(&output.stderr));
    assert!(told.iter().any(|line| line.starts_with("tenawa login")), "{}: {told:?}{said}", shell.display());
    Published { told, files: lines("home/published"), said, sleeps: lines("home/sleeps").len() }
}

#[test]
fn the_launcher_is_published_only_after_verify_says_so() {
    let Some(block) = owner_step("Step 7:", "npm login") else { return };
    let Some(node) = optional_program("node") else { return };
    // Typed into zsh, a comment is not a comment.
    assert!(!block.replace("$#", "").contains('#'), "the publishing block holds a `#`:\n{block}");
    let packages = ["darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64", "win32-x64"]
        .map(|name| format!("tenawa-{name}"));
    let scratch = ready_to_publish(&node);
    let tarballs = scratch.path(&format!("work/tgz-{VERSION}"));
    let file = |name: &str| format!("{}/{name}-{VERSION}.tgz", tarballs.display());
    let mut shells = vec![PathBuf::from("/bin/sh")];
    shells.extend(["bash", "zsh", "dash"].into_iter().filter_map(optional_program));
    let mut every: Vec<&str> = packages.iter().map(String::as_str).collect();
    every.push("tenawa");
    let files: Vec<String> = every.iter().map(|one| file(one)).collect();
    let packed = |run: &Published| -> Vec<String> {
        run.told
            .iter()
            .filter(|line| line.split(' ').nth(1) == Some("pack"))
            .map(|line| line.split(' ').next().unwrap().to_string())
            .collect()
    };

    for shell in &shells {
        let name = shell.display();
        let run_with = |told: &[(&str, &str)]| publish_as_written(&scratch, shell, &block, told);
        let held_back = |run: &Published, looks: usize, why: &str| {
            assert!(!run.folders().contains(&"tenawa"), "{name}: {why}: {}", run.said);
            assert_eq!(run.looks(), looks, "{name}: {why}: {}", run.said);
        };
        // At once, and after two looks that say "not yet".
        for (verify, looks) in [("0", 1), ("2 2 0", 3)] {
            let run = run_with(&[("VERIFY", verify)]);
            assert_eq!(run.folders(), every, "{name}: {}", run.said);
            // The files that are published are the ones that were packed.
            assert_eq!(run.files, files, "{name}");
            assert_eq!(packed(&run), every, "{name}");
            assert_eq!((run.looks(), run.sleeps), (looks, looks - 1), "{name}: {}", run.said);
            let asked = format!(
                "verify dist/npm/verify.js --version {VERSION} --tarballs {} --userconfig {}",
                tarballs.display(),
                scratch.path("work/npmrc").display()
            );
            let look = run.told.iter().position(|line| *line == asked);
            let look = look.unwrap_or_else(|| panic!("{name}: {:?}", run.told));
            let publishes = |folder: &str| {
                run.told.iter().position(|line| line.starts_with(&format!("{folder} publish "))).unwrap()
            };
            assert!(packages.iter().all(|package| publishes(package) < look), "{name}: {:?}", run.told);
            assert!(publishes("tenawa") > look, "{name}: {:?}", run.told);
            // The files are compared with the folders before anything is published.
            let files_asked = format!(
                "files dist/npm/verify.js --version {VERSION} --tarballs {} --assembled npm-{VERSION}",
                tarballs.display()
            );
            let compared = run.told.iter().position(|line| *line == files_asked);
            let compared = compared.unwrap_or_else(|| panic!("{name}: {:?}", run.told));
            assert!(every.iter().all(|one| publishes(one) > compared), "{name}: {:?}", run.told);
        }

        // Never right: the wait ends an hour later by the clock, however long each look takes.
        // (Sixty looks take long to stand in for: under sh only.)
        let hours: &[(&str, usize)] =
            if shell.as_path() == Path::new("/bin/sh") { &[("0", 61), ("240", 13)] } else { &[("240", 13)] };
        for &(look, looks) in hours {
            let run = run_with(&[("VERIFY", "2"), ("LOOK", look)]);
            held_back(&run, looks, "an hour");
            assert!(
                run.said.contains("after an hour: the launcher is not published"),
                "{name}: {}",
                run.said
            );
            assert_eq!(run.sleeps, looks - 1, "{name}: a minute between two looks");
        }

        // Refused for good, or a check that did not run to its end: no second look, whatever it
        // said.
        for verify in ["1", "3"] {
            let run = run_with(&[("VERIFY", verify)]);
            held_back(&run, 1, verify);
            assert_eq!(run.sleeps, 0, "{name}: {verify}: {}", run.said);
        }
        // Exit code 0 is not enough without the sentence as the last line.
        for says in ["", "The launcher may be published.\nand more", "may be published"] {
            let run = run_with(&[("SAYS", says)]);
            held_back(&run, 1, says);
            assert_eq!(run.sleeps, 0, "{name}: {says}: {}", run.said);
            assert!(run.said.contains("did not say that the launcher may be published"), "{}", run.said);
        }

        // A file that could not be written: nothing at all is published.
        for unpacked in ["tenawa-win32-x64", "tenawa"] {
            let run = run_with(&[("UNPACKED", unpacked)]);
            assert_eq!(run.folders(), Vec::<&str>::new(), "{name}: {unpacked}: {}", run.said);
            assert_eq!(run.looks(), 0, "{name}: {unpacked}");
        }

        // Files that are not the folders' own: nothing at all is published.
        let run = run_with(&[("FILES", "1")]);
        assert_eq!(run.folders(), Vec::<&str>::new(), "{name}: {}", run.said);
        assert_eq!(run.looks(), 0, "{name}");

        // Another try takes the files that are there and packs none of them again.
        run_with(&[("VERIFY", "1")]);
        let again = run_with(&[("AGAIN", "")]);
        assert_eq!(packed(&again), Vec::<String>::new(), "{name}: {:?}", again.told);
        assert_eq!(again.files, files, "{name}: {}", again.said);
        // (One that is not there was never packed, and is now.)
        fs::remove_file(file("tenawa-linux-x64")).unwrap();
        let again = run_with(&[("AGAIN", "")]);
        assert_eq!(packed(&again), ["tenawa-linux-x64"], "{name}: {:?}", again.told);
    }

    // A list that could not be read is not a list of none: nothing is published.
    scratch.executable("fakebin/node", "#!/bin/sh\nexit 1\n");
    for shell in &shells {
        let run = publish_as_written(&scratch, shell, &block, &[]);
        assert_eq!(run.folders(), Vec::<&str>::new(), "{}: {}", shell.display(), run.said);
        assert!(run.said.contains("no platform package was read"), "{}", run.said);
    }
}

// ---------------------------------------------------------------------------
// npm
// ---------------------------------------------------------------------------

/// The assembled packages packed into their files by the real `npm`, and a registry that is a
/// folder served on this computer: `verify.js` reads from it what the launcher's packages are there.
struct RegistryCheck {
    scratch: Scratch,
    node: PathBuf,
    npm: PathBuf,
    server: Server,
    registry: PathBuf,
    /// Each platform package and the integrity of its file.
    built: Vec<(String, String)>,
}

const PLATFORM_PACKAGES: [&str; 5] = [
    "tenawa-darwin-arm64",
    "tenawa-darwin-x64",
    "tenawa-linux-arm64",
    "tenawa-linux-x64",
    "tenawa-win32-x64",
];

impl RegistryCheck {
    fn new(node: &Path, npm: &Path) -> RegistryCheck {
        let scratch = ready_to_publish(node);
        for (name, real) in [("npm", npm), ("node", node)] {
            let link = scratch.path(&format!("fakebin/{name}"));
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(real, link).unwrap();
        }
        let registry = scratch.path("registry");
        fs::create_dir_all(&registry).unwrap();
        fs::create_dir_all(scratch.path("tgz")).unwrap();
        let server = Server::start(registry.clone());
        let mut check = RegistryCheck {
            scratch,
            node: node.to_path_buf(),
            npm: npm.to_path_buf(),
            server,
            registry,
            built: Vec::new(),
        };
        check.built = PLATFORM_PACKAGES.map(|name| (name.to_string(), check.pack(name))).into();
        check.pack("tenawa");
        check
    }

    /// `npm pack` of the assembled folder `name` into `tgz/`: the integrity of the file.
    fn pack(&self, name: &str) -> String {
        let packed = self
            .with_the_registry(&self.npm)
            .args(["pack", "--json", "--ignore-scripts", "--pack-destination"])
            .arg(self.scratch.path("tgz"))
            .current_dir(self.folder(name))
            .output()
            .unwrap();
        assert!(packed.status.success(), "{}", text(&packed.stderr));
        let said: Value = serde_json::from_slice(&packed.stdout).unwrap();
        // npm 12 answers with an object by package name, earlier ones with a list.
        let one = match &said {
            Value::Object(by_name) => by_name.values().next().unwrap(),
            _ => &said[0],
        };
        one["integrity"].as_str().unwrap_or_else(|| panic!("{said}")).to_string()
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.scratch.path(&format!("cwd/npm-{VERSION}/{name}"))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.scratch.path(&format!("tgz/{name}-{VERSION}.tgz"))
    }

    /// `program` run with this registry and nothing of a person's configuration.
    fn with_the_registry(&self, program: &Path) -> Command {
        let mut command = self.scratch.command(program);
        command
            .env("npm_config_registry", &self.server.address)
            .env("npm_config_cache", self.scratch.path("npm-cache"))
            .env("npm_config_update_notifier", "false")
            .env("npm_config_fetch_retries", "0");
        command
    }

    /// The registry's record of `name`: `version` of this `integrity`, which `latest` names.
    fn record(name: &str, version: &str, integrity: &str) -> Value {
        serde_json::json!({
            "name": name,
            "dist-tags": { "latest": version },
            "versions": { version: {
                "name": name,
                "version": version,
                "dist": { "integrity": integrity },
            } },
        })
    }

    fn answers(&self, name: &str, record: &Value) {
        fs::write(self.registry.join(name), record.to_string()).unwrap();
    }

    /// The registry holds every package as it was built.
    fn holds_what_was_built(&self) {
        for (name, integrity) in &self.built {
            self.answers(name, &RegistryCheck::record(name, VERSION, integrity));
        }
    }

    /// The exit code and the words of `script` (a `verify.js`) told these further things.
    fn run(&self, script: &Path, more: &[&str]) -> (i32, String) {
        self.run_as(script, more, &[], &[])
    }

    /// [`RegistryCheck::run`] with these words for `node` before the script, and these variables.
    fn run_as(&self, script: &Path, more: &[&str], node: &[&str], env: &[(&str, &str)]) -> (i32, String) {
        let mut running = self
            .with_the_registry(&self.node)
            .args(node)
            .envs(env.iter().copied())
            .arg(script)
            .args(["--version", VERSION, "--tarballs"])
            .arg(self.scratch.path("tgz"))
            .args(more)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A check that waits without an end is a failure here, not a test that never ends.
        let started = std::time::Instant::now();
        while running.try_wait().unwrap().is_none() {
            if started.elapsed() > std::time::Duration::from_secs(60) {
                let _ = running.kill();
                let _ = running.wait();
                panic!("verify.js did not end within 60 s: {more:?}");
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }
        let output = running.wait_with_output().unwrap();
        let said = format!("{}{}", text(&output.stdout), text(&output.stderr));
        (output.status.code().unwrap_or(-1), said)
    }

    fn verify_at(&self, registry: &str) -> (i32, String) {
        self.run(&root().join("dist/npm/verify.js"), &["--registry", registry, "--seconds", "20"])
    }

    fn verify(&self) -> (i32, String) {
        self.verify_at(&self.server.address)
    }

    /// `verify` refuses with `code` and this sentence.
    #[track_caller]
    fn refused(&self, code: i32, sentence: &str) {
        let (came, said) = self.verify();
        assert_eq!(came, code, "{said}");
        assert!(said.contains(sentence), "{said}");
        assert!(!said.contains("may be published"), "{said}");
    }
}

#[test]
fn the_launcher_may_be_published_only_when_the_registry_holds_the_files() {
    let (Some(node), Some(npm)) = (optional_program("node"), optional_program("npm")) else { return };
    let check = RegistryCheck::new(&node, &npm);
    check.holds_what_was_built();
    let (code, said) = check.verify();
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("The 5 platform packages on the registry are the files built here"), "{said}");
    assert_eq!(said.lines().last(), Some(MAY_PUBLISH), "{said}");
    // No proxy is set here, and none is spoken of.
    assert!(!said.contains("proxy"), "{said}");
    // It only reads: one look for each platform package.
    let mut asked = check.server.requests();
    asked.sort();
    assert_eq!(asked, PLATFORM_PACKAGES.map(|name| format!("/{name}")));

    let windows = "tenawa-win32-x64";
    let built = check.built.last().unwrap().1.clone();
    let good = RegistryCheck::record(windows, VERSION, &built);
    let changed = |change: &dyn Fn(&mut Value)| {
        let mut record = good.clone();
        change(&mut record);
        check.answers(windows, &record);
    };
    let spec = format!("{windows}@{VERSION}");

    // Nothing under the name, or not this version yet.
    fs::remove_file(check.registry.join(windows)).unwrap();
    check.refused(2, &format!("{spec} is not on the registry"));
    check.answers(windows, &RegistryCheck::record(windows, "0.0.1", &built));
    check.refused(2, &format!("{spec} is not on the registry"));
    // There, and `latest` still names the registry's stub.
    changed(&|record| record["dist-tags"]["latest"] = Value::from("0.0.0-stage"));
    check.refused(2, &format!("`latest` of {windows} reads 0.0.0-stage, not {VERSION}"));
    // A package of this name and version that is not the one built here: a stranger's.
    check.answers(windows, &RegistryCheck::record(windows, VERSION, "sha512-c3RyYW5nZXI="));
    check.refused(1, &format!("{spec} on the registry is not the package built here"));
    // The entry under this version says it is something else.
    for field in ["name", "version"] {
        changed(&|record| record["versions"][VERSION][field] = Value::from("another"));
        check.refused(1, &format!("the registry's record under {spec} is of"));
    }
    // The record of another package, and no record at all.
    changed(&|record| record["name"] = Value::from("another"));
    check.refused(2, "an answer that is not the record of this package");
    fs::write(check.registry.join(windows), "not a record").unwrap();
    check.refused(2, "an answer that is not JSON");

    // One that will never be right decides, whatever else is only late.
    check.answers(windows, &RegistryCheck::record(windows, VERSION, "sha512-c3RyYW5nZXI="));
    fs::remove_file(check.registry.join("tenawa-darwin-x64")).unwrap();
    check.refused(1, "tenawa-darwin-x64");

    // The file is what is compared, not the folder: a file changed after it was published.
    check.holds_what_was_built();
    let mut bytes = fs::read(check.file(windows)).unwrap();
    bytes.push(0);
    fs::write(check.file(windows), bytes).unwrap();
    check.refused(1, &format!("{spec} on the registry is not the package built here"));
}

/// Answers every request with these bytes; `None`: says nothing and keeps the connection.
fn answering(response: Option<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    thread::spawn(move || {
        let mut kept = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            match &response {
                Some(response) => {
                    let _ = stream.write_all(response.as_bytes());
                }
                None => kept.push(stream),
            }
        }
    });
    address
}

#[test]
fn a_registry_that_does_not_answer_is_no_yes() {
    let (Some(node), Some(npm)) = (optional_program("node"), optional_program("npm")) else { return };
    let check = RegistryCheck::new(&node, &npm);
    check.holds_what_was_built();
    assert_eq!(check.verify().0, 0);
    // What it said a moment ago counts for nothing: nothing is kept.
    let none = |address: &str, why: &str| {
        let (code, said) = check.verify_at(address);
        assert_eq!(code, 2, "{said}");
        assert!(said.contains("the registry gave no answer for") && said.contains(why), "{said}");
        assert!(!said.contains("may be published"), "{said}");
    };
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())
    };
    none(&closed, "ECONNREFUSED");
    // The right words under another status are no answer.
    let (name, integrity) = &check.built[0];
    let body = RegistryCheck::record(name, VERSION, integrity).to_string();
    for status in ["500 Broken", "302 Found\r\nLocation: /elsewhere"] {
        let response =
            format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        none(&answering(Some(response)), &format!("status {}", &status[..3]));
    }
    // Cut off before its end.
    let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len() + 100);
    none(&answering(Some(response)), "aborted");
    // Nothing at all, for longer than it waits.
    let silent = answering(None);
    let started = std::time::Instant::now();
    let (code, said) =
        check.run(&root().join("dist/npm/verify.js"), &["--registry", &silent, "--seconds", "1"]);
    assert_eq!(code, 2, "{said}");
    assert!(said.contains("no answer within 1 s"), "{said}");
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());

    // Only this computer is spoken to in the clear, and the time has to be one.
    for (more, sentence) in [
        (["--registry", "http://registry.example"], "is read over https"),
        (["--registry", "file:///tmp"], "is read over https"),
        (["--registry", "nowhere"], "is not an address"),
        (["--seconds", "0"], "--seconds takes a number above 0"),
        (["--packages", "x"], "usage:"),
    ] {
        let (code, said) = check.run(&root().join("dist/npm/verify.js"), &more);
        assert_eq!(code, 1, "{more:?}: {said}");
        assert!(said.contains(sentence), "{more:?}: {said}");
    }
}

#[test]
fn an_answer_that_decides_nothing_is_no() {
    let (Some(node), Some(npm)) = (optional_program("node"), optional_program("npm")) else { return };
    let check = RegistryCheck::new(&node, &npm);
    check.holds_what_was_built();
    let script = root().join("dist/npm/verify.js");
    let none = |came: (i32, String), why: &str| {
        let (code, said) = came;
        assert_eq!(code, 2, "{said}");
        assert!(said.contains("the registry gave no answer for") && said.contains(why), "{said}");
        assert!(!said.contains("may be published"), "{said}");
    };
    // A switch of protocols, a notice with no answer after it, and nothing at all.
    let switch = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\nConnection: Upgrade\r\n\r\n";
    none(check.verify_at(&answering(Some(switch.to_string()))), "status 101");
    for response in ["HTTP/1.1 102 Processing\r\n\r\n", "HTTP/1.1 101 Switching Protocols\r\n\r\n", ""] {
        none(check.verify_at(&answering(Some(response.to_string()))), "");
    }

    // Each way a request can end, alone (nothing is connected to: `http.get` is replaced).
    let preload = check.scratch.path("only.js");
    fs::write(
        &preload,
        r#"
const http = require("node:http");
const { EventEmitter } = require("node:events");
http.get = (url, how, respond) => {
  const request = new EventEmitter();
  request.destroy = () => {};
  process.nextTick(() => {
    if (process.env.ONLY === "close") request.emit("close");
    if (process.env.ONLY === "cut") {
      const response = new EventEmitter();
      respond(response);
      response.emit("close");
    }
  });
  return request;
};
"#,
    )
    .unwrap();
    let preload = preload.display().to_string();
    let more = ["--registry", check.server.address.as_str(), "--seconds", "3"];
    for (only, why) in [
        ("close", "the connection closed without an answer"),
        ("cut", "the answer was cut off"),
        ("nothing", "no answer within 3 s"),
    ] {
        none(check.run_as(&script, &more, &["--require", &preload], &[("ONLY", only)]), why);
    }

    // A run that simply runs out of things to wait for has decided nothing: that is no.
    let undecided = check.scratch.path("undecided.js");
    fs::write(&undecided, "Promise.all = () => new Promise(() => {});\n").unwrap();
    let undecided = undecided.display().to_string();
    let (code, said) =
        check.run_as(&script, &["--registry", &check.server.address], &["--require", &undecided], &[]);
    assert_eq!((code, said.as_str()), (1, ""));
}

#[test]
fn a_certificate_that_does_not_hold_is_not_looked_at_again() {
    let (Some(node), Some(npm), Some(openssl)) =
        (optional_program("node"), optional_program("npm"), optional_program("openssl"))
    else {
        return;
    };
    let check = RegistryCheck::new(&node, &npm);
    check.holds_what_was_built();
    let (key, certificate) = (check.scratch.path("key.pem"), check.scratch.path("cert.pem"));
    // One made here, for another name than the one it is served under.
    let made = check
        .scratch
        .command(openssl)
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1"])
        .args(["-subj", "/CN=registry.example", "-addext", "subjectAltName=DNS:registry.example"])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&certificate)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", text(&made.stderr));
    let server = check.scratch.path("https.js");
    fs::write(
        &server,
        r#"
const fs = require("node:fs");
const https = require("node:https");
const [key, cert] = process.argv.slice(2).map((file) => fs.readFileSync(file));
https
  .createServer({ key, cert }, (request, response) => response.end("{}"))
  .listen(0, "127.0.0.1", function () {
    console.log(this.address().port);
  });
"#,
    )
    .unwrap();
    let mut serving = check
        .scratch
        .command(&node)
        .arg(&server)
        .args([&key, &certificate])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut port = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(serving.stdout.take().unwrap()), &mut port)
        .unwrap();
    let address = format!("https://127.0.0.1:{}", port.trim());
    let certificate = certificate.display().to_string();
    let results: Vec<(i32, String)> = [
        // Signed by nobody this computer knows.
        vec![],
        // No variable of the environment turns the check off.
        vec![("NODE_TLS_REJECT_UNAUTHORIZED", "0")],
        // Known, and for another name.
        vec![("NODE_EXTRA_CA_CERTS", certificate.as_str())],
    ]
    .iter()
    .map(|env| check.run_as(&root().join("dist/npm/verify.js"), &["--registry", &address], &[], env))
    .collect();
    let _ = serving.kill();
    let _ = serving.wait();
    for (code, said) in &results {
        assert_eq!(*code, 1, "{said}");
        assert!(said.contains("the certificate of the registry was refused"), "{said}");
        assert!(!said.contains("may be published"), "{said}");
    }
    // (The last one got as far as the name: the certificate itself was taken.)
    assert!(results[2].1.contains("does not match certificate's altnames"), "{}", results[2].1);
}

#[test]
fn a_proxy_that_is_set_is_said_to_be_passed_by() {
    let (Some(node), Some(npm)) = (optional_program("node"), optional_program("npm")) else { return };
    let check = RegistryCheck::new(&node, &npm);
    check.holds_what_was_built();
    let script = root().join("dist/npm/verify.js");
    let address = check.server.address.clone();
    let proxy = "http://someone:fake-word@proxy.example:3128";
    let config = check.scratch.path("proxy-npmrc").display().to_string();
    let run = |written: &str, env: &[(&str, &str)]| {
        fs::write(&config, written).unwrap();
        check.run_as(&script, &["--registry", &address, "--userconfig", &config], &[], env)
    };
    let said_of = |came: (i32, String), setting: &str| {
        let (code, said) = came;
        assert_eq!(code, 0, "{said}");
        let line = format!("verify: a proxy is set ({setting}); this look does not go through it");
        assert!(said.contains(&line), "{said}");
        // The address may hold a password.
        assert!(!said.contains("fake-word") && !said.contains("proxy.example"), "{said}");
    };
    for variable in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "npm_config_https_proxy",
        "npm_config_proxy",
    ] {
        said_of(run("", &[(variable, proxy)]), variable);
    }
    for key in ["https-proxy", "proxy"] {
        said_of(run(&format!("fund=false\n{key} = {proxy}\n"), &[]), &format!("{key} in {config}"));
    }
    for unset in ["proxy=\n", "https-proxy=null\n", "# proxy=x\nnoproxy=x\n"] {
        let (code, said) = run(unset, &[]);
        assert_eq!(code, 0, "{said}");
        assert!(!said.contains("a proxy is set"), "{unset}: {said}");
    }
}

#[test]
fn a_launcher_that_does_not_name_exactly_the_builds_is_not_published() {
    let (Some(node), Some(npm)) = (optional_program("node"), optional_program("npm")) else { return };
    let check = RegistryCheck::new(&node, &npm);
    check.holds_what_was_built();
    let manifest = check.folder("tenawa").join("package.json");
    let written = fs::read_to_string(&manifest).unwrap();
    let launcher = |change: &dyn Fn(&mut Value), sentence: &str| {
        let mut launcher: Value = serde_json::from_str(&written).unwrap();
        change(&mut launcher);
        fs::write(&manifest, launcher.to_string()).unwrap();
        check.pack("tenawa");
        // (`npm pack` names the file after what the manifest says.)
        let (name, version) = (launcher["name"].as_str().unwrap(), launcher["version"].as_str().unwrap());
        let written = check.scratch.path(&format!("tgz/{name}-{version}.tgz"));
        fs::rename(written, check.file("tenawa")).unwrap();
        check.refused(1, sentence);
    };
    let windows = "tenawa-win32-x64";
    launcher(
        &|launcher| {
            launcher["optionalDependencies"].as_object_mut().unwrap().remove(windows);
        },
        "the launcher does not name tenawa-win32-x64@",
    );
    launcher(
        &|launcher| launcher["optionalDependencies"][windows] = Value::from("0.0.1"),
        "the launcher does not name tenawa-win32-x64@",
    );
    launcher(
        &|launcher| launcher["optionalDependencies"]["tenawa-other"] = Value::from(VERSION),
        "the launcher names tenawa-other, which platforms.js does not",
    );
    launcher(&|launcher| launcher["version"] = Value::from("0.0.1"), "holds tenawa 0.0.1, not tenawa");
    launcher(&|launcher| launcher["name"] = Value::from("tenawb"), "not tenawa");
    fs::write(&manifest, &written).unwrap();

    // Another table of builds than the one of this checkout.
    let table = check.folder("tenawa").join("lib/platforms.js");
    let carried = fs::read_to_string(&table).unwrap();
    fs::write(&table, format!("{carried}// changed\n")).unwrap();
    check.pack("tenawa");
    check.refused(1, "does not carry the platforms.js of this checkout");
    fs::write(&table, carried).unwrap();
    check.pack("tenawa");
    assert_eq!(check.verify().0, 0);

    // A file that is not there.
    for name in [windows, "tenawa"] {
        let kept = fs::read(check.file(name)).unwrap();
        fs::remove_file(check.file(name)).unwrap();
        check.refused(1, &format!("there is no {}", check.file(name).display()));
        fs::write(check.file(name), kept).unwrap();
    }

    // A table that lists nothing, or less than dist/ builds, is no list to compare by.
    let copy = check.scratch.path("copy");
    fs::create_dir_all(copy.join("tenawa/lib")).unwrap();
    fs::copy(root().join("dist/npm/verify.js"), copy.join("verify.js")).unwrap();
    for (count, sentence) in
        [(0, "names no platform package"), (4, "names 4 platform packages, and dist/ builds 5")]
    {
        let rows: Vec<String> =
            PLATFORM_PACKAGES[..count].iter().map(|name| format!("{{ package: \"{name}\" }}")).collect();
        let module = format!("module.exports = {{ PLATFORMS: [{}] }};\n", rows.join(", "));
        fs::write(copy.join("tenawa/lib/platforms.js"), module).unwrap();
        let (code, said) = check.run(&copy.join("verify.js"), &["--registry", &check.server.address]);
        assert_eq!(code, 1, "{count}: {said}");
        assert!(said.contains(sentence), "{count}: {said}");
    }
}

#[test]
fn a_file_left_from_an_earlier_assembly_is_not_the_one_to_publish() {
    let (Some(node), Some(npm)) = (optional_program("node"), optional_program("npm")) else { return };
    let check = RegistryCheck::new(&node, &npm);
    let assembled = check.scratch.path(&format!("cwd/npm-{VERSION}")).display().to_string();
    let compare = || {
        check.run(
            &root().join("dist/npm/verify.js"),
            &["--assembled", &assembled, "--registry", &check.server.address],
        )
    };
    let same = || {
        let (code, said) = compare();
        assert_eq!(code, 0, "{said}");
        assert!(said.contains("The 6 files hold the packages assembled in"), "{said}");
        assert!(!said.contains("may be published"), "{said}");
    };
    same();
    // A Finder's file in a folder is nothing `npm pack` takes.
    fs::write(check.folder("tenawa-linux-x64").join(".DS_Store"), "x").unwrap();
    same();
    let other = |name: &str, inside: &str| {
        let (code, said) = compare();
        assert_eq!(code, 1, "{said}");
        let sentence = format!("{name}-{VERSION}.tgz does not hold what");
        assert!(said.contains(&sentence) && said.contains(&format!("({inside})")), "{said}");
        assert!(said.contains("delete "), "{said}");
    };
    // The program, the manifest, the launcher: each as this run assembled it, or not.
    for (name, inside) in [
        ("tenawa-win32-x64", "bin/tenawa.exe"),
        ("tenawa-darwin-arm64", "bin/tenawa"),
        ("tenawa-linux-x64", "package.json"),
        ("tenawa", "README.md"),
    ] {
        let file = check.folder(name).join(inside);
        let kept = fs::read(&file).unwrap();
        let mut changed = kept.clone();
        changed.push(b'\n');
        fs::write(&file, changed).unwrap();
        other(name, inside);
        // Gone from the folder, and still in the file.
        fs::remove_file(&file).unwrap();
        other(name, inside);
        fs::write(&file, kept).unwrap();
        same();
    }
    // In the folder, and not in the file.
    let added = check.folder("tenawa-darwin-x64").join("bin/another");
    fs::write(&added, "x").unwrap();
    other("tenawa-darwin-x64", "bin/another");
    fs::remove_file(&added).unwrap();
    // No folder at all.
    let (code, said) = check.run(&root().join("dist/npm/verify.js"), &["--assembled", "nowhere"]);
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("Assemble the packages first"), "{said}");
    // None of this asks the registry anything.
    assert_eq!(check.server.requests(), Vec::<String>::new());
}

/// The bytes of standard base64.
fn from_base64(words: &str) -> Vec<u8> {
    const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut bytes, mut held, mut bits) = (Vec::new(), 0u32, 0);
    for letter in words.chars().filter(|letter| *letter != '=') {
        held = (held << 6) | LETTERS.find(letter).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
        }
    }
    bytes
}

/// A registry on this computer that takes what `npm publish` sends and gives it back as the
/// record of the package. It is nothing but that: no login is looked at, and nothing is passed on.
fn throwaway_registry() -> (String, Arc<Mutex<std::collections::BTreeMap<String, Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let held = Arc::new(Mutex::new(std::collections::BTreeMap::<String, Value>::new()));
    let kept = Arc::clone(&held);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            let head = text(&head);
            let mut words = head.split_whitespace();
            let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
            let length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, value)| value.trim().parse().unwrap());
            let mut body = vec![0u8; length];
            if stream.read_exact(&mut body).is_err() {
                continue;
            }
            let name = path.trim_start_matches('/').split('?').next().unwrap().to_string();
            let (status, answer) = if method == "PUT" {
                kept.lock().unwrap().insert(name, serde_json::from_slice(&body).unwrap());
                ("201 Created", "{}".to_string())
            } else {
                match kept.lock().unwrap().get(&name) {
                    Some(record) => ("200 OK", record.to_string()),
                    None => ("404 Not Found", "{}".to_string()),
                }
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    (address, held)
}

#[test]
fn publishing_a_file_keeps_the_integrity_of_the_file() {
    let (Some(node), Some(npm)) = (optional_program("node"), optional_program("npm")) else { return };
    let check = RegistryCheck::new(&node, &npm);
    let (registry, held) = throwaway_registry();
    let config = check.scratch.path("npmrc");
    let host = registry.trim_start_matches("http:");
    fs::write(&config, format!("{host}/:_authToken=not-a-real-token\n")).unwrap();
    for (name, _) in &check.built {
        let published = check
            .with_the_registry(&npm)
            .arg("publish")
            .arg(check.file(name))
            .args(["--access", "public", "--ignore-scripts", "--registry", &registry, "--userconfig"])
            .arg(&config)
            .current_dir(check.folder(name))
            .output()
            .unwrap();
        assert!(published.status.success(), "{name}: {}", text(&published.stderr));
    }
    for (name, integrity) in &check.built {
        let record = held.lock().unwrap()[name].clone();
        assert_eq!(record["versions"][VERSION]["dist"]["integrity"], Value::from(integrity.clone()));
        let attached = record["_attachments"].as_object().unwrap().values().next().unwrap();
        assert_eq!(from_base64(attached["data"].as_str().unwrap()), fs::read(check.file(name)).unwrap());
    }
    let (code, said) = check.verify_at(&registry);
    assert_eq!(code, 0, "{said}");
}

/// The last version published without a Windows package.
const LAST_VERSION_WITHOUT_WINDOWS: &str = "0.2.1";

/// The READMEs go into the npm package as they are, so what they say of Windows has to be true
/// of the version that carries them. Up to `LAST_VERSION_WITHOUT_WINDOWS` there is no Windows
/// package; a later version of a launcher that names one has one.
#[test]
fn the_readmes_say_there_is_no_windows_package_until_a_version_carries_one() {
    let number = |version: &str| -> Vec<u32> {
        version.split(['-', '+']).next().unwrap().split('.').map(|part| part.parse().unwrap()).collect()
    };
    let table = fs::read_to_string(root().join("dist/npm/tenawa/lib/platforms.js")).unwrap();
    let published_with_windows =
        table.contains("os: \"win32\"") && number(VERSION) > number(LAST_VERSION_WITHOUT_WINDOWS);
    // Each README says it in two places.
    for (file, none) in [
        ("README.md", "There is no package for Windows."),
        ("README.md", "There is no Windows package or install script"),
        ("README.ko.md", "윈도우용 꾸러미는 없습니다."),
        ("README.ko.md", "윈도우용 꾸러미와 설치 스크립트는 없습니다"),
    ] {
        let said = fs::read_to_string(root().join(file)).unwrap().contains(none);
        assert_eq!(
            said, !published_with_windows,
            "{file} and the npm packages of {VERSION} disagree about Windows (the sentence `{none}`)"
        );
    }
}

/// The five archives and their combined list: the real program for this
/// computer, a stand-in for the others (Windows too).
fn release_folder(scratch: &Scratch) -> PathBuf {
    let fake = scratch.executable("built/tenawa", FAKE_PROGRAM);
    let archives = scratch.path("archives");
    for target in NPM_TARGETS.into_iter().filter(|target| *target != host_target()) {
        assert!(scratch.pack(target, &fake, "archives").status.success());
    }
    for file in [archive(host_target()), format!("{}.sha256", archive(host_target()))] {
        fs::copy(packed_program().join(&file), archives.join(&file)).unwrap();
    }
    assert!(scratch.script("checksums.sh", &[archives.to_str().unwrap()]).status.success());
    archives
}

fn assemble(scratch: &Scratch, node: &Path, archives: &Path, out: &Path) -> Output {
    scratch
        .command(node)
        .arg(root().join("dist/npm/assemble.js"))
        .args(["--version", VERSION, "--archives"])
        .arg(archives)
        .arg("--out")
        .arg(out)
        .output()
        .unwrap()
}

fn json(file: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

#[test]
fn the_npm_packages_are_assembled_and_the_launcher_runs_the_program() {
    let Some(node) = optional_program("node") else { return };
    let scratch = Scratch::new();
    let archives = release_folder(&scratch);
    // The output folder has the shape of a `node_modules` folder after an install.
    let modules = scratch.path("installed/node_modules");
    let output = assemble(&scratch, &node, &archives, &modules);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("Nothing was published."));

    let main = json(&modules.join("tenawa/package.json"));
    assert_eq!(main["name"], "tenawa");
    assert_eq!(main["version"], VERSION);
    assert_eq!(main["bin"]["tenawa"], "bin/tenawa.js");
    assert!(main.get("private").is_none(), "the assembled package can be published");
    assert_eq!(main["optionalDependencies"].as_object().unwrap().len(), NPM_TARGETS.len());
    assert!(main.get("os").is_none() && main.get("cpu").is_none(), "the launcher installs anywhere");
    for file in ["LICENSE", "THIRD-PARTY-NOTICES.md", "README.md", "bin/tenawa.js", "lib/platforms.js"] {
        assert!(modules.join("tenawa").join(file).is_file(), "{file}");
    }
    for (package, version) in main["optionalDependencies"].as_object().unwrap() {
        assert_eq!(version, VERSION, "{package} is pinned to the same version");
        let folder = modules.join(package);
        let manifest = json(&folder.join("package.json"));
        assert_eq!(manifest["name"], package.as_str());
        assert_eq!(manifest["version"], VERSION);
        assert_eq!(manifest["license"], "Apache-2.0");
        let (os, cpu) = (manifest["os"][0].as_str().unwrap(), manifest["cpu"][0].as_str().unwrap());
        assert_eq!(*package, format!("tenawa-{os}-{cpu}"));
        // Windows alone needs the ending of the file name.
        let (inside, other) =
            if os == "win32" { ("bin/tenawa.exe", "bin/tenawa") } else { ("bin/tenawa", "bin/tenawa.exe") };
        assert_eq!(fs::metadata(folder.join(inside)).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(!folder.join(other).exists(), "{package}/{other}");
        for file in ["LICENSE", "THIRD-PARTY-NOTICES.md"] {
            assert!(folder.join(file).is_file(), "{package}/{file}");
        }
    }

    // The launcher starts the real program: same output, same exit code.
    let launcher = modules.join("tenawa/bin/tenawa.js");
    let through = scratch.command(&node).arg(&launcher).arg("--version").output().unwrap();
    assert!(through.status.success(), "{}", text(&through.stderr));
    assert_eq!(text(&through.stdout).trim(), format!("tenawa {VERSION}"));
    let direct = scratch.command(program()).arg("no-such-command").output().unwrap();
    let through = scratch.command(&node).arg(&launcher).arg("no-such-command").output().unwrap();
    assert!(!direct.status.success());
    assert_eq!(through.status.code(), direct.status.code());
    assert_eq!(text(&through.stderr), text(&direct.stderr));

    // Without the package for this computer the launcher says which one is missing.
    let alone = scratch.path("alone/node_modules/tenawa");
    fs::create_dir_all(alone.parent().unwrap()).unwrap();
    fs::rename(modules.join("tenawa"), &alone).unwrap();
    let output = scratch.command(&node).arg(alone.join("bin/tenawa.js")).arg("--version").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let complained = text(&output.stderr);
    assert!(complained.contains("is missing") && complained.contains("optional"), "{complained}");
}

#[test]
fn the_launcher_picks_the_package_by_platform_and_explains_the_rest() {
    let Some(node) = optional_program("node") else { return };
    let scratch = Scratch::new();
    let script = "const { locateProgram } = require(process.argv[1]); \
                  const [platform, arch] = process.argv.slice(2); \
                  console.log(JSON.stringify(locateProgram(platform, arch, (name) => `/found/${name}`)));";
    let locate = |platform: &str, arch: &str| {
        let output = scratch
            .command(&node)
            .args(["-e", script])
            .arg(root().join("dist/npm/tenawa/lib/platforms.js"))
            .args([platform, arch])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        serde_json::from_str::<Value>(&text(&output.stdout)).unwrap()
    };
    for (platform, arch, package) in [
        ("darwin", "arm64", "tenawa-darwin-arm64"),
        ("darwin", "x64", "tenawa-darwin-x64"),
        ("linux", "arm64", "tenawa-linux-arm64"),
        ("linux", "x64", "tenawa-linux-x64"),
    ] {
        assert_eq!(locate(platform, arch)["path"], format!("/found/{package}/bin/tenawa"));
    }
    assert_eq!(locate("win32", "x64")["path"], "/found/tenawa-win32-x64/bin/tenawa.exe");
    for (platform, arch, sentence) in [
        ("win32", "arm64", "no build for this computer (win32 arm64)"),
        ("win32", "ia32", "no build for this computer (win32 ia32)"),
        ("freebsd", "x64", "no build for this computer (freebsd x64)"),
        ("linux", "riscv64", "no build for this computer (linux riscv64)"),
        ("darwin", "ia32", "no build for this computer (darwin ia32)"),
    ] {
        let found = locate(platform, arch);
        assert!(found.get("path").is_none(), "{platform} {arch}");
        assert!(found["message"].as_str().unwrap().contains(sentence), "{found}");
    }
    // A Windows computer without a build is told the way that works there.
    let windows = locate("win32", "arm64")["message"].as_str().unwrap().to_string();
    assert!(windows.contains("Inside WSL, npm installs the Linux build"), "{windows}");
    assert!(windows.contains("The build for Windows is for x64 only."), "{windows}");
    let other = locate("freebsd", "x64")["message"].as_str().unwrap().to_string();
    assert!(!other.contains("WSL"), "{other}");
}

/// Run before the launcher (`node -r`): says which computer this is, puts a
/// stand-in in the place of the program, sends the launcher the signals of
/// Ctrl+C, Ctrl+Break, a closing window and `kill`, prints what the stand-in
/// was asked to do and ends it with exit code 7.
const PRETEND: &str = r#"
const childProcess = require("node:child_process");
const { EventEmitter } = require("node:events");
Object.defineProperty(process, "platform", { value: process.env.PRETEND_PLATFORM });
Object.defineProperty(process, "arch", { value: "x64" });
childProcess.spawn = () => {
  const child = new EventEmitter();
  const killed = [];
  child.kill = (signal) => killed.push(signal);
  setImmediate(() => {
    const listening = [];
    for (const signal of ["SIGINT", "SIGBREAK", "SIGTERM", "SIGHUP"]) {
      if (process.listenerCount(signal) > 0) {
        listening.push(signal);
        process.emit(signal, signal);
      }
    }
    console.log(JSON.stringify({ listening, killed }));
    child.emit("exit", 7, null);
  });
  return child;
};
"#;

/// Runs the launcher as on `platform`, with stand-ins (see `PRETEND`), and
/// returns what it printed. The launcher passes the exit code 7 on.
fn launched_as_on(node: &Path, platform: &str) -> Value {
    let scratch = Scratch::new();
    let modules = scratch.path("node_modules");
    for part in ["bin/tenawa.js", "lib/platforms.js"] {
        let to = modules.join("tenawa").join(part);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(root().join("dist/npm/tenawa").join(part), to).unwrap();
    }
    // Both names, so that these tests are about signals and not about which file is picked.
    let placed = modules.join(format!("tenawa-{platform}-x64/bin"));
    fs::create_dir_all(&placed).unwrap();
    for program in ["tenawa", "tenawa.exe"] {
        fs::write(placed.join(program), "").unwrap();
    }
    let pretend = scratch.path("pretend.js");
    fs::write(&pretend, PRETEND).unwrap();
    let output = scratch
        .command(node)
        .env("PRETEND_PLATFORM", platform)
        .arg("-r")
        .arg(pretend)
        .arg(modules.join("tenawa/bin/tenawa.js"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{platform}: {}", text(&output.stderr));
    serde_json::from_str(&text(&output.stdout)).unwrap()
}

#[test]
fn on_windows_the_launcher_waits_through_ctrl_c_and_passes_no_signal_on() {
    let Some(node) = optional_program("node") else { return };
    let said = launched_as_on(&node, "win32");
    // It listens, so that Node does not end it, and it kills nothing.
    assert_eq!(said["listening"], serde_json::json!(["SIGINT", "SIGBREAK", "SIGHUP"]), "{said}");
    assert_eq!(said["killed"], serde_json::json!([]), "{said}");
}

#[test]
fn on_macos_and_linux_the_launcher_passes_its_signals_on_to_the_program() {
    let Some(node) = optional_program("node") else { return };
    for platform in ["darwin", "linux"] {
        let said = launched_as_on(&node, platform);
        let signals = serde_json::json!(["SIGINT", "SIGTERM", "SIGHUP"]);
        assert_eq!(said["listening"], signals, "{said}");
        assert_eq!(said["killed"], signals, "{said}");
    }
}

#[test]
fn a_missing_package_names_its_causes_and_no_command_of_the_launcher() {
    let Some(node) = optional_program("node") else { return };
    let scratch = Scratch::new();
    let script = "const { locateProgram } = require(process.argv[1]); \
                  const [platform] = process.argv.slice(2); \
                  console.log(locateProgram(platform, 'x64', () => { throw new Error('not there'); }).message);";
    let missing = |platform: &str| {
        let output = scratch
            .command(&node)
            .args(["-e", script])
            .arg(root().join("dist/npm/tenawa/lib/platforms.js"))
            .arg(platform)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stdout)
    };
    let windows = missing("win32");
    for part in ["tenawa-win32-x64 is missing", "--omit=optional", "registry"] {
        assert!(windows.contains(part), "the message lacks `{part}`: {windows}");
    }
    // The words for macOS and Linux are the ones they were.
    let linux = missing("linux");
    assert!(linux.contains("--omit=optional") && !linux.contains("registry"), "{linux}");

    // Without its program the launcher can run no command, so the advice must not go through
    // it: apart from these words, `tenawa` is not in the message.
    for (message, package) in [(windows, "tenawa-win32-x64"), (linux, "tenawa-linux-x64")] {
        let mut rest = message.clone();
        for words in [
            "tenawa is installed without its program",
            package,
            "Install tenawa again",
            "npm install -g tenawa",
        ] {
            rest = rest.replace(words, "");
        }
        assert!(!rest.contains("tenawa"), "the advice goes through the launcher: {message}");
    }
}

#[test]
fn assembling_refuses_an_archive_that_does_not_match_the_checksums() {
    let Some(node) = optional_program("node") else { return };
    let scratch = Scratch::new();
    let fake = scratch.executable("built/tenawa", FAKE_PROGRAM);
    for target in NPM_TARGETS {
        assert!(scratch.pack(target, &fake, "archives").status.success());
    }
    let archives = scratch.path("archives");
    assert!(scratch.script("checksums.sh", &[archives.to_str().unwrap()]).status.success());
    // The last build is changed after the list was written.
    let other = scratch.executable("built/other", "#!/bin/sh\necho changed\n");
    assert!(scratch.pack(WINDOWS_TARGET, &other, "archives").status.success());

    let out = scratch.path("packages");
    let output = assemble(&scratch, &node, &archives, &out);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("does not match SHA256SUMS"), "{}", text(&output.stderr));
    assert!(!out.exists(), "nothing was written");
}

#[test]
fn assembling_refuses_a_release_without_the_windows_build() {
    let Some(node) = optional_program("node") else { return };
    let scratch = Scratch::new();
    let archives = release_folder(&scratch);
    // The list still has its line; the archive is gone.
    fs::remove_file(archives.join(archive(WINDOWS_TARGET))).unwrap();
    let out = scratch.path("packages");
    let output = assemble(&scratch, &node, &archives, &out);
    assert_eq!(output.status.code(), Some(1));
    let complained = text(&output.stderr);
    assert!(complained.contains(&archive(WINDOWS_TARGET)), "{complained}");
    assert!(complained.contains("is missing"), "{complained}");
    assert!(!out.exists(), "nothing was written");
}

// ---------------------------------------------------------------------------
// One list of builds, and a workflow that only builds
// ---------------------------------------------------------------------------

/// `file` names every one of `builds` and no other build.
fn assert_names_exactly(file: &str, builds: &[&str]) {
    let content = fs::read_to_string(root().join(file)).unwrap();
    for target in builds {
        assert!(content.contains(target), "{file} does not name {target}");
    }
    // Every Rust target name in the file is one of them.
    for word in content.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
        let word = word.strip_prefix("tenawa-").unwrap_or(word);
        if word.ends_with("-apple-darwin") || word.contains("-linux-") || word.contains("-windows-") {
            assert!(builds.contains(&word), "{file} names {word}, which is not a build it may name");
        }
    }
}

#[test]
fn the_formula_names_exactly_four_builds() {
    for file in ["dist/homebrew/tenawa.rb", "xtask/src/formula.rs"] {
        assert_names_exactly(file, &TARGETS);
    }
}

#[test]
fn the_release_workflow_builds_the_four_builds_and_the_windows_build() {
    assert_names_exactly(".github/workflows/release.yml", &NPM_TARGETS);
}

/// The lines of a workflow without comment lines, each trimmed.
fn workflow_lines(file: &str) -> Vec<String> {
    fs::read_to_string(root().join(file))
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// Where `wanted` is in `lines`, as a whole line.
fn at(file: &str, lines: &[String], wanted: &str) -> usize {
    lines.iter().position(|line| line == wanted).unwrap_or_else(|| panic!("{file}: no line `{wanted}`"))
}

#[test]
fn both_windows_builds_carry_the_c_runtime_inside() {
    for file in [".github/workflows/release.yml", ".github/workflows/windows-build.yml"] {
        let lines = workflow_lines(file);
        at(file, &lines, r#"CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: "-C target-feature=+crt-static""#);
    }
}

/// The lines of one job of a workflow, indented as written, comment and empty lines left out.
fn job_lines(file: &str, job: &str) -> Vec<String> {
    let workflow = fs::read_to_string(root().join(file)).unwrap();
    let mut lines = workflow
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .skip_while(|line| *line != format!("  {job}:"));
    assert!(lines.next().is_some(), "{file}: no job `{job}`");
    lines.take_while(|line| line.starts_with("    ")).map(str::to_string).collect()
}

/// The step `name` of those lines, trimmed: what stands before its `run:` line (the keys that say
/// when and how it runs) and the script after it.
fn step(lines: &[String], name: &str) -> (Vec<String>, Vec<String>) {
    let lines: Vec<&str> = lines.iter().map(|line| line.trim()).collect();
    let start = lines
        .iter()
        .position(|line| *line == format!("- name: {name}"))
        .unwrap_or_else(|| panic!("no step `{name}`"));
    let body: Vec<String> = lines[start + 1..]
        .iter()
        .take_while(|line| !line.starts_with("- "))
        .map(|line| line.to_string())
        .collect();
    let run = body.iter().position(|line| line == "run: |").unwrap_or_else(|| panic!("{name}: no `run: |`"));
    (body[..run].to_vec(), body[run + 1..].to_vec())
}

const IMPORTS_STEP: &str = "The built program imports no Visual C++ runtime";
const VERSION_STEP: &str = "The built program reports the version";
const CHECKSUMS_STEP: &str = "Check every archive against its checksum and list them together";
const RELEASE: &str = ".github/workflows/release.yml";
const WINDOWS_BUILD: &str = ".github/workflows/windows-build.yml";

/// The script that reads what the built program imports. Every line: an `exit 0` put anywhere
/// in front of the checks would leave each of them in place and none of them run.
fn imports_script(program: &str) -> Vec<String> {
    [
        r#"$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe""#,
        r#"$dumpbin = & $vswhere -latest -products * -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1"#,
        r#"if (-not $dumpbin) { Write-Output "::error::dumpbin was not found"; exit 1 }"#,
        r#"$said = & $dumpbin /nologo /dependents "PROGRAM""#,
        r#"if ($LASTEXITCODE -ne 0) { Write-Output "::error::dumpbin ended with $LASTEXITCODE"; exit 1 }"#,
        r#"$names = @($said | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '^\S+\.dll$' })"#,
        r#"$names | ForEach-Object { Write-Output "imports: $_" }"#,
        // A list that was not read must not pass as a list without the runtime.
        r#"if ($names -notcontains 'KERNEL32.dll') { Write-Output "::error::the import list was not read"; exit 1 }"#,
        r#"$runtime = @($names | Where-Object { $_ -match '^(VCRUNTIME|MSVCP)' })"#,
        r#"if ($runtime.Count -gt 0) { Write-Output "::error::the program imports $($runtime -join ', ')"; exit 1 }"#,
    ]
    .iter()
    .map(|line| line.replace("PROGRAM", program))
    .collect()
}

#[test]
fn both_windows_builds_refuse_a_program_that_imports_the_c_runtime() {
    for (file, program) in
        [(RELEASE, r"target\$env:TARGET\release\tenawa.exe"), (WINDOWS_BUILD, r"target\release\tenawa.exe")]
    {
        let lines = job_lines(file, "build");
        assert_eq!(step(&lines, IMPORTS_STEP).1, imports_script(program), "{file}");
        // It reads the program that was built, before anything is made of it.
        let at = |wanted: &dyn Fn(&str) -> bool| lines.iter().position(|line| wanted(line.trim()));
        let built = at(&|line| line.starts_with("run: cargo build ")).expect("a build");
        let read = at(&|line| line == format!("- name: {IMPORTS_STEP}")).expect("the step");
        let kept = at(&|line| line.contains("sh dist/pack.sh") || line.contains("upload-artifact"))
            .expect("the program is kept");
        assert!(built < read && read < kept, "{file}: the step is between the build and what keeps it");
    }
}

#[test]
fn the_windows_steps_of_the_release_build_run_on_the_windows_build() {
    let lines = job_lines(RELEASE, "build");
    let only_windows = "if: runner.os == 'Windows'";
    assert_eq!(step(&lines, IMPORTS_STEP).0, [only_windows, "shell: pwsh"], "the import check");
    assert_eq!(step(&lines, VERSION_STEP).0, [only_windows], "the version of the Windows program");
}

#[test]
fn the_import_check_of_the_windows_build_always_runs() {
    let lines = job_lines(WINDOWS_BUILD, "build");
    assert_eq!(step(&lines, IMPORTS_STEP).0, ["shell: pwsh"], "{WINDOWS_BUILD}");
    for line in workflow_lines(WINDOWS_BUILD) {
        assert!(!line.trim_start_matches("- ").starts_with("if:"), "{WINDOWS_BUILD}: `{line}`");
    }
}

/// What the release build does on Windows that it does not need to say elsewhere.
#[test]
fn the_release_workflow_can_build_on_windows() {
    let lines = workflow_lines(RELEASE);
    // The install script refuses on Windows, so that step is left out there.
    let row = at(RELEASE, &lines, "- target: x86_64-pc-windows-msvc");
    assert_eq!(lines[row + 1..row + 4], ["os: windows-latest", "runs_here: false", "suffix: .exe"]);
    // jq on Windows may end a line with CRLF.
    assert!(
        lines.iter().any(|line| line.starts_with("actual=") && line.ends_with(r#"| tr -d '\r')""#)),
        "{RELEASE}: the version that is compared keeps a CR"
    );
    at(RELEASE, &lines, r#"run: sh dist/pack.sh "$TARGET" "target/$TARGET/release/tenawa$SUFFIX" out"#);
    assert_eq!(
        step(&job_lines(RELEASE, "build"), VERSION_STEP).1,
        [
            r#"reported="$("target/$TARGET/release/tenawa.exe" --version)""#,
            r#"if [ "$reported" != "tenawa $VERSION" ]; then"#,
            r#"echo "::error::the built program reports '$reported', not 'tenawa $VERSION'""#,
            "exit 1",
            "fi",
        ]
    );
}

// What makes the release build red, from the builds to the files it keeps.

#[test]
fn the_release_collect_fails_when_the_checksum_script_fails() {
    // The script of the step is these two lines under the shell GitHub runs them with (`bash -e`),
    // which ends at the first one that fails.
    let collect = job_lines(RELEASE, "collect");
    assert_eq!(step(&collect, CHECKSUMS_STEP).1, ["sh dist/checksums.sh out", "cat out/SHA256SUMS"]);
    for line in &collect {
        let line = line.trim().trim_start_matches("- ");
        assert!(!line.starts_with("shell:") && !line.starts_with("defaults:"), "collect: `{line}`");
    }
    let workflow = fs::read_to_string(root().join(RELEASE)).unwrap();
    assert!(!workflow.lines().any(|line| line.starts_with("defaults:")), "a shell for every job");
}

#[test]
fn the_release_collect_runs_only_when_every_build_passed() {
    let collect = job_lines(RELEASE, "collect");
    assert!(collect.iter().any(|line| line == "    needs: build"), "collect waits for the builds");
    for line in &collect {
        assert!(!line.trim().trim_start_matches("- ").starts_with("if:"), "collect: `{}`", line.trim());
    }
}

#[test]
fn a_failed_step_or_job_of_the_release_build_does_not_count_as_passed() {
    for line in workflow_lines(RELEASE) {
        assert!(!line.contains("continue-on-error"), "{RELEASE}: `{line}`");
    }
}

#[test]
fn no_command_of_the_release_build_swallows_a_failure() {
    for line in job_lines(RELEASE, "build") {
        let line = line.trim();
        for swallows in ["||", "set +e", "; true", "exit 0"] {
            assert!(!line.contains(swallows), "{RELEASE}: `{line}` holds `{swallows}`");
        }
        if let Some(shell) = line.trim_start_matches("- ").strip_prefix("shell:") {
            assert!(["bash", "pwsh"].contains(&shell.trim()), "{RELEASE}: `{line}` may drop `-e`");
        }
    }
}

#[test]
fn no_step_of_the_release_build_runs_after_a_failure() {
    for line in job_lines(RELEASE, "build") {
        let line = line.trim().trim_start_matches("- ");
        if line.starts_with("if:") {
            for status in ["always(", "failure(", "cancelled("] {
                assert!(!line.contains(status), "{RELEASE}: `{line}`");
            }
        }
    }
}

#[test]
fn the_install_script_has_exactly_the_four_builds() {
    // It writes no whole name: it joins a processor to one of two systems.
    let script = fs::read_to_string(root().join("dist/install.sh")).unwrap();
    for part in ["apple-darwin", "unknown-linux-musl"] {
        assert!(script.contains(part), "dist/install.sh has no {part}");
    }
    assert!(!script.contains("-windows-"), "dist/install.sh names a Windows build");
}

#[test]
fn the_npm_path_names_the_four_builds_and_the_windows_build() {
    for file in ["dist/pack.sh", "dist/checksums.sh", "dist/npm/tenawa/lib/platforms.js"] {
        assert_names_exactly(file, &NPM_TARGETS);
    }
}

/// What every workflow of this repository that does real work must be, read
/// from its text alone (nothing is run): the only trigger is a person pressing
/// the button, the permission is reading the repository, and no line of code
/// sends anything out. Returns the code of the workflow, lower-cased, without
/// its comment lines.
fn assert_a_button_that_reads_and_publishes_nothing(file: &str) -> String {
    assert_a_button_that_reads(file, &BUTTON_FORBIDDEN_WORDS)
}

/// The checks of `assert_a_button_that_reads_and_publishes_nothing` with the list of forbidden
/// words given: `npm-try.yml` installs a package, so it may hold the word `npm ` that the list of
/// the other buttons keeps out (its own test looks at every word that follows it).
fn assert_a_button_that_reads(file: &str, forbidden_words: &[&str]) -> String {
    let workflow = fs::read_to_string(root().join(file)).unwrap();
    let code: Vec<&str> = workflow.lines().filter(|line| !line.trim_start().starts_with('#')).collect();

    // The only trigger is a person pressing the button.
    let start =
        code.iter().position(|line| *line == "on:").unwrap_or_else(|| panic!("{file}: an `on:` block"));
    let triggers: Vec<&str> = code[start + 1..]
        .iter()
        .take_while(|line| line.starts_with(' ') || line.is_empty())
        .filter(|line| line.starts_with("  ") && !line.starts_with("   "))
        .copied()
        .collect();
    assert_eq!(triggers, ["  workflow_dispatch:"], "{file}: the only trigger");

    // It may read the repository and nothing more: one `permissions:` block, at
    // the top, that holds `contents: read` and nothing else (none in a job), and
    // no value `write` anywhere, quoted or not.
    let blocks: Vec<usize> =
        (0..code.len()).filter(|n| code[*n].trim_start().starts_with("permissions:")).collect();
    assert_eq!(blocks.len(), 1, "{file}: exactly one `permissions:`, at the top");
    assert_eq!(code[blocks[0]], "permissions:", "{file}: the `permissions:` block starts at the top");
    let entries: Vec<&str> = code[blocks[0] + 1..]
        .iter()
        .copied()
        .take_while(|line| line.trim().is_empty() || line.starts_with(' '))
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(entries, ["  contents: read"], "{file}: read-only permissions");
    for line in &code {
        for (at, _) in line.match_indices(':') {
            let value = line[at + 1..].trim_start().trim_start_matches(['\'', '"']).to_lowercase();
            assert!(!value.starts_with("write"), "{file}: a value `write` in `{}`", line.trim());
        }
    }
    // It runs no publishing command.
    let text = code.join("\n").to_lowercase();
    for forbidden in forbidden_words {
        assert!(!text.contains(forbidden), "{file} must not contain `{forbidden}`");
    }
    text
}

/// What no workflow that starts by hand may contain: the words of publishing, of secrets, of
/// writing rights, and `token` (so that `windows-probe.yml` reads the kind of rights a process
/// has through `whoami /groups` and `IsInRole`, never through an API of that name).
const BUTTON_FORBIDDEN_WORDS: [&str; 13] = [
    ": write",
    "secrets.",
    "secrets:",
    "publish",
    "gh release",
    "action-gh-release",
    "create-release",
    "git push",
    "git tag",
    "brew ",
    "npm ",
    "cargo login",
    "token",
];

#[test]
fn the_release_and_first_run_workflows_start_by_hand_and_publish_nothing() {
    let release = assert_a_button_that_reads_and_publishes_nothing(".github/workflows/release.yml");
    // The packing and the checksums go through the scripts the tests run.
    assert!(release.contains("sh dist/pack.sh"), "packs through dist/pack.sh");
    assert!(release.contains("sh dist/checksums.sh"), "lists through dist/checksums.sh");

    // `first-run.yml` installs the package of the registry and two agents, so it may hold the word
    // `npm `: it has its own test, which keeps every other word of the list out of it.
    assert_a_button_that_reads_and_publishes_nothing(".github/workflows/windows-probe.yml");
}

/// `windows-build.yml` is a button that only builds: one Windows computer, a time limit on every
/// job, the one file kept for one day, and no engine fetched or started (decision 0107).
#[test]
fn the_windows_build_workflow_starts_by_hand_builds_on_one_windows_computer_and_publishes_nothing() {
    let file = ".github/workflows/windows-build.yml";
    let text = assert_a_button_that_reads_and_publishes_nothing(file);
    let lines: Vec<&str> = text.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();

    // Exactly one computer, named outright.
    let runs_on: Vec<&str> =
        lines.iter().copied().filter(|line| line.trim_start().starts_with("runs-on:")).collect();
    assert_eq!(runs_on.len(), 1, "{file}: exactly one `runs-on:`");
    assert_eq!(runs_on[0].trim(), "runs-on: windows-latest", "{file}: the computer");

    // Every job (a line at the indentation of the first line under `jobs:`) has a time limit.
    let jobs_at = lines.iter().position(|line| *line == "jobs:").expect("a `jobs:` block");
    let rest: Vec<&str> = lines[jobs_at + 1..]
        .iter()
        .copied()
        .take_while(|line| line.trim().is_empty() || indent(line) > 0)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let job_indent = indent(rest.first().expect("a job"));
    let mut jobs = 0;
    for (n, line) in rest.iter().enumerate().filter(|(_, line)| indent(line) == job_indent) {
        jobs += 1;
        let body: Vec<&str> =
            rest[n + 1..].iter().copied().take_while(|line| indent(line) > job_indent).collect();
        let key_indent = body.first().map_or(job_indent + 2, |line| indent(line));
        let limit = body
            .iter()
            .find_map(|line| {
                (indent(line) == key_indent)
                    .then(|| line.trim_start().strip_prefix("timeout-minutes:"))
                    .flatten()
            })
            .unwrap_or_else(|| panic!("{file}: the job {} has no `timeout-minutes`", line.trim()));
        let minutes: u32 =
            limit.trim().parse().unwrap_or_else(|_| panic!("{file}: `{limit}` is not a number of minutes"));
        assert!(
            (1..=30).contains(&minutes),
            "{file}: the job {} may run {minutes} minutes; the limit is 30",
            line.trim()
        );
    }
    assert_eq!(jobs, 1, "{file}: one job");

    // It builds the program the way the release does, and keeps the one file for one day.
    assert!(
        lines.iter().any(|line| line.trim_start().trim_start_matches("run: ")
            == "cargo build --release --locked -p tenawa"),
        "{file}: the build line"
    );
    assert_eq!(text.matches("upload-artifact").count(), 1, "{file}: one upload");
    let kept: Vec<&str> =
        lines.iter().copied().filter(|line| line.trim_start().starts_with("retention-days:")).collect();
    assert_eq!(kept.len(), 1, "{file}: one `retention-days:`");
    assert_eq!(kept[0].trim(), "retention-days: 1", "{file}: kept for one day");
    assert!(text.contains("path: target/release/tenawa.exe"), "{file}: the one file");
    assert!(text.contains("if-no-files-found: error"), "{file}: a missing file is a failure");

    // It fetches and starts no engine.
    for forbidden in ["herdr", "server start", "server stop", "releases.herdr.dev"] {
        assert!(!text.contains(forbidden), "{file} must not contain `{forbidden}`");
    }
}

/// The four computers GitHub hands out that `first-run.yml` may name.
const FIRST_RUN_RUNNERS: [&str; 4] = ["ubuntu-latest", "ubuntu-24.04-arm", "macos-latest", "macos-15-intel"];

/// The computers `npm-try.yml` installs on: those four and Windows. `first-run.yml`, which runs
/// the real setup, stays on the four.
const NPM_TRY_RUNNERS: [&str; 5] = [
    FIRST_RUN_RUNNERS[0],
    FIRST_RUN_RUNNERS[1],
    FIRST_RUN_RUNNERS[2],
    FIRST_RUN_RUNNERS[3],
    "windows-latest",
];

#[test]
fn the_first_run_workflow_picks_among_four_named_computers_and_every_job_has_a_time_limit() {
    let file = ".github/workflows/first-run.yml";
    let workflow = fs::read_to_string(root().join(file)).unwrap();
    let code: Vec<&str> = workflow.lines().filter(|line| !line.trim_start().starts_with('#')).collect();
    let text = code.join("\n").to_lowercase();
    let indent = |line: &str| line.len() - line.trim_start().len();

    // The input that picks the computers is a choice from a fixed list: free
    // text could point the workflow at somebody's real computer.
    let at = code.iter().position(|line| line.trim() == "targets:").expect("an input `targets`");
    let block: Vec<&str> = code[at + 1..]
        .iter()
        .copied()
        .take_while(|line| line.trim().is_empty() || indent(line) > indent(code[at]))
        .collect();
    assert!(block.iter().any(|line| line.trim() == "type: choice"), "`targets` is a choice");
    assert!(!block.iter().any(|line| line.trim().starts_with("type: string")), "`targets` is not free text");
    let options_at = block.iter().position(|line| line.trim() == "options:").expect("a list of options");
    let options: Vec<&str> =
        block[options_at + 1..].iter().filter_map(|line| line.trim().strip_prefix("- ")).collect();
    assert!(options.len() >= 4, "`targets` lists its options: {options:?}");
    let default = block.iter().find_map(|line| line.trim().strip_prefix("default: ")).expect("a default");
    assert!(options.contains(&default), "the default `{default}` is one of {options:?}");

    // Every computer it names is one of the four, and all four are there; no
    // computer of somebody's own, no other image.
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')) {
        assert!(word != "self-hosted", "{file} names a self-hosted runner");
        if word.starts_with("ubuntu-") || word.starts_with("macos-") || word.starts_with("windows-") {
            assert!(
                FIRST_RUN_RUNNERS.contains(&word),
                "{file} names the computer `{word}`, which is not one of {FIRST_RUN_RUNNERS:?}"
            );
        }
    }
    for runner in FIRST_RUN_RUNNERS {
        assert!(text.contains(runner), "{file} does not name {runner}");
    }
    // The matrix is read, not only the words that look like images. Wherever a
    // key named `os` appears in the code, in any spelling (quoted, single
    // quoted, escaped, a space before the colon, a flow item or map, any case),
    // it must be written exactly `"os": "<name>"` with one of the four names:
    // the one form the matrix has, so that no other spelling can name another
    // computer. Words that only contain `os` (`runner.os`, `macOS`,
    // `RUNNER_OS`) are not keys.
    let mut os_values: Vec<String> = Vec::new();
    let bytes = text.as_bytes();
    for (at, _) in text.match_indices("os") {
        let word_start =
            at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || b"_-.".contains(&bytes[at - 1]));
        let after = text[at + 2..].trim_start_matches(['"', '\'', '\\']).trim_start();
        if !word_start || !after.starts_with(':') {
            continue;
        }
        let context = &text[at.saturating_sub(4)..(at + 40).min(text.len())];
        assert!(
            at >= 1
                && bytes[at - 1] == b'"'
                && (at < 2 || bytes[at - 2] != b'\\')
                && text[at + 2..].starts_with("\": \""),
            "{file}: a key `os` that is not written `\"os\": \"<name>\"`: `{}`",
            context.replace('\n', " ")
        );
        let value = &text[at + 6..];
        os_values.push(value[..value.find('"').expect("a closing quote")].to_string());
    }
    assert!(os_values.len() >= 4, "{file}: the matrix names its computers: {os_values:?}");
    for value in &os_values {
        assert!(
            FIRST_RUN_RUNNERS.contains(&value.as_str()),
            "{file}: the matrix names the computer `{value}`"
        );
    }
    let runs_on: Vec<&str> =
        code.iter().filter(|line| line.trim_start().starts_with("runs-on:")).copied().collect();
    assert!(!runs_on.is_empty(), "{file} runs somewhere");
    for line in &runs_on {
        let value = line.trim_start().trim_start_matches("runs-on:").trim();
        assert!(
            value == "${{ matrix.os }}" || FIRST_RUN_RUNNERS.contains(&value),
            "{file}: `{line}` names no computer of the list"
        );
    }

    // Every job has a time limit, and none is above 20 minutes. A job is any
    // line at the indentation of the first line under `jobs:` (a trailing
    // comment or a flow-style body does not hide it); each has `runs-on` (a
    // call of a reusable workflow has none) and no `secrets:`.
    let jobs_at = code.iter().position(|line| *line == "jobs:").expect("a `jobs:` block");
    let rest: Vec<&str> = code[jobs_at + 1..]
        .iter()
        .copied()
        .take_while(|line| line.trim().is_empty() || indent(line) > 0)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let job_indent = indent(rest.first().expect("a job"));
    let mut jobs = 0;
    for (n, line) in rest.iter().enumerate().filter(|(_, line)| indent(line) == job_indent) {
        jobs += 1;
        let body: Vec<&str> =
            rest[n + 1..].iter().copied().take_while(|line| indent(line) > job_indent).collect();
        let key_indent = body.first().map_or(job_indent + 2, |line| indent(line));
        let key = |name: &str| {
            body.iter().find_map(|line| {
                (indent(line) == key_indent).then(|| line.trim_start().strip_prefix(name)).flatten()
            })
        };
        assert!(key("runs-on:").is_some(), "{file}: the job {} has no `runs-on`", line.trim());
        let limit = key("timeout-minutes:")
            .unwrap_or_else(|| panic!("{file}: the job {} has no `timeout-minutes`", line.trim()));
        let limit = limit.split('#').next().unwrap().trim();
        let minutes: u32 =
            limit.parse().unwrap_or_else(|_| panic!("{file}: `{limit}` is not a number of minutes"));
        assert!(
            (1..=20).contains(&minutes),
            "{file}: the job {} may run {minutes} minutes; the limit is 20",
            line.trim()
        );
    }
    assert!(jobs >= 2, "{file}: the first-run job and the advisories job are both there");

    // What is installed is what the scripts pack and install, as for a release.
    assert!(text.contains("sh dist/pack.sh"), "{file} packs through dist/pack.sh");
    assert!(text.contains("sh dist/install.sh"), "{file} installs through dist/install.sh");
}

/// `npm-try.yml` is a button that installs the package of the registry on the four computers of
/// `FIRST_RUN_RUNNERS`, asks it for its version and publishes nothing. It is read as text, like
/// the other buttons (nothing is run). It shares the checks of `assert_a_button_that_reads` with
/// them (the button is the only trigger, the permission is `contents: read`, no word of
/// publishing, of secrets or of a token) with the one word `npm ` taken off the list, and adds:
/// every word after `npm ` is `install` or `--version`, the computers are the four, every job has
/// a time limit of 10 minutes at most, no action of anybody else is used, the input reaches the
/// shell only as one environment variable and is refused first if it is not a version, the
/// installs go into scratch folders from the registry, the program is called by its full path and
/// must say `tenawa <version>`, nothing sets up, serves or starts anything, and the bun step can
/// never be red.
#[test]
fn the_npm_try_workflow_starts_by_hand_installs_from_the_registry_on_five_named_computers_and_publishes_nothing()
 {
    let file = ".github/workflows/npm-try.yml";
    let mut forbidden: Vec<&str> =
        BUTTON_FORBIDDEN_WORDS.iter().copied().filter(|word| *word != "npm ").collect();
    assert_eq!(forbidden.len(), BUTTON_FORBIDDEN_WORDS.len() - 1, "`npm ` is on the list once");
    // Other ways to run a command that was fetched, or to hide the word after `npm`.
    forbidden.extend([
        "npx",
        "bunx",
        "bun x",
        "node -e",
        "node --eval",
        "node -p",
        "node --print",
        "${ifs}",
        "$ifs",
    ]);
    let text = assert_a_button_that_reads(file, &forbidden);
    let lines: Vec<&str> = text.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    // The lines under the line `at` (deeper than it), blank lines left out.
    let under = |at: usize| -> Vec<&str> {
        lines[at + 1..]
            .iter()
            .copied()
            .take_while(|line| line.trim().is_empty() || indent(line) > indent(lines[at]))
            .filter(|line| !line.trim().is_empty())
            .collect()
    };
    let line_of = |wanted: &str| {
        lines
            .iter()
            .position(|line| line.trim() == wanted)
            .unwrap_or_else(|| panic!("{file}: a line `{wanted}`"))
    };

    // The one input is `version`, a required string.
    let inputs = under(line_of("inputs:"));
    let keys: Vec<&str> =
        inputs.iter().copied().filter(|line| indent(line) == indent(inputs[0])).map(str::trim).collect();
    assert_eq!(keys, ["version:"], "{file}: the one input");
    assert!(inputs.iter().any(|line| line.trim() == "type: string"), "{file}: the version is a string");
    assert!(inputs.iter().any(|line| line.trim() == "required: true"), "{file}: the version is required");

    // The input is read in one place, as an environment variable; no other `${{` reaches a script.
    let mut inputs_read = 0;
    for (n, line) in lines.iter().enumerate().filter(|(_, line)| line.contains("${{")) {
        match line.trim() {
            "name: install from the registry (${{ matrix.os }})" | "runs-on: ${{ matrix.os }}" => {}
            "version: ${{ inputs.version }}" => {
                inputs_read += 1;
                assert_eq!(
                    lines[n - 1].trim(),
                    "env:",
                    "{file}: the input is read only as an environment variable"
                );
            }
            other => {
                panic!("{file}: `{other}` puts an expression where only the version and the computer go")
            }
        }
    }
    assert_eq!(inputs_read, 3, "{file}: each of the three steps gets the version as an environment variable");

    // No action of anybody else (so there is none to pin) and no checkout.
    assert!(
        !lines.iter().any(|line| line.trim().trim_start_matches("- ").starts_with("uses:")),
        "{file} uses an action"
    );
    assert!(
        !text.contains("actions/") && !text.contains("checkout"),
        "{file} fetches an action or the source"
    );

    // Exactly the computers of `NPM_TRY_RUNNERS`, in one matrix of the one key `os`, and no other
    // name of a computer anywhere.
    let matrix = under(line_of("matrix:"));
    let matrix_keys: Vec<&str> =
        matrix.iter().copied().filter(|line| indent(line) == indent(matrix[0])).map(str::trim).collect();
    assert_eq!(matrix_keys, ["os:"], "{file}: the matrix has the one key `os`");
    let mut named: Vec<&str> = matrix.iter().filter_map(|line| line.trim().strip_prefix("- ")).collect();
    named.sort_unstable();
    let mut expected = NPM_TRY_RUNNERS.to_vec();
    expected.sort_unstable();
    assert_eq!(named, expected, "{file}: the matrix names the five computers");
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')) {
        assert!(word != "self-hosted", "{file} names a self-hosted runner");
        if word.starts_with("ubuntu-") || word.starts_with("macos-") || word.starts_with("windows-") {
            assert!(
                NPM_TRY_RUNNERS.contains(&word),
                "{file} names the computer `{word}`, not one of the five"
            );
        }
    }
    let runs_on: Vec<&str> =
        lines.iter().copied().filter(|line| line.trim_start().starts_with("runs-on:")).collect();
    assert_eq!(runs_on.len(), 1, "{file}: one `runs-on:`");
    assert_eq!(runs_on[0].trim(), "runs-on: ${{ matrix.os }}", "{file}: the computer comes from the matrix");

    // Every job has a time limit, none above 10 minutes.
    let jobs = under(line_of("jobs:"));
    let job_indent = indent(jobs[0]);
    let mut counted = 0;
    for (n, job) in jobs.iter().enumerate().filter(|(_, line)| indent(line) == job_indent) {
        counted += 1;
        let body: Vec<&str> =
            jobs[n + 1..].iter().copied().take_while(|line| indent(line) > job_indent).collect();
        let key_indent = indent(body[0]);
        let limit = body
            .iter()
            .find_map(|line| {
                (indent(line) == key_indent)
                    .then(|| line.trim_start().strip_prefix("timeout-minutes:"))
                    .flatten()
            })
            .unwrap_or_else(|| panic!("{file}: the job {} has no `timeout-minutes`", job.trim()));
        let minutes: u32 =
            limit.trim().parse().unwrap_or_else(|_| panic!("{file}: `{limit}` is not minutes"));
        assert!(
            (1..=10).contains(&minutes),
            "{file}: the job {} may run {minutes} minutes; the limit is 10",
            job.trim()
        );
    }
    assert_eq!(counted, 1, "{file}: one job, run on the five computers by the matrix");

    // The three steps, in order: the refusal of a version that is not one, the install with npm
    // and the check of the program, and bun (written down, never red).
    let steps_at: Vec<usize> =
        (0..lines.len()).filter(|n| lines[*n].trim_start().starts_with("- name:")).collect();
    assert_eq!(steps_at.len(), 3, "{file}: three steps");
    let step = |n: usize| lines[steps_at[n]..*steps_at.get(n + 1).unwrap_or(&lines.len())].join("\n");
    let (refusal, install, bun) = (step(0), step(1), step(2));
    assert!(
        refusal.contains("*[!0-9a-za-z.-]*") && refusal.contains("exit 1"),
        "{file}: the first step refuses a version"
    );
    assert!(
        !refusal.contains("npm") && !refusal.contains("bun"),
        "{file}: the refusal comes before anything is installed"
    );

    // Every word after `npm` (a space or a tab between) is `install` or `--version`: no
    // `publish`, `exec`, `login`, `pack`... After `npm` there is no backslash, `$`, quote or
    // backtick that could hide the word that follows.
    let mut installs = 0;
    for (at, _) in text.match_indices("npm") {
        match text[at + 3..].chars().next() {
            Some(' ' | '\t') => {
                let word = text[at + 3..].split_whitespace().next().unwrap_or("");
                assert!(
                    ["install", "--version"].contains(&word),
                    "{file}: `npm {word}` is not `npm install` or `npm --version`"
                );
                installs += usize::from(word == "install");
            }
            Some(hiding @ ('\\' | '$' | '"' | '\'' | '`')) => {
                panic!("{file}: `npm{hiding}` could hide the word after `npm`")
            }
            _ => {}
        }
    }
    assert_eq!(installs, 2, "{file}: two installs with npm (tenawa, and bun)");
    // The program of bun is asked for `install` and `--version` and nothing else (`bun x` runs a
    // fetched command).
    for (at, _) in text.match_indices("\"$bun\"") {
        let word = text[at + 6..].split_whitespace().next().unwrap_or("").trim_end_matches(';');
        assert!(["install", "--version"].contains(&word), "{file}: `\"$bun\" {word}`");
    }
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
        assert!(!["exec", "eval", "xargs"].contains(&word), "{file} must not contain the word `{word}`");
    }
    // No `if:` key anywhere: a step or the job with `if: false` is skipped, and a job whose
    // install step was skipped ends green without having installed anything.
    for line in text.lines() {
        let key = line.trim().trim_start_matches("- ").split(':').next().unwrap_or("");
        assert!(
            key.trim().trim_matches(|c| c == '"' || c == '\'') != "if",
            "{file} must not have an `if:` key (a skipped step would end green): {line}"
        );
    }
    // The one place where a failure may be ignored is the bun step: `continue-on-error` is in
    // the file once, as a key of that step (not of the job, not of another step), and the step has
    // a time limit of its own, so that nothing of bun can end the job red, even by hanging.
    assert_eq!(text.matches("continue-on-error").count(), 1, "{file}: `continue-on-error` once");
    let bun_head: Vec<&str> =
        bun.lines().take_while(|line| line.trim() != "env:").map(|line| line.trim_end()).collect();
    assert!(
        bun_head.contains(&"        continue-on-error: true"),
        "{file}: the bun step has `continue-on-error: true`"
    );
    assert!(
        bun_head.contains(&"        timeout-minutes: 4"),
        "{file}: the bun step has a limit of 4 minutes"
    );
    assert_eq!(text.matches("timeout-minutes").count(), 2, "{file}: the limits of the job and of bun");
    // The two steps that must be red when something is wrong stop at the first failing command.
    for (name, body) in [("refusal", &refusal), ("install", &install)] {
        assert!(body.contains("\n          set -eu\n"), "{file}: the {name} step runs with `set -eu`");
    }
    assert_eq!(install.matches("|| true").count(), 1, "{file}: only the listing may fail quietly");
    // Each install goes into a scratch folder of the run, from the registry, without the audit
    // request; the first one is the package of the version that was asked for.
    for line in lines.iter().filter(|line| line.contains("npm install")) {
        for needed in [" -g --prefix \"$", "--registry https://registry.npmjs.org/ ", "--no-audit"] {
            assert!(line.contains(needed), "{file}: `{}` lacks `{needed}`", line.trim());
        }
    }
    assert!(install.contains("\"tenawa@$version\""), "{file}: the package that is installed");
    // Every step is bash, on Windows too, where npm puts its commands elsewhere.
    assert!(text.contains("\n    defaults:\n      run:\n        shell: bash\n"), "{file}: bash");
    for (body, wanted) in [
        (&install, "modules=\"$prefix/node_modules\""),
        (&install, "program=\"$prefix/tenawa.cmd\""),
        (&bun, "bun=\"$bunfolder/bun.cmd\""),
    ] {
        assert!(body.contains(wanted), "{file}: no `{wanted}` for Windows");
    }
    assert!(
        text.matches("https://").count() == text.matches("https://registry.npmjs.org/").count(),
        "{file}: an address other than the registry"
    );
    // The program is asked by its full path, and must say `tenawa <version>` and end with 0.
    assert!(install.contains("program=\"$prefix/bin/tenawa\"") && install.contains("\"$program\" --version"));
    // The check is an exact inequality of the output and `tenawa <version>`, and then a failing
    // exit (not a pattern, not a substring, not an inverted test), and the install itself ends
    // the step with a failing exit when it fails.
    let install_lines: Vec<&str> = install.lines().map(str::trim).collect();
    for guard in ["if [ \"$got\" != \"tenawa $version\" ]; then", "if ! npm install -g --prefix"] {
        let at = install_lines
            .iter()
            .position(|line| line.starts_with(guard))
            .unwrap_or_else(|| panic!("{file}: the npm step lacks `{guard}`"));
        let body: Vec<&str> =
            install_lines[at + 1..].iter().copied().take_while(|line| *line != "fi").collect();
        assert!(body.contains(&"exit 1"), "{file}: `{guard}` is not followed by `exit 1`");
        assert!(
            body.iter().any(|line| line.contains(">> \"$github_step_summary\"")),
            "{file}: `{guard}` does not write why the job is red to the summary"
        );
    }
    assert!(
        !install.contains("[[") && !install.contains("case "),
        "{file}: no pattern match in the npm step"
    );
    // bun: put in place by npm in a folder of its own, tenawa installed with it under a scratch
    // `BUN_INSTALL` that is set before the install; what it does is written to the summary and
    // never makes the job red.
    let set_at = bun.find("export bun_install=\"$runner_temp/").expect("a scratch BUN_INSTALL");
    let install_at = bun.find("\"$bun\" install -g \"tenawa@$version\"").expect("the install with bun");
    assert!(set_at < install_at, "{file}: BUN_INSTALL is set before bun installs");
    assert!(
        bun.contains("$github_step_summary") && bun.contains("\"tenawa $version\""),
        "{file}: bun is written down"
    );
    assert!(!bun.contains("set -e"), "{file}: a failure of bun makes the job red");
    let bun_words: Vec<&str> = bun.split_whitespace().collect();
    for (n, word) in bun_words.iter().enumerate() {
        if *word == "exit" {
            // (`exit code 0` is how the messages of the step speak.)
            assert!(
                matches!(bun_words.get(n + 1), Some(&"0" | &"code")),
                "{file}: an `exit` of the bun step that is not `exit 0`"
            );
        }
        assert!(*word != "false", "{file}: a bare `false` in the bun step");
    }
    assert!(bun.trim_end().ends_with("exit 0"), "{file}: the bun step ends with 0 whatever bun did");

    // It sets nothing up, serves nothing, starts no engine or service and fetches nothing but the
    // registry's packages.
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
        assert!(
            !["setup", "serve", "herdr", "herdr-core", "launchctl", "systemctl", "curl", "wget"]
                .contains(&word),
            "{file} must not contain the word `{word}`"
        );
    }
}

/// The code of `windows-probe.yml` (comment lines left out), and its jobs by name.
fn windows_probe() -> (Vec<String>, Vec<(String, Vec<String>)>) {
    let workflow = fs::read_to_string(root().join(".github/workflows/windows-probe.yml")).unwrap();
    let code: Vec<String> =
        workflow.lines().filter(|line| !line.trim_start().starts_with('#')).map(str::to_string).collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let jobs_at = code.iter().position(|line| line == "jobs:").expect("a `jobs:` block");
    let rest: Vec<&String> = code[jobs_at + 1..]
        .iter()
        .take_while(|line| line.trim().is_empty() || indent(line) > 0)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let job_indent = indent(rest.first().expect("a job"));
    let mut jobs: Vec<(String, Vec<String>)> = Vec::new();
    for line in rest {
        if indent(line) == job_indent {
            jobs.push((line.trim().trim_end_matches(':').to_string(), Vec::new()));
        } else {
            jobs.last_mut().unwrap().1.push(line.clone());
        }
    }
    (code, jobs)
}

/// What each job of `windows-probe.yml` may start as a process, by `Start-Process`. The count
/// is exact so that a new way to start a program has to be written down here, with its reason.
///
/// First job: one, the engine (`Invoke-Engine`, a session of the probe).
const PROBE_START_PROCESSES: usize = 1;
/// Second job: two.
///   1. the same `Invoke-Engine` (the engine, in the process of whichever identity runs it);
///   2. `Start-Child`, which starts the process of another identity: `pwsh -File child.ps1` as a
///      throwaway account (`-Credential`, profile loaded) or, for the lowered administrator,
///      `runas /trustlevel:0x20000` handing over to the same `pwsh -File child.ps1`.
const QUESTIONS_START_PROCESSES: usize = 2;

/// What `windows-probe.yml` may be, read from its text alone (decisions 0098 and 0099): two
/// jobs, each on the one Windows computer GitHub hands out, each with a time limit, started by the
/// button without inputs, using no action of anybody else, sending and keeping nothing, and
/// running the engine only as `server start` and `server stop` under its own session names.
/// (The button, the read-only permission and the words of commands that publish are in
/// `the_release_and_first_run_workflows_start_by_hand_and_publish_nothing`.)
#[test]
fn the_windows_probe_workflow_runs_on_one_named_windows_computer_and_every_job_has_a_time_limit() {
    let file = ".github/workflows/windows-probe.yml";
    let (code, jobs) = windows_probe();
    let text = code.join("\n").to_lowercase();
    let indent = |line: &str| line.len() - line.trim_start().len();

    // Two jobs and no others, by name, each on `windows-latest` named outright: no matrix, no
    // label read from an input, no computer of somebody's own, no other image.
    let names: Vec<&str> = jobs.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["probe", "questions"], "{file}: exactly the jobs `probe` and `questions`");
    for (name, body) in &jobs {
        let key_indent = indent(body.first().expect("a body"));
        let key = |wanted: &str| {
            body.iter().find_map(|line| {
                (indent(line) == key_indent).then(|| line.trim_start().strip_prefix(wanted)).flatten()
            })
        };
        assert_eq!(
            key("runs-on:").map(str::trim),
            Some("windows-latest"),
            "{file}: the job `{name}` runs on windows-latest"
        );
        assert!(key("needs:").is_none() && key("if:").is_none(), "{file}: the job `{name}` starts by itself");
        // A time limit of at most 20 minutes on each job.
        let limit = key("timeout-minutes:")
            .unwrap_or_else(|| panic!("{file}: the job `{name}` has no `timeout-minutes`"));
        let limit = limit.split('#').next().unwrap().trim();
        let minutes: u32 =
            limit.parse().unwrap_or_else(|_| panic!("{file}: `{limit}` is not a number of minutes"));
        assert!(
            (1..=20).contains(&minutes),
            "{file}: the job `{name}` may run {minutes} minutes; the limit is 20"
        );
        // The processes the job may start.
        let text = body.join("\n").to_lowercase();
        let wanted = if name == "probe" { PROBE_START_PROCESSES } else { QUESTIONS_START_PROCESSES };
        assert_eq!(
            text.matches("start-process").count(),
            wanted,
            "{file}: the job `{name}` starts processes from {wanted} place(s) only"
        );
    }
    for line in code.iter().filter(|line| line.trim_start().starts_with("runs-on:")) {
        assert_eq!(line.trim(), "runs-on: windows-latest", "{file}: every `runs-on`");
    }
    for forbidden in ["matrix", "strategy:", "self-hosted", "ubuntu-", "macos-", "container:", "services:"] {
        assert!(!text.contains(forbidden), "{file} must not contain `{forbidden}`");
    }

    // The button has no input (free text could steer it), no action of
    // anybody else runs (not even the checkout), and nothing is sent out or kept.
    for forbidden in ["inputs:", "uses:", "upload", "artifact", "actions/", "workflow_call", "workflow_run"] {
        assert!(!text.contains(forbidden), "{file} must not contain `{forbidden}`");
    }

    // The one address the file may name is the engine's release site, to read
    // from; nothing in it sends a request that carries anything out.
    for (at, _) in text.match_indices("://") {
        assert!(
            text[..at].ends_with("https") && text[at + 3..].starts_with("releases.herdr.dev/"),
            "{file} names an address other than https://releases.herdr.dev/: `{}`",
            text.get(at.saturating_sub(8)..(at + 40).min(text.len())).unwrap_or("").replace('\n', " ")
        );
    }
    for forbidden in [
        "invoke-restmethod",
        "-method",
        "-body",
        "-infile",
        "curl",
        "websocket",
        "webclient",
        "system.net.http",
        "tcpclient",
        "start-bitstransfer",
        "ftp",
    ] {
        assert!(!text.contains(forbidden), "{file} must not contain `{forbidden}`");
    }

    // The engine: only what decisions 0098 and 0099 list, after the two checks, and
    // nothing that belongs to the product's own setup or to a computer's services.
    for needed in [
        tenawa_core::engine::TESTED_WINDOWS_SHA256,
        "archive_matches_list",
        "archive_matches_pin",
        "tnw-probe-",
        "'server', 'start'",
        "'server', 'stop'",
    ] {
        assert!(text.contains(needed), "{file} does not contain `{needed}`");
    }
    for forbidden in [
        "server restart",
        "server status",
        "terminal.send",
        "terminal.keys",
        "terminal.kill",
        "terminal.rm",
        "tenawa setup",
        "tenawa uninstall",
        "tenawa serve",
        "launchctl",
        "systemctl",
        "tailscale",
        "cloudflared",
        "invoke-expression",
        "iex ",
    ] {
        assert!(!text.contains(forbidden), "{file} must not contain `{forbidden}`");
    }
}

/// The words the engine may be run with (decision 0099 keeps 0098's list): `server start` and
/// `server stop`, and nothing else, in the two forms the file writes them.
#[test]
fn the_windows_probe_runs_the_engine_only_as_server_start_and_server_stop() {
    let file = ".github/workflows/windows-probe.yml";
    let text = windows_probe().0.join("\n");
    let start = text.matches("@('server', 'start')").count();
    let stop = text.matches("@('server', 'stop')").count();
    assert!(start >= 1 && stop >= 1, "{file}: the engine is started and stopped");
    assert_eq!(
        text.matches("'server'").count(),
        start + stop,
        "{file}: every use of `'server'` is `@('server', 'start')` or `@('server', 'stop')`"
    );
    // Every place that runs the engine passes the words as a literal, whole: no concatenation, no
    // formatting, no variable stands in for them. (These guards are a net against an honest mistake
    // in a file that is read by a person; they are not a sandbox: see decision 0099.)
    let calls: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("Invoke-Engine ") && !line.trim_start().starts_with("function "))
        .collect();
    assert!(calls.len() >= 6, "{file}: the engine is run from its places ({} found)", calls.len());
    for line in calls {
        assert!(
            line.contains("@('server', 'start')") || line.contains("@('server', 'stop')"),
            "{file}: a call of the engine that does not pass `@('server', 'start')` or `@('server', 'stop')`: `{}`",
            line.trim()
        );
        for refused in [" + ", " -f ", "-join", "\"", "$("] {
            assert!(
                !line.contains(refused),
                "{file}: `{refused}` in a call of the engine: `{}`",
                line.trim()
            );
        }
    }
    // The guard inside the helper that runs the engine says the same, in both jobs.
    assert_eq!(
        text.matches("-notin @('server start', 'server stop')").count(),
        2,
        "{file}: the helper of each job refuses any other engine command"
    );
}

/// The protocol messages the probe sends (decision 0099 adds `terminal.run` with one program):
/// `hello`, `terminal.run` and `terminal.list`. Sending text or keys and ending a terminal stay
/// forbidden (the words are in the test above).
#[test]
fn the_windows_probe_sends_only_hello_terminal_run_and_terminal_list() {
    let file = ".github/workflows/windows-probe.yml";
    let text = windows_probe().0.join("\n");
    let mut methods: Vec<String> = Vec::new();
    for marker in ["Invoke-Rpc $", "method = '"] {
        for (at, _) in text.match_indices(marker) {
            let after = &text[at + marker.len()..];
            // `Invoke-Rpc $connection 'hello' ...` names the method as the next quoted word;
            // `method = 'hello'` has it right there.
            // Only the line itself is read.
            let line = after.lines().next().unwrap_or("");
            let quoted = if marker.starts_with("method") {
                line
            } else {
                line.split_once(" '").map_or("", |(_, rest)| rest)
            };
            let method = quoted.split('\'').next().unwrap_or("").to_string();
            // The definition of the helper (`Invoke-Rpc $Connection, [string]$Method`) has no quote.
            if !method.is_empty() && !method.contains(' ') && !method.contains('$') {
                methods.push(method);
            }
        }
    }
    methods.sort();
    methods.dedup();
    assert_eq!(
        methods,
        ["hello", "terminal.list", "terminal.run"],
        "{file}: the messages sent to the engine"
    );
    // Every sender is scanned, not one: each call of `Invoke-Rpc` gives its method as a quoted
    // literal of the list, whole (a word glued on, a `+` or a `(` after the name is refused).
    let allowed = ["hello", "terminal.list", "terminal.run"];
    let mut calls = 0;
    for line in text.lines().filter(|line| line.contains("Invoke-Rpc $")) {
        calls += 1;
        let after = line.split_once("Invoke-Rpc $").unwrap().1;
        let rest = after.split_once(' ').map_or("", |(_, rest)| rest);
        let literal = rest.strip_prefix('\'').and_then(|rest| rest.split_once("' "));
        assert!(
            literal.is_some_and(|(method, _)| allowed.contains(&method)),
            "{file}: a call of `Invoke-Rpc` whose method is not a literal of the list: `{}`",
            line.trim()
        );
    }
    assert!(calls >= 10, "{file}: the calls of `Invoke-Rpc` were found ({calls})");
    // The one place that sends for them in each job: `Send-Rpc` is called by `Invoke-Rpc` with the
    // method it was given; the other writer names the method `hello` and no other.
    let sends: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("Send-Rpc ") && !line.trim_start().starts_with("function "))
        .collect();
    assert_eq!(sends.len(), 2, "{file}: `Send-Rpc` is called from one place in each job");
    for line in sends {
        assert!(
            line.trim() == "$message = Send-Rpc $Connection $Method $Params",
            "{file}: `{}`",
            line.trim()
        );
    }
    for line in text.lines().filter(|line| line.contains("method = ")) {
        assert!(
            line.contains("method = $Method;") || line.contains("method = 'hello';"),
            "{file}: a message with a method that is not given whole: `{}`",
            line.trim()
        );
    }
    let writes: Vec<&str> = text.lines().filter(|line| line.contains(".WriteLine(")).collect();
    assert_eq!(
        writes.len(),
        3,
        "{file}: a request is written from three places (the two senders, in two jobs)"
    );
    for line in writes {
        assert!(line.contains(".WriteLine($request)"), "{file}: `{}`", line.trim());
    }
}

/// The fixed strings of decision 0099, checked verbatim: the two accounts, the Run value, the
/// logon task, the one program, the session names, and that nothing else is made.
#[test]
fn the_windows_probe_names_its_two_accounts_the_run_value_the_task_and_the_one_program_verbatim() {
    let file = ".github/workflows/windows-probe.yml";
    let text = windows_probe().0.join("\n");
    for fixed in [
        "$AdminName = 'tnw-probe-adm'",
        "$OrdinaryName = 'tnw probe ' + [string][char]0xAC00",
        "$RunValue = 'tnw-probe-run'",
        "$TaskName = 'tnw-probe-task'",
        "$PingArgv = @('cmd.exe', '/c', 'ping', '-n', '20', '127.0.0.1')",
        "'^tnw-probe-q[elnosx]$'",
        "'^tnw-probe-[ab]$'",
        "-argument '/c exit 0'",
        "'cmd.exe /c exit 0'",
        "$runKey = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run'",
        "UseNewEnvironment = $true",
        "get-localgroup -sid 's-1-5-32-545'",
        "get-localgroup -sid 's-1-5-32-544'",
    ] {
        assert!(
            text.contains(fixed) || text.to_lowercase().contains(&fixed.to_lowercase()),
            "{file} does not contain `{fixed}`"
        );
    }
    // Nothing but those two accounts is made, changed or removed, and each thing once.
    let lower = text.to_lowercase();
    for (word, times) in [
        ("new-localuser", 1),
        ("remove-localuser", 1),
        ("new-itemproperty", 1),
        ("remove-itemproperty", 1),
        (" register-scheduledtask ", 1),
        // once by the question that makes the task, once by the cleanup that asks again
        ("unregister-scheduledtask ", 2),
        ("schtasks.exe /create", 1),
        ("/sc onlogon", 1),
        ("-atlogon", 1),
        ("/trustlevel:0x20000", 1),
    ] {
        assert_eq!(lower.matches(word).count(), times, "{file}: `{word}` appears {times} time(s)");
    }
    // The one registry key the second job writes in is the Run key of the ordinary account's own
    // profile; it is made when it is absent, once.
    assert_eq!(lower.matches("hkcu:\\").count(), 1, "{file}: one path in the current user's hive");
    assert_eq!(
        lower.matches("new-item -path $runkey").count(),
        1,
        "{file}: the Run key is made in one place"
    );
    assert_eq!(
        lower.matches("-sid '").count(),
        2,
        "{file}: only the groups Users and Administrators are looked up by their SID"
    );
    // The program given to `terminal.run` is the one fixed line and no other.
    assert_eq!(
        text.matches("argv = ").count(),
        1,
        "{file}: terminal.run is given an `argv` in one place only"
    );
    assert!(text.contains("argv = $PingArgv"), "{file}: that `argv` is the fixed program");
}

/// Passwords are made inside the run, held as a `SecureString`, and never put on a command line
/// (the workflow prints the command lines of the processes it looks at): no `net user`, no
/// `schtasks /RP`, no conversion of text to a `SecureString`, `-Password` only given a variable.
#[test]
fn the_windows_probe_puts_no_password_on_a_command_line() {
    let file = ".github/workflows/windows-probe.yml";
    let text = windows_probe().0.join("\n");
    let lower = text.to_lowercase();
    for forbidden in ["net user", "net.exe user", "/rp", "-asplaintext", "runas /user", "-p $", "cmdkey"] {
        assert!(!lower.contains(forbidden), "{file} must not contain `{forbidden}`");
    }
    // `-Password` is given a variable, never text.
    for (at, _) in lower.match_indices("-password") {
        let rest = &lower[at + "-password".len()..];
        // `-PasswordNeverExpires` is another parameter.
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        assert!(
            rest.trim_start().starts_with('$'),
            "{file}: `-Password` is given something other than a variable"
        );
    }
    // The only conversion to a `SecureString` reads the encrypted copy the run itself saved.
    let converts: Vec<&str> = text.lines().filter(|line| line.contains("ConvertTo-SecureString")).collect();
    assert_eq!(converts.len(), 1, "{file}: one conversion to a SecureString");
    assert!(converts[0].contains("$blob"), "{file}: it reads the saved copy");
    // The random characters leave the function in one place only, the mask command.
    let joins: Vec<&str> = text.lines().filter(|line| line.contains("(-join $chars)")).collect();
    assert_eq!(joins.len(), 1, "{file}: the random characters are made into text in one place");
    assert!(joins[0].contains("::add-mask::"), "{file}: that place is the mask command");
    // No line that builds a command line holds a password or a credential.
    for line in text.lines().filter(|line| line.to_lowercase().contains("argumentlist")) {
        let line = line.to_lowercase();
        assert!(
            !line.contains("password") && !line.contains("secure") && !line.contains("cred"),
            "{file}: a command line with a secret: `{}`",
            line.trim()
        );
    }
}

/// The accounts are removed in a step that always runs, and the step says they are gone.
#[test]
fn the_windows_probe_removes_its_accounts_in_a_step_that_always_runs() {
    let file = ".github/workflows/windows-probe.yml";
    let (_, jobs) = windows_probe();
    let body = &jobs.iter().find(|(name, _)| name == "questions").unwrap().1;
    let mut steps: Vec<Vec<&String>> = Vec::new();
    for line in body {
        if line.trim_start().starts_with("- name:") {
            steps.push(Vec::new());
        }
        if let Some(step) = steps.last_mut() {
            step.push(line);
        }
    }
    let removing: Vec<&Vec<&String>> = steps
        .iter()
        .filter(|step| step.iter().any(|line| line.to_lowercase().contains("remove-localuser")))
        .collect();
    assert_eq!(removing.len(), 1, "{file}: one step removes the accounts");
    let step = removing[0];
    assert!(
        step.iter().any(|line| line.trim() == "if: ${{ always() }}"),
        "{file}: the step that removes the accounts always runs"
    );
    assert!(
        step.iter().any(|line| line.contains("_removed") && line.contains("gone=")),
        "{file}: the step says that the accounts are gone"
    );
    // The step checks, for each thing the job made, that it is gone, and fails if any is not.
    let whole = step.iter().map(|line| line.as_str()).collect::<Vec<_>>().join("\n");
    for needed in [
        "task_made_by_schtasks_gone",
        "task_made_by_register_scheduledtask_gone",
        "profile_folder_gone=",
        "registry_hive_gone=",
        "saved_passwords_gone",
        "folder_outside_the_temp_folder_gone",
        "Add-Leftover",
        "exit 1",
    ] {
        assert!(whole.contains(needed), "{file}: the step that removes the accounts has no `{needed}`");
    }
    // Accounts are made in a step before it, and by no other step.
    let making: Vec<&Vec<&String>> = steps
        .iter()
        .filter(|step| step.iter().any(|line| line.to_lowercase().contains("new-localuser")))
        .collect();
    assert_eq!(making.len(), 1, "{file}: one step makes the accounts");
}

/// The words that keep a workflow from publishing or reading secrets stay on the list that
/// `assert_a_button_that_reads_and_publishes_nothing` uses (decision 0099 changes none of them):
/// the word that is kept out of this file on purpose, the one that keeps the permission read-only.
#[test]
fn the_forbidden_words_of_the_button_workflows_are_still_there() {
    for word in [
        ": write",
        "secrets.",
        "secrets:",
        "publish",
        "gh release",
        "git push",
        "git tag",
        "cargo login",
        "token",
    ] {
        assert!(BUTTON_FORBIDDEN_WORDS.contains(&word), "the list of forbidden words has lost `{word}`");
    }
}

/// The other ways to start a process, to run a command in another place, or to turn a secret back
/// into text. The lexical guards of this file only see what they know the name of, so what could
/// get round them is forbidden by name in the whole file, both jobs: starting a process through
/// .NET or WMI/CIM, running a task or a job, and unprotecting a `SecureString`.
///
/// What these guards are: a net against an honest mistake in a file that a person reads and
/// reviews (decision 0099), not a sandbox. A determined edit could still find a way round a word.
const PROBE_FORBIDDEN_WAYS: [&str; 13] = [
    "[diagnostics.process]",
    "processstartinfo",
    "invoke-wmimethod",
    "invoke-cimmethod",
    "schtasks /run",
    "start-job",
    "start-threadjob",
    "start-scheduledtask",
    "invoke-command",
    "marshal",
    "ptrtostring",
    "getnetworkcredential",
    "convertfrom-securestring -asplaintext",
];

#[test]
fn the_windows_probe_has_no_other_way_to_start_a_process_or_to_unprotect_a_secret() {
    let file = ".github/workflows/windows-probe.yml";
    let text = windows_probe().0.join("\n").to_lowercase();
    for word in PROBE_FORBIDDEN_WAYS {
        assert!(!text.contains(word), "{file} must not contain `{word}`");
    }
}

/// The step limits of a job add up to less than the limit of the job, cleanup and summary steps
/// included: a job that is cut by its own limit would not get to remove its accounts.
#[test]
fn the_windows_probe_step_limits_of_each_job_fit_inside_the_limit_of_the_job() {
    let file = ".github/workflows/windows-probe.yml";
    let (_, jobs) = windows_probe();
    let indent = |line: &str| line.len() - line.trim_start().len();
    for (name, body) in &jobs {
        let job_indent = indent(body.first().expect("a body"));
        let minutes_of = |line: &str| -> u32 {
            line.split_once(':').unwrap().1.split('#').next().unwrap().trim().parse().unwrap()
        };
        let job_limit = body
            .iter()
            .find(|line| indent(line) == job_indent && line.trim_start().starts_with("timeout-minutes:"))
            .map(|line| minutes_of(line))
            .unwrap_or_else(|| panic!("{file}: the job `{name}` has no limit"));
        let steps: Vec<u32> = body
            .iter()
            .filter(|line| indent(line) > job_indent && line.trim_start().starts_with("timeout-minutes:"))
            .map(|line| minutes_of(line))
            .collect();
        let step_count = body.iter().filter(|line| line.trim_start().starts_with("- name:")).count();
        assert_eq!(steps.len(), step_count, "{file}: every step of `{name}` has a limit");
        let sum: u32 = steps.iter().sum();
        assert!(
            sum < job_limit,
            "{file}: the steps of `{name}` may take {sum} minutes together, the job {job_limit}: the cleanup would be cut off"
        );
    }
}

/// The first job is pinned: its text, as the review read it, has this SHA-256. A change to it
/// (a check dropped, a word added) fails here; whoever changes it on purpose reruns the review
/// of the first job and writes the new value.
const FIRST_JOB_SHA256: &str = "3d93dd367ed06263ed7eea3b856a4d9fc81a46b0190654f5db3a57c1df54b879";

#[test]
fn the_first_job_of_the_windows_probe_is_the_one_that_was_reviewed() {
    let workflow = fs::read_to_string(root().join(".github/workflows/windows-probe.yml")).unwrap();
    let lines: Vec<&str> = workflow.lines().collect();
    let from = lines.iter().position(|line| *line == "  probe:").expect("the first job");
    let to = lines.iter().position(|line| line.starts_with("  # The second job")).expect("the second job");
    let mut block = lines[from..to].to_vec();
    while block.last().is_some_and(|line| line.is_empty()) {
        block.pop();
    }
    let text = format!("{}\n", block.join("\n"));
    assert_eq!(
        sha256_hex(text.as_bytes()),
        FIRST_JOB_SHA256,
        "the first job of windows-probe.yml changed. It was reviewed as it was: rerun the review of the \
         first job (its checks, its engine commands, its limits) and then put the new SHA-256 in FIRST_JOB_SHA256"
    );
}

/// SHA-256 (FIPS 180-4), for the pin above; nothing else in this file needs a hash.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in message.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (slot, value) in h.iter_mut().zip(v) {
            *slot = slot.wrapping_add(value);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[test]
fn the_hash_that_pins_the_first_job_is_sha256() {
    assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

/// What the administrator runs sits where only administrators can write (decision 0099): the
/// shared folder is made without inherited rights and gives every other account read and
/// execute only; each identity writes in a folder of its own, given to that identity's SID.
#[test]
fn the_windows_probe_shared_folder_is_written_only_by_administrators() {
    let file = ".github/workflows/windows-probe.yml";
    let text = windows_probe().0.join("\n");
    let lower = text.to_lowercase();
    assert!(
        lower.contains("/inheritance:r /grant:r '*s-1-5-18:(oi)(ci)f' '*s-1-5-32-544:(oi)(ci)f' '*s-1-5-32-545:(oi)(ci)rx'"),
        "{file}: the shared folder gives SYSTEM and the administrators full control and the group Users read and execute only"
    );
    assert!(
        lower.matches("/inheritance:r").count() >= 4,
        "{file}: each folder of the second job is made without inherited rights"
    );
    for refused in [
        "s-1-5-32-545:(oi)(ci)m",
        "s-1-5-32-545:(oi)(ci)f",
        "s-1-5-32-545:(oi)(ci)w",
        "s-1-1-0:",
        "s-1-5-11:",
        "/grant ",
        "/inheritance:e",
    ] {
        assert!(!lower.contains(refused), "{file} must not contain `{refused}`");
    }
    // The only folder the second job makes outside the temp folder is `%ProgramData%\tnw-probe`
    // (and what the engine and the accounts' profiles bring with them, which the end step removes).
    for (at, _) in lower.match_indices("$env:programdata") {
        assert!(
            lower[at..].starts_with("$env:programdata 'tnw-probe")
                || lower[at..].starts_with("$env:programdata\\"),
            "{file}: ProgramData is used for something other than the folder `tnw-probe`: `{}`",
            lower[at..].lines().next().unwrap_or("")
        );
    }
}

/// `first-run.yml` may install two kinds of package with the package manager of the runner, and
/// nothing else (decision 0111): the published package of tenawa, and the official packages of
/// Claude Code and of Codex, each into a scratch folder of the run. It is read as text, like the
/// other buttons. It shares the checks of `assert_a_button_that_reads` with them (the button is the
/// only trigger, the permission is `contents: read`, no word of publishing, of secrets or of a
/// token) with the one word `npm ` taken off the list and the ways of running a fetched command
/// added, and adds: the three new inputs are choices with exactly the listed options and the
/// listed default; the inputs reach a script only as the three environment variables of the job;
/// every word after `npm` is `install`, `uninstall` or `--version`, and nothing that could hide
/// that word follows it; the installs are exactly three lines (tenawa, Claude Code, Codex) and the
/// uninstall exactly one, each with the scratch folder of the run in `--prefix "$FR/`, from the
/// registry, and each names a package of the pinned list; no address but the registry; the one
/// step that may fail quietly is the step of the agents; the agents are only started, looked at
/// and ended (no prompt, no text sent to them).
#[test]
fn the_first_run_workflow_installs_only_the_named_packages_into_scratch_folders_and_publishes_nothing() {
    let file = ".github/workflows/first-run.yml";
    let mut forbidden: Vec<&str> =
        BUTTON_FORBIDDEN_WORDS.iter().copied().filter(|word| *word != "npm ").collect();
    assert_eq!(forbidden.len(), BUTTON_FORBIDDEN_WORDS.len() - 1, "`npm ` is on the list once");
    // Other ways to run a command that was fetched, or to hide the word after `npm`.
    forbidden.extend([
        "npx",
        "bunx",
        "bun x",
        "node -e",
        "node --eval",
        "node -p",
        "node --print",
        "${ifs}",
        "$ifs",
        "upload-artifact",
        "curl ",
    ]);
    let text = assert_a_button_that_reads(file, &forbidden);
    let lines: Vec<&str> = text.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    // The lines under the line `at` (deeper than it), blank lines left out.
    let under = |at: usize| -> Vec<&str> {
        lines[at + 1..]
            .iter()
            .copied()
            .take_while(|line| line.trim().is_empty() || indent(line) > indent(lines[at]))
            .filter(|line| !line.trim().is_empty())
            .collect()
    };
    let line_of = |wanted: &str| {
        lines
            .iter()
            .position(|line| line.trim() == wanted)
            .unwrap_or_else(|| panic!("{file}: a line `{wanted}`"))
    };

    // The three new inputs are choices from a fixed list, with a default that is the first option:
    // free text would reach a script.
    let inputs = under(line_of("inputs:"));
    let key_indent = indent(inputs[0]);
    for (name, options) in [
        ("install", ["archive", "npm"]),
        ("remove", ["tenawa-first", "npm-first"]),
        ("agents", ["none", "two"]),
    ] {
        let at = inputs
            .iter()
            .position(|line| indent(line) == key_indent && line.trim() == format!("{name}:"))
            .unwrap_or_else(|| panic!("{file}: an input `{name}`"));
        let block: Vec<&str> =
            inputs[at + 1..].iter().copied().take_while(|line| indent(line) > key_indent).collect();
        assert!(block.iter().any(|line| line.trim() == "type: choice"), "{file}: `{name}` is a choice");
        assert!(
            !block.iter().any(|line| line.trim().starts_with("type: string")),
            "{file}: `{name}` is not free text"
        );
        let options_at = block.iter().position(|line| line.trim() == "options:").expect("a list of options");
        let listed: Vec<&str> =
            block[options_at + 1..].iter().filter_map(|line| line.trim().strip_prefix("- ")).collect();
        assert_eq!(listed, options, "{file}: the options of `{name}`");
        let default = block.iter().find_map(|line| line.trim().strip_prefix("default: ")).expect("a default");
        assert_eq!(default, options[0], "{file}: the default of `{name}`");
    }

    // The inputs reach a script only as environment variables of the job (one each); everywhere else
    // an input is read by the workflow itself (an `if:`, the matrix), never put into a script.
    for name in ["install", "remove", "agents"] {
        let reads: Vec<&&str> =
            lines.iter().filter(|line| line.trim() == format!("{name}: ${{{{ inputs.{name} }}}}")).collect();
        assert_eq!(reads.len(), 1, "{file}: `inputs.{name}` is read into the environment once");
    }
    for line in lines.iter().filter(|line| line.contains("inputs.")) {
        let line = line.trim();
        assert!(
            line.starts_with("if: ")
                || line.contains("[inputs.targets]")
                || ["install", "remove", "agents"]
                    .iter()
                    .any(|name| line == format!("{name}: ${{{{ inputs.{name} }}}}")),
            "{file}: `{line}` reads an input where only the environment, an `if:` and the matrix may"
        );
    }

    // Every word after `npm` (a space or a tab between) is `install`, `uninstall` or `--version`:
    // no `publish`, `exec`, `login`, `pack`... After `npm` there is no backslash, `$`, quote or
    // backtick that could hide the word that follows.
    let (mut installs, mut uninstalls) = (0, 0);
    for (at, _) in text.match_indices("npm") {
        match text[at + 3..].chars().next() {
            Some(' ' | '\t') => {
                let word = text[at + 3..].split_whitespace().next().unwrap_or("");
                assert!(
                    ["install", "uninstall", "--version"].contains(&word),
                    "{file}: `npm {word}` is not `npm install`, `npm uninstall` or `npm --version`"
                );
                installs += usize::from(word == "install");
                uninstalls += usize::from(word == "uninstall");
            }
            Some(hiding @ ('\\' | '$' | '"' | '\'' | '`')) => {
                panic!("{file}: `npm{hiding}` could hide the word after `npm`")
            }
            _ => {}
        }
    }
    assert_eq!(installs, 3, "{file}: three installs (tenawa, Claude Code, Codex)");
    assert_eq!(uninstalls, 1, "{file}: one uninstall (tenawa)");
    // Each install goes into a scratch folder of the run, from the registry, without the audit
    // request, and the package is one of the three that are pinned by name, with its own folder.
    let pinned = [
        ("\"tenawa@$ws_version\"", "\"$fr/npm-global\""),
        ("@anthropic-ai/claude-code@latest", "\"$fr/agents\""),
        ("@openai/codex@latest", "\"$fr/agents\""),
    ];
    let mut seen = Vec::new();
    for line in lines.iter().filter(|line| line.contains("npm install")) {
        for needed in [" -g --prefix \"$fr/", "--registry https://registry.npmjs.org/ ", "--no-audit"] {
            assert!(line.contains(needed), "{file}: `{}` lacks `{needed}`", line.trim());
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let after = words.iter().position(|word| *word == "--no-fund").expect("`--no-fund`") + 1;
        let package = words[after];
        let (_, folder) = pinned
            .iter()
            .find(|(name, _)| *name == package)
            .unwrap_or_else(|| panic!("{file}: `{}` installs `{package}`, which is not pinned", line.trim()));
        assert!(
            line.contains(&format!("--prefix {folder} ")),
            "{file}: `{package}` goes into {folder}: `{}`",
            line.trim()
        );
        assert_eq!(
            words.len() - after - 1,
            usize::from(package != pinned[0].0) * 2,
            "{file}: the rest of the line"
        );
        seen.push(package);
    }
    seen.sort_unstable();
    let mut expected: Vec<&str> = pinned.iter().map(|(name, _)| *name).collect();
    expected.sort_unstable();
    assert_eq!(seen, expected, "{file}: each pinned package is installed once");
    for line in lines.iter().filter(|line| line.contains("npm uninstall")) {
        assert_eq!(
            line.trim(),
            "npm uninstall -g --prefix \"$fr/npm-global\" tenawa",
            "{file}: the one uninstall"
        );
    }
    assert!(
        text.matches("https://").count() == text.matches("https://registry.npmjs.org/").count(),
        "{file}: an address other than the registry"
    );

    // The one place where a failure may be ignored is the step of the agents: `continue-on-error` is
    // in the file once, as a key of that step, which runs only for `agents = two` with the program
    // built here, has a time limit of its own, and sends nothing to the agents but the start.
    assert_eq!(text.matches("continue-on-error").count(), 1, "{file}: `continue-on-error` once");
    let at = lines.iter().position(|line| line.trim() == "continue-on-error: true").unwrap();
    let step_at = (0..at).rev().find(|n| lines[*n].trim_start().starts_with("- name:")).unwrap();
    let step_end =
        (at..lines.len()).find(|n| lines[*n].trim_start().starts_with("- ")).unwrap_or(lines.len());
    let step = lines[step_at..step_end].join("\n");
    assert!(
        step.contains("if: ${{ !cancelled() && inputs.agents == 'two' && inputs.install == 'archive' }}"),
        "{file}: the step that may fail quietly is the step of the agents"
    );
    assert!(step.contains("timeout-minutes: 6"), "{file}: the step of the agents has a limit of its own");
    for sent in ["--prompt", "--bypass", " say ", "press", "--text", "--keys"] {
        assert!(!step.contains(sent), "{file}: the step of the agents sends `{sent}`");
    }
    // What is typed into a session anywhere else goes to the shell session of the first use only.
    for line in lines.iter().filter(|line| line.contains("tw say")) {
        assert!(line.contains("--id first-run "), "{file}: `{}` types into another session", line.trim());
    }
    // The definitions are named `fr-claude` and `fr-codex` and no other session is started.
    for line in lines.iter().filter(|line| line.contains("tw start_session")) {
        assert!(
            line.contains("--agent \"$1\" --name \"$1\""),
            "{file}: `{}` starts something other than the pair of the step",
            line.trim()
        );
    }
    assert!(step.contains("for pair in \"fr-claude $has_claude\" \"fr-codex $has_codex\"; do"));
}

/// Every 64-digit hexadecimal number in the workflows is the SHA-256 of the engine's Windows
/// build, and it is the one that is written in `tenawa-core` (decision 0100): one place, the
/// copies are checked here. (The workflow of the probe is not edited for this: its first job is
/// pinned by its own test.)
#[test]
fn the_windows_build_hash_is_written_in_one_place() {
    let one_place = tenawa_core::engine::TESTED_WINDOWS_SHA256;
    assert_eq!(one_place.len(), 64);
    assert!(one_place.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
    let mut copies = 0;
    for entry in fs::read_dir(root().join(".github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at].is_ascii_digit() || (b'a'..=b'f').contains(&bytes[at]) {
                let start = at;
                while at < bytes.len() && (bytes[at].is_ascii_digit() || (b'a'..=b'f').contains(&bytes[at])) {
                    at += 1;
                }
                if at - start == 64 {
                    copies += 1;
                    assert_eq!(
                        &text[start..at],
                        one_place,
                        "{}: a SHA-256 that is not TESTED_WINDOWS_SHA256 of tenawa-core",
                        path.display()
                    );
                }
            } else {
                at += 1;
            }
        }
    }
    assert!(copies >= 2, "the probe workflow carries the value twice; found {copies}");
    let printed = Command::new(env!("CARGO_BIN_EXE_xtask")).arg("engine-windows-sha256").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&printed.stdout).trim(), one_place);
}

/// The two jobs of `check.yml` as text: the macOS and Linux job (`check`) and the Windows job.
fn check_jobs() -> (String, String) {
    let workflow = fs::read_to_string(root().join(".github/workflows/check.yml")).unwrap();
    let lines: Vec<&str> = workflow.lines().collect();
    let from = lines.iter().position(|line| *line == "  check:").expect("the check job");
    let windows_comment =
        lines.iter().position(|line| line.starts_with("  # Windows")).expect("the Windows job");
    let windows = lines.iter().position(|line| *line == "  windows:").expect("the Windows job");
    let mut first = lines[from..windows_comment].to_vec();
    while first.last().is_some_and(|line| line.is_empty()) {
        first.pop();
    }
    let code: Vec<&str> =
        lines[windows..].iter().copied().filter(|line| !line.trim_start().starts_with('#')).collect();
    (format!("{}\n", first.join("\n")), code.join("\n"))
}

/// The macOS and Linux job of the automatic check is not changed by the Windows work (decision
/// 0100): what it is, as the review read it, has this SHA-256.
const CHECK_JOB_SHA256: &str = "0b6e2d96112ba71a71f155b9188b6b1059a7070812a9255d38000a96e2b990ce";

#[test]
fn the_macos_and_linux_job_of_the_check_is_the_one_that_was_reviewed() {
    let (first, _) = check_jobs();
    assert_eq!(
        sha256_hex(first.as_bytes()),
        CHECK_JOB_SHA256,
        "the macOS and Linux job of check.yml changed; the Windows work does not touch it. If the change is on \
         purpose, review it and put the new SHA-256 in CHECK_JOB_SHA256"
    );
}

/// The Windows job takes the engine's Windows build from the release list and runs nothing from
/// it before it has been compared with the release list's value AND with the pin of
/// `tenawa-core`; no installer script is run.
#[test]
fn the_windows_job_of_the_check_unpacks_the_engine_only_when_both_hashes_match() {
    let (_, windows) = check_jobs();
    for needed in [
        "engine-version",
        "engine-windows-sha256",
        "https://releases.herdr.dev/core/",
        "StartsWith('https://releases.herdr.dev/')",
        "Get-FileHash",
        "-ne $listed",
        "-ne $pinned",
        "TESTED_WINDOWS_SHA256",
        "Nothing was unpacked",
    ] {
        assert!(windows.contains(needed), "the Windows job does not contain `{needed}`");
    }
    let compared = windows.find("-ne $listed").unwrap();
    let unpacked = windows.find("Expand-Archive").expect("the build is unpacked");
    assert!(compared < unpacked, "the build is unpacked before it was compared");
    assert_eq!(windows.matches("Expand-Archive").count(), 1);
    // The comparison is an `or` of both: a download that equals only one of them stops.
    assert!(windows.contains("if (($found -ne $listed) -or ($found -ne $pinned))"));
    let lower = windows.to_lowercase();
    for refused in
        ["install.sh", "install.ps1", "invoke-expression", "| iex", "iex ", "| sh", "start-process"]
    {
        assert!(!lower.contains(refused), "the Windows job must not contain `{refused}`");
    }
    // Nothing of the download is started but through the test space, by the tests.
    assert!(!lower.contains("herdr-core.exe server"), "the Windows job starts the engine itself");
}

/// The guard is built before any test runs, and the tests are the ones the plan names, run to the
/// end whatever fails (`--no-fail-fast`); their names are counted at the end.
#[test]
fn the_windows_job_of_the_check_builds_the_guard_runs_the_engine_tests_and_counts_their_names() {
    let (_, windows) = check_jobs();
    let build =
        windows.find("cargo build -p tenawa-testkit --bins").expect("the guard and the helper are built");
    let first_test = windows.find("cargo test").expect("tests are run");
    assert!(build < first_test, "the guard is built after a test run");
    for needed in [
        "cargo test --no-fail-fast -p tenawa-engine -p tenawa-testkit",
        "cargo test --no-fail-fast -p tenawa --test windows_status",
        "cargo test --no-fail-fast -p tenawa-store",
        "cargo test --no-fail-fast -p tenawa-win",
        "cargo build -p tenawa --bin tenawa 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa --test windows_serve -- --test-threads=1 --show-output 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa --test windows_service_pipe -- --show-output 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa --test windows_service_client -- --show-output 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa --lib -- service_body::handed_in assemble::tests 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa --lib -- upkeep::tests 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa --lib -- pipe_listener::tests 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa --lib -- cli::windows_refusals cli::serve::refusals cli::mcp::tests 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa-tools --test hiding 2>&1 | Tee-Object -FilePath $hiding",
        "cargo test --no-fail-fast -p tenawa-tools --test ended_hidden 2>&1 | Tee-Object -FilePath $ended",
        "cargo test --no-fail-fast -p tenawa-core --lib -- every_tool_and_action engine_call_and_accounts",
        "cargo test --no-fail-fast -p tenawa-agents --test name_rules",
        "cargo test --no-fail-fast -p tenawa-tools --test windows_gate",
        "cargo test --no-fail-fast -p tenawa-engine --test windows_facts -- --ignored --test-threads=1 --show-output 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa-core 2>&1 | Tee-Object -FilePath (Join-Path $env:RUNNER_TEMP 'windows-suite-tenawa-core.log') | Out-Null",
        "cargo test --no-fail-fast -p tenawa-session 2>&1 | Tee-Object -FilePath (Join-Path $env:RUNNER_TEMP 'windows-suite-tenawa-session.log') | Out-Null",
        "cargo test --no-fail-fast -p tenawa-agents 2>&1 | Tee-Object -FilePath (Join-Path $env:RUNNER_TEMP 'windows-suite-tenawa-agents.log') | Out-Null",
        "cargo test --no-fail-fast -p tenawa-alerts 2>&1 | Tee-Object -FilePath (Join-Path $env:RUNNER_TEMP 'windows-suite-tenawa-alerts.log') | Out-Null",
        "cargo test --no-fail-fast -p tenawa-link 2>&1 | Tee-Object -FilePath (Join-Path $env:RUNNER_TEMP 'windows-suite-tenawa-link.log') | Out-Null",
        "cargo test --no-fail-fast -p tenawa-tools 2>&1 | Tee-Object -FilePath (Join-Path $env:RUNNER_TEMP 'windows-suite-tenawa-tools.log') | Out-Null",
        "TENAWA_TEST_HC=",
    ] {
        assert!(windows.contains(needed), "the Windows job does not contain `{needed}`");
    }
    for name in [
        "hello_is_answered_over_the_pipe",
        "a_program_run_in_a_terminal_shows_its_output",
        "no_pipe_is_engine_down_and_nothing_is_sent",
        "a_busy_pipe_is_tried_again_until_the_limit",
        "a_pipe_with_a_wider_access_list_gets_no_byte",
        "a_pipe_owned_by_another_identity_gets_no_byte",
        "status_says_the_engine_version_of_the_space",
        "status_speaks_the_language_of_the_settings_whatever_the_display_language_is",
        "status_without_a_language_in_the_settings_runs_to_its_end_in_the_display_language",
        // The store (decision 0101).
        "the_data_folder_is_made_protected",
        "a_widened_folder_is_repaired",
        "a_file_with_an_entry_for_everyone_is_repaired",
        "a_folder_owned_by_another_identity_is_refused",
        "a_file_held_open_is_replaced_after_a_retry",
        "the_folders_are_under_local_app_data_and_home_is_not_read",
        "what_the_store_makes_is_owned_by_the_account_even_when_elevated",
        "an_administrators_owned_file_with_the_exact_list_is_taken_back",
        "an_administrators_owned_file_with_a_wider_list_is_refused_and_says_what_to_do",
        "a_definition_file_with_an_entry_for_everyone_is_repaired",
        "a_reparse_point_is_refused",
        "a_file_where_a_folder_should_be_is_refused",
        "the_temporary_file_of_a_replace_is_the_accounts_alone",
        // The table of tools that Windows may use and its gate (W1-b).
        "every_tool_and_action_is_either_allowed_on_windows_or_refused",
        "a_changing_tool_is_refused_with_unsupported_and_reaches_nothing",
        "engine_call_and_accounts_are_refused_on_windows",
        "a_tool_is_listed_on_windows_exactly_when_the_whole_tool_is_allowed_there",
        "the_changing_tools_of_the_table_reach_the_engine_and_a_hidden_session_answers_as_one_that_is_not_there",
        "a_dispatcher_of_the_windows_table_lists_only_the_tools_of_that_table",
        "nothing_can_be_made_in_the_folder_and_what_is_there_can_still_be_read",
        "an_upper_case_exe_name_is_recognized",
        // The rig: a child at the medium integrity level (W1-c).
        "an_engine_started_at_medium_is_greeted_through_the_ordinary_branch",
        "a_medium_process_cannot_open_an_engine_started_elevated",
        "a_store_written_elevated_opens_at_medium",
        // The rig for a child that keeps running, and the five lines the service phase waits for (tenth plan, S1-a).
        "a_child_that_dies_leaves_no_process_of_its_job",
        "a_grandchild_of_the_rig_keeps_the_token",
        "a_pipe_made_at_medium_is_the_accounts_alone_and_carries_no_label",
        "an_engine_started_outside_the_job_answers_two_processes_inside_it",
        "a_stand_in_service_ends_on_ctrl_break",
        "the_rig_child_reads_medium_and_the_parent_high",
        "the_engine_the_space_ends_is_the_one_that_serves_its_pipe",
    ] {
        // In the list that is counted, and not only somewhere in the job.
        let counted = &windows[windows.find("$names = @(").expect("the counted names")..];
        let counted = &counted[..counted.find("\n          )").unwrap()];
        assert!(counted.contains(&format!("'{name}'")), "the name `{name}` is not counted");
        // Each name is a test of this repository, in the file the job runs.
        let found = [
            "crates/tenawa-engine/tests/windows_pipe.rs",
            "crates/tenawa/tests/windows_status.rs",
            "crates/tenawa-store/tests/windows_store.rs",
            "crates/tenawa-store/tests/windows_foreign_owner.rs",
            "crates/tenawa-store/src/fsio.rs",
            "crates/tenawa-core/src/tools.rs",
            "crates/tenawa-agents/tests/name_rules.rs",
            "crates/tenawa-tools/tests/windows_gate.rs",
            "crates/tenawa-engine/tests/windows_medium.rs",
            "crates/tenawa-store/tests/windows_medium.rs",
            "crates/tenawa-engine/tests/windows_job.rs",
            "crates/tenawa-engine/tests/windows_start.rs",
            "crates/tenawa-testkit/tests/windows_job.rs",
            "crates/tenawa-testkit/src/refuse.rs",
        ]
        .iter()
        .any(|file| fs::read_to_string(root().join(file)).unwrap().contains(&format!("fn {name}(")));
        assert!(found, "no test named `{name}` in the test files of the Windows job");
    }
    // The tests that hide sessions are counted by number, file by file: the number the job demands
    // of each file is the number of tests in it, and the pattern that counts them is the one that
    // was reviewed (a looser one would count what is not a passed test).
    for (file, log) in
        [("hiding.rs", "windows-hiding-tests.log"), ("ended_hidden.rs", "windows-ended-hidden-tests.log")]
    {
        let text = fs::read_to_string(root().join("crates/tenawa-tools/tests").join(file)).unwrap();
        let in_file =
            text.lines().filter(|line| *line == "#[test]" || line.starts_with("#[tokio::test")).count();
        let stem = file.trim_end_matches(".rs");
        assert!(
            windows.contains(&format!("@('{log}', {in_file}, '{stem}')")),
            "the job does not demand that all {in_file} tests of {file} ran to ok"
        );
    }
    assert!(
        windows.contains("Where-Object { $_ -match '^test .+ \\.\\.\\. ok$' }"),
        "the pattern that counts the tests that hide sessions is not the reviewed one"
    );
    assert!(windows.contains("if ($ok -ne $file[1]) { throw"), "a count that is wrong does not fail the job");
    assert!(
        windows.contains("throw \"these tests did not run to `ok`"),
        "a missing name does not fail the job"
    );
}

/// Every test step of the Windows job runs even after another test step failed, so that one run
/// shows everything; none runs when the engine build or the guard is missing (then there is
/// nothing to test against), and no step may fail without the job being red.
#[test]
fn every_test_step_of_the_windows_job_runs_after_a_failed_one_but_not_without_the_engine_and_the_guard() {
    let (_, windows) = check_jobs();
    let steps: Vec<&str> = windows.split("\n      - ").skip(1).collect();
    let find = |needle: &str| steps.iter().copied().filter(|step| step.contains(needle)).collect::<Vec<_>>();
    // The two steps the others depend on have the names the conditions use.
    let engine = find("name: The engine build that is tested");
    let guard = find("name: The guard that stands in front of the engine");
    assert!(engine.len() == 1 && engine[0].contains("id: engine"), "the engine step has no `id: engine`");
    assert!(guard.len() == 1 && guard[0].contains("id: guard"), "the guard step has no `id: guard`");
    let mut dependent = 0;
    for step in &steps {
        if step.contains("cargo test") || step.contains("name: The tests that must have run, counted") {
            dependent += 1;
            let condition = step.lines().find(|line| line.trim_start().starts_with("if:")).unwrap_or("");
            for needed in
                ["!cancelled()", "steps.engine.outcome == 'success'", "steps.guard.outcome == 'success'"]
            {
                assert!(condition.contains(needed), "a test step lacks `{needed}` in its condition: {step}");
            }
            assert!(
                !condition.contains("always()"),
                "a test step runs even when the engine is missing: {step}"
            );
        }
    }
    assert_eq!(dependent, 11, "ten test steps and the counting step");
    assert!(!windows.contains("continue-on-error"), "a failed step must make the job red");
    // What of `tenawa-tools` runs, line by line: the gate's file and the two files that hide sessions in steps of
    // their own (their tests are counted by name and by number, decision 0101), and then the whole crate in the step
    // of the suites (decision 0115), into a log of its own that is counted against a floor. No other run of the crate
    // creeps in, and none of these leaves unseen.
    let tools: Vec<&str> = windows
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("cargo test") && line.contains("tenawa-tools"))
        .collect();
    assert_eq!(
        tools,
        [
            "cargo test --no-fail-fast -p tenawa-tools --test windows_gate 2>&1 | Tee-Object -FilePath $log -Append",
            "cargo test --no-fail-fast -p tenawa-tools --test hiding 2>&1 | Tee-Object -FilePath $hiding",
            "cargo test --no-fail-fast -p tenawa-tools --test ended_hidden 2>&1 | Tee-Object -FilePath $ended",
            "cargo test --no-fail-fast -p tenawa-tools 2>&1 | Tee-Object -FilePath (Join-Path $env:RUNNER_TEMP 'windows-suite-tenawa-tools.log') | Out-Null",
        ],
        "the runs of tenawa-tools in the Windows job are not the reviewed four"
    );
}

/// The three tests that run a child at the medium integrity level (the rig of `tenawa-testkit`)
/// each say one line, `RIG=built` or `RIG=unknown <step>: <reason>`. The Windows job copies those
/// lines into the summary of the job (before anything can fail the counting step), and fails when
/// one of the three ran to `ok` and said nothing, so that a green job cannot hide a rig that was
/// not built. Without `--show-output` the lines of a test that passed are not in the log.
#[test]
fn the_windows_job_shows_what_the_rig_said_and_fails_when_a_rig_test_said_nothing() {
    let (_, windows) = check_jobs();
    let rig_tests = [
        (
            "an_engine_started_at_medium_is_greeted_through_the_ordinary_branch",
            "crates/tenawa-engine/tests/windows_medium.rs",
        ),
        (
            "a_medium_process_cannot_open_an_engine_started_elevated",
            "crates/tenawa-engine/tests/windows_medium.rs",
        ),
        ("a_store_written_elevated_opens_at_medium", "crates/tenawa-store/tests/windows_medium.rs"),
    ];
    // The three names are the ones the job looks for the lines of.
    let from = windows.find("$rigNames = @(").expect("the job lists the tests of the rig");
    let list = &windows[from..from + windows[from..].find("\n          )").unwrap()];
    for (name, file) in rig_tests {
        assert!(list.contains(&format!("'{name}'")), "the job does not look for the rig line of `{name}`");
        // The test is in the file the job runs, and it says its line through the words of the rig.
        let text = fs::read_to_string(root().join(file)).unwrap();
        let start = text.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("no test `{name}` in {file}"));
        let body = &text[start..];
        let body = &body[..body.find("\n}\n").unwrap()];
        assert!(body.contains("built_line()"), "`{name}` never says `RIG=built`");
        // The refusal of the rig is said where the child is run, whatever else the test says.
        let run = body.find("run_child_test(").unwrap_or_else(|| panic!("`{name}` runs no child"));
        assert!(
            body[run..].chars().take(400).collect::<String>().contains("say_unknown("),
            "`{name}` does not say `RIG=unknown` when its child cannot be made"
        );
    }
    // The lines are in the log only when the output of passing tests is shown.
    let lines: Vec<&str> = windows.lines().collect();
    for runs in [
        "cargo test --no-fail-fast -p tenawa-engine -p tenawa-testkit",
        "cargo test --no-fail-fast -p tenawa-store",
    ] {
        let line =
            lines.iter().find(|line| line.contains(runs)).unwrap_or_else(|| panic!("no step runs `{runs}`"));
        assert!(
            line.contains("-- --show-output"),
            "`{runs}` does not show the output of the tests that passed: {line}"
        );
    }
    // Where a line is read from: the section of the test, and a line that starts with `RIG=`.
    for needed in [
        r"'^---- (\S+) stdout ----$'",
        "Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value $rigSummary",
        "$rigSummary | ForEach-Object { Write-Host $_ }",
        "$silent = @($lineNames | Where-Object { -not $rigSaid.ContainsKey($_) })",
        "if ($silent.Count -gt 0) { throw",
        "said nothing about their rig, retry or service-phase line",
    ] {
        assert!(windows.contains(needed), "the counting step does not contain `{needed}`");
    }
    // The summary is written before the first thing that can fail the step, and the failure for a
    // test that said nothing comes after the one for a test that did not run (it is only said of
    // a test that ran).
    let written = windows.find("Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY").unwrap();
    let not_run = windows.find("if ($missing.Count -gt 0) { throw").unwrap();
    let silent = windows.find("if ($silent.Count -gt 0) { throw").unwrap();
    assert!(written < not_run, "the lines of the rig are written after something that can fail the step");
    assert!(not_run < silent, "a test that did not run is reported as one that said nothing");
    // The children are ignored tests, so that nothing but their parent runs them.
    for file in
        ["crates/tenawa-engine/tests/windows_medium.rs", "crates/tenawa-store/tests/windows_medium.rs"]
    {
        let text = fs::read_to_string(root().join(file)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let children: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains("fn rig_child_"))
            .map(|(at, _)| at)
            .collect();
        assert!(!children.is_empty(), "{file} has no child test");
        for at in children {
            let before = lines[at.saturating_sub(3)..at].join("\n");
            assert!(before.contains("#[ignore"), "a child test of {file} is not ignored: {}", lines[at]);
        }
    }
}

/// The counting step counts a test only when its whole line says `ok`: the line starts with
/// `test `, has the name (after a module path, if there is one) and ends with ` ... ok`. A looser
/// pattern (the bare name) would count a test that is `ignored`, or one whose name is on a `FAILED`
/// line, as one that ran. The whole shape is pinned, in both places the job asks the question.
#[test]
fn the_counting_step_counts_a_test_only_by_its_whole_ok_line() {
    let (_, windows) = check_jobs();
    let pattern = r"'^test (\S+::)?' + [regex]::Escape(";
    for (what, needed) in [
        (
            "the names that must have run",
            r"$missing = @($names | Where-Object { -not ($log -match ('^test (\S+::)?' + [regex]::Escape($_) + ' \.\.\. ok$')) })",
        ),
        (
            "the tests that say a line",
            r"$ranOk = [bool]($log -match ('^test (\S+::)?' + [regex]::Escape($name) + ' \.\.\. ok$'))",
        ),
    ] {
        assert!(
            windows.contains(needed),
            "the pattern that counts {what} is not the reviewed one: `{needed}`"
        );
    }
    assert_eq!(windows.matches(pattern).count(), 2, "a third way of asking whether a named test ran to ok");
}

/// What the counting step looks for by name, it can find only if there is one test of the name:
/// the pattern lets a module path stand before the name, so a second test with the same last
/// segment, in another module or crate, would make a line of the log mean either of them.
#[test]
fn every_counted_name_is_the_name_of_exactly_one_test_of_the_workspace() {
    let (_, windows) = check_jobs();
    let from = windows.find("$names = @(").expect("the counted names");
    let list = &windows[from..from + windows[from..].find("\n          )").unwrap()];
    let names: Vec<&str> = list
        .lines()
        .skip(1)
        .filter_map(|line| line.trim().strip_prefix('\''))
        .map(|rest| rest.split('\'').next().unwrap())
        .collect();
    assert!(names.len() >= 27, "the list of counted names was not read: {names:?}");
    let mut sources = String::new();
    fn collect(folder: &Path, into: &mut String) {
        for entry in fs::read_dir(folder).unwrap().map(Result::unwrap) {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "target" && !name.starts_with('.') {
                    collect(&path, into);
                }
            } else if name.ends_with(".rs") && !path.ends_with("xtask/tests/dist.rs") {
                // (This file names tests in text; it defines none of them.)
                into.push_str(&fs::read_to_string(&path).unwrap());
                into.push('\n');
            }
        }
    }
    collect(&root().join("crates"), &mut sources);
    collect(&root().join("xtask"), &mut sources);
    for name in names {
        let defined = sources.matches(&format!("fn {name}(")).count();
        assert_eq!(
            defined, 1,
            "`{name}` is counted by name, and is defined {defined} times in the workspace"
        );
    }
}

/// The three tests that came with the base unit of the Windows work (the value of the service's
/// pipe in the store, and the reader of the process's own account and integrity level) are run by
/// the Windows job and counted by name: the store tests by the step that runs the whole store, the
/// reader by a step of its own (a new crate, whose test file no other step runs). Each is a test
/// of the file named here (and, by the guard of unique names, of no other file).
#[test]
fn the_windows_job_runs_and_counts_the_tests_of_the_service_pipe_value_and_of_the_token_reader() {
    let (_, windows) = check_jobs();
    let from = windows.find("$names = @(").expect("the counted names");
    let list = &windows[from..from + windows[from..].find("\n          )").unwrap()];
    for (name, file, step) in [
        (
            "the_service_pipe_value_is_made_once_and_is_the_accounts_alone",
            "crates/tenawa-store/tests/windows_store.rs",
            "cargo test --no-fail-fast -p tenawa-store -- --show-output",
        ),
        (
            "a_client_reads_the_value_and_makes_nothing",
            "crates/tenawa-store/tests/windows_store.rs",
            "cargo test --no-fail-fast -p tenawa-store -- --show-output",
        ),
        (
            "the_process_reads_its_own_account_and_integrity_once",
            "crates/tenawa-win/tests/windows_token.rs",
            "cargo test --no-fail-fast -p tenawa-win -- --show-output",
        ),
    ] {
        assert!(list.contains(&format!("'{name}'")), "the job does not count `{name}`");
        let text = fs::read_to_string(root().join(file)).unwrap();
        let at = text.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("no test `{name}` in {file}"));
        let before = &text[..at];
        assert!(
            before.trim_end().ends_with("#[test]"),
            "`{name}` in {file} is not a test (no `#[test]` right before it)"
        );
        assert!(text.contains("#![cfg(windows)]"), "{file} is not compiled for Windows only");
        assert!(windows.contains(step), "no step of the Windows job runs `{step}` (for `{name}`)");
    }
}

/// The tests of the body and the shapes of the service that do not depend on the operating system
/// (the body over a listener that is handed in, the two shapes, the method fence, the assembly)
/// run on Windows, and the job runs exactly those, by filters on the module path (`cargo test -p
/// tenawa` as a whole also runs tests that need the engine or Unix). The ten of `handed_in`, the five
/// of the assembly and the three of the fence are counted by name, each a test of the file named
/// here and of no other (the unique-name guard); the module `upkeep::tests`, whose tests that are
/// not Unix-only the base unit opened, is counted by the `ok` lines of its module, and the number the
/// job demands is the number of tests of that module that are not marked for Unix only.
#[test]
fn the_windows_job_runs_the_body_and_the_shapes_of_the_service_and_counts_what_ran() {
    let (_, windows) = check_jobs();
    let from = windows.find("$names = @(").expect("the counted names");
    let list = &windows[from..from + windows[from..].find("\n          )").unwrap()];
    let body = "crates/tenawa/src/service_body.rs";
    let assembly = "crates/tenawa/src/assemble.rs";
    let fence = "crates/tenawa-engine/src/fence.rs";
    let cli = "crates/tenawa/src/cli/mod.rs";
    let serve = "crates/tenawa/src/cli/serve.rs";
    let mcp = "crates/tenawa/src/cli/mcp.rs";
    let named: [(&str, &str, &str); 37] = [
        ("the_service_body_runs_over_a_listener_that_is_handed_in", body, "mod handed_in {"),
        (
            "the_local_profile_runs_four_jobs_and_the_ops_of_the_assembly_and_the_entrance",
            body,
            "mod handed_in {",
        ),
        (
            "the_entrance_of_the_local_profile_opens_for_a_key_on_loopback_and_takes_no_request_to_join",
            body,
            "mod handed_in {",
        ),
        (
            "the_entrance_of_the_local_profile_stays_closed_when_the_settings_switch_it_off",
            body,
            "mod handed_in {",
        ),
        (
            "an_outside_caller_of_the_local_profile_is_held_to_its_level_and_the_table_and_sees_nothing_hidden",
            body,
            "mod handed_in {",
        ),
        (
            "the_local_profile_posts_an_alert_to_a_webhook_at_once_and_none_of_a_hidden_session",
            body,
            "mod handed_in {",
        ),
        ("the_local_profile_sends_a_test_message_to_a_webhook_when_it_is_asked", body, "mod handed_in {"),
        ("the_local_profile_types_an_alert_into_the_session_that_is_a_target", body, "mod handed_in {"),
        ("a_windows_service_sends_only_the_listed_methods", body, "mod handed_in {"),
        ("every_rm_of_the_local_profile_names_a_record_that_ended_hidden", body, "mod handed_in {"),
        (
            "under_the_local_profile_a_captured_session_with_a_dead_holder_is_never_ended",
            body,
            "mod handed_in {",
        ),
        ("the_windows_service_dispatcher_refuses_what_its_table_leaves_out", body, "mod handed_in {"),
        (
            "a_tool_called_over_stdio_that_windows_does_not_list_is_refused_with_unsupported_and_reaches_nothing",
            body,
            "mod handed_in {",
        ),
        ("a_named_other_host_is_host_unknown_under_the_local_profile", body, "mod handed_in {"),
        ("a_joined_place_does_not_serve_under_the_local_profile", body, "mod handed_in {"),
        ("the_full_profile_is_what_unix_serves_today", body, "mod handed_in {"),
        (
            "under_the_local_profile_the_engine_is_started_when_and_only_when_the_setting_says_self",
            body,
            "mod handed_in {",
        ),
        ("nothing_is_started_when_no_choice_or_the_choice_external_was_made", body, "mod handed_in {"),
        ("the_start_of_the_engine_is_run_only_when_the_setting_says_self", body, "mod handed_in {"),
        ("the_sentences_of_the_engine_job_say_what_the_code_knows", body, "mod handed_in {"),
        ("the_declarations_are_the_registered_tools_in_table_order", assembly, "mod tests {"),
        ("on_every_system_but_windows_the_stdio_list_is_the_whole_list_unchanged", assembly, "mod tests {"),
        ("on_windows_the_stdio_list_is_the_tools_of_the_table_that_the_gate_reads", assembly, "mod tests {"),
        ("the_server_lists_what_the_operating_system_it_runs_on_allows", mcp, "mod tests {"),
        ("the_declarations_carry_the_hints_of_a_caller_who_may_do_everything", assembly, "mod tests {"),
        ("a_call_on_another_computer_is_given_longer_than_any_tool_may_take", assembly, "mod tests {"),
        ("what_troubles_the_alerts_is_the_last_error_until_it_is_over", assembly, "mod tests {"),
        ("the_assembly_holds_the_dispatcher_the_operations_and_the_named_jobs", assembly, "mod tests {"),
        ("the_listed_methods_go_through_to_the_engine", fence, "mod tests {"),
        ("every_other_method_is_refused_in_words_and_nothing_is_sent", fence, "mod tests {"),
        ("a_subscription_is_the_engines_and_an_attach_is_refused", fence, "mod tests {"),
        // The command line (the tenth plan, S2-b): what Windows refuses, said in both languages.
        ("windows_refuses_exactly_these_commands", cli, "mod windows_refusals {"),
        ("mcp_is_refused_on_windows_only_with_a_channel", cli, "mod windows_refusals {"),
        ("only_the_word_windows_makes_a_system_refuse_anything", cli, "mod windows_refusals {"),
        (
            "each_refusal_says_what_the_code_knows_in_both_languages_and_makes_nothing",
            cli,
            "mod windows_refusals {",
        ),
        (
            "a_refusal_of_the_service_of_windows_is_said_in_the_language_of_the_person_and_ends_with_1",
            serve,
            "mod refusals {",
        ),
        ("the_name_of_the_pipe_is_in_no_sentence_of_the_command", serve, "mod refusals {"),
    ];
    for (name, file, module) in named {
        assert!(list.contains(&format!("'{name}'")), "the job does not count `{name}`");
        let text = fs::read_to_string(root().join(file)).unwrap();
        let module_at = text.find(module).unwrap_or_else(|| panic!("no `{module}` in {file}"));
        let at = text.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("no test `{name}` in {file}"));
        assert!(module_at < at, "`{name}` is not in `{module}` of {file}, which the filter of the job names");
        // The attribute lines right before the function (an `async` is part of its line).
        let head = &text[..at];
        let head = head.strip_suffix("async ").unwrap_or(head);
        let attributes: Vec<&str> = head
            .lines()
            .rev()
            .skip(1)
            .map(str::trim)
            .take_while(|line| line.starts_with("#[") || line.starts_with("//"))
            .collect();
        assert!(
            attributes.iter().any(|line| *line == "#[test]" || line.starts_with("#[tokio::test")),
            "`{name}` in {file} is not a test"
        );
        // Nothing keeps the test from Windows: no attribute of Unix only on it, none on its module.
        assert!(!attributes.contains(&"#[cfg(unix)]"), "`{name}` is for Unix only");
        let module_head = &text[..module_at];
        let module_head = module_head.trim_end().trim_end_matches("#[cfg(test)]").trim_end();
        assert!(!module_head.ends_with("#[cfg(unix)]"), "the module of `{name}` is for Unix only");
    }
    // The module `handed_in` holds the twenty tests (a test added to it that is not counted by name is seen).
    let text = fs::read_to_string(root().join(body)).unwrap();
    let module = &text[text.find("mod handed_in {").unwrap()..];
    assert_eq!(module.matches("#[tokio::test").count() + module.matches("#[test]").count(), 20);
    // The modules of the command line hold four, two and one tests (the last is the stdio server's), which the job names (a test added to one of them that
    // is not counted by name is seen).
    for (file, module, tests) in
        [(cli, "mod windows_refusals {", 4), (serve, "mod refusals {", 2), (mcp, "mod tests {", 1)]
    {
        let text = fs::read_to_string(root().join(file)).unwrap();
        let from = text.find(module).unwrap();
        let inside = &text[from..];
        let inside = &inside[..inside.find("\n}\n").unwrap_or(inside.len())];
        assert_eq!(
            inside.matches("#[test]").count() + inside.matches("#[tokio::test").count(),
            tests,
            "{module}"
        );
    }
    // The module `upkeep::tests`: the tests that are not marked for Unix only are the number that is
    // demanded (31 when this was written).
    let text = fs::read_to_string(root().join("crates/tenawa/src/upkeep.rs")).unwrap();
    let lines: Vec<&str> = text[text.find("\nmod tests {").expect("the tests of upkeep")..].lines().collect();
    let mut open = 0;
    for (at, line) in lines.iter().enumerate() {
        let attribute = line.trim();
        if attribute != "#[test]" && !attribute.starts_with("#[tokio::test") {
            continue;
        }
        // Every attribute of the function counts, above the test attribute and below it, with a comment
        // between two attributes not hiding the ones before it (a `#[cfg(unix)]` between the test attribute
        // and the `fn` keeps the test from Windows all the same).
        let is_part = |line: &&str| {
            let line = line.trim_start();
            line.starts_with("#[") || line.starts_with("//")
        };
        let mut unix_only = false;
        let for_unix = |line: &str| matches!(line.trim(), "#[cfg(unix)]" | "#[cfg(not(windows))]");
        let mut back = at;
        while back > 0 && is_part(&lines[back - 1]) {
            back -= 1;
            unix_only |= for_unix(lines[back]);
        }
        let mut forward = at + 1;
        while forward < lines.len() && is_part(&lines[forward]) {
            unix_only |= for_unix(lines[forward]);
            forward += 1;
        }
        if !unix_only {
            open += 1;
        }
    }
    assert!(
        windows.contains(&format!("$upkeepExpected = {open}\n")),
        "the job does not demand {open} tests of upkeep::tests (the ones that are not for Unix only)"
    );
    // The module `pipe_listener::tests` (the listener of the service, the same on every operating system): every test
    // of it runs on Windows too, and the job demands their number, found in the source by the finder of tests (a test
    // added to the module without the number following fails here).
    let text = fs::read_to_string(root().join("crates/tenawa/src/pipe_listener.rs")).unwrap();
    let module = &text[text.find("\nmod tests {").expect("the tests of pipe_listener")..];
    assert!(
        !module.contains("#[cfg(unix)]") && !module.contains("#[cfg(not(windows))]"),
        "a test of the listener is for Unix only"
    );
    let in_module = test_functions(module).len();
    assert!(in_module >= 20, "the finder found only {in_module} tests of pipe_listener::tests");
    assert_eq!(
        in_module,
        module.matches("#[test]").count() + module.matches("#[tokio::test").count(),
        "the finder and the attributes of pipe_listener::tests disagree"
    );
    assert!(
        windows.contains(&format!("$listenerExpected = {in_module}\n")),
        "the job does not demand {in_module} tests of pipe_listener::tests"
    );
    for needed in [
        r"$listenerRan = @($log | Where-Object { $_ -match '^test (\S+::)?pipe_listener::tests::\S+ \.\.\. ok$' }).Count",
        "if ($listenerRan -ne $listenerExpected) { throw",
    ] {
        assert!(windows.contains(needed), "the counting step does not contain `{needed}`");
    }
    for needed in [
        r"$upkeepRan = @($log | Where-Object { $_ -match '^test (\S+::)?upkeep::tests::\S+ \.\.\. ok$' }).Count",
        "if ($upkeepRan -ne $upkeepExpected) { throw",
    ] {
        assert!(windows.contains(needed), "the counting step does not contain `{needed}`");
    }
}

/// The fact tests of the Windows job (decision 0115).
const FACT_FILE: &str = "crates/tenawa-engine/tests/windows_facts.rs";

/// The counting step of the Windows job takes the names of the facts from the table `FACTS` of the test file: the
/// table holds every name a test says, each said in exactly one place, and as many as it declares.
#[test]
fn every_fact_name_is_in_the_counting_table() {
    let source = fs::read_to_string(root().join(FACT_FILE)).unwrap();
    let from = source.find("const FACTS: [&str; ").expect("the table of fact names");
    let table = &source[from..from + source[from..].find("\n];").expect("the end of the table")];
    let declared: usize = table["const FACTS: [&str; ".len()..]
        .split(']')
        .next()
        .unwrap()
        .parse()
        .expect("the declared length");
    let mut names: Vec<&str> = table.split('"').skip(1).step_by(2).collect();
    assert_eq!(names.len(), declared, "the table does not hold as many names as it declares");
    assert!(
        names
            .iter()
            .all(|name| name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')),
        "a name the counting step would not read: {names:?}"
    );
    let code: String = source.chars().filter(|c| !c.is_whitespace()).collect();
    let written = |call: &'static str| -> Vec<&str> {
        code.split(call).skip(1).map(|rest| rest.split('"').next().unwrap()).collect()
    };
    let (mut said, asked) = (written("say(\""), written(".fact(\""));
    // (`fnsay(` is the one that is no call, and `Bench::fact` says the name it was handed.)
    assert_eq!(
        code.matches("say(").count(),
        said.len() + 2,
        "a fact is said under a name that is not written out"
    );
    assert_eq!(
        code.matches(".fact(").count(),
        asked.len(),
        "a fact is asked under a name that is not written out"
    );
    said.extend(asked);
    // Four names are said elsewhere: the port test of the real service, each once, and the counting step takes their
    // lines from the log of the tests.
    let serve = fs::read_to_string(root().join("crates/tenawa/tests/windows_serve.rs")).unwrap();
    for name in
        ["PORT-WILDCARD", "PORT-WILDCARD-LOOPBACK", "PORT-WILDCARD-PLAIN", "PORT-WILDCARD-PLAIN-LOOPBACK"]
    {
        let line = format!("\"WINFACT-{name}={{");
        assert_eq!(serve.matches(&line).count(), 1, "the port test does not say {name} once");
        said.push(name);
    }
    names.sort_unstable();
    said.sort_unstable();
    assert_eq!(said, names, "the names the tests say are not the table");
    // The counting step reads this table and no list of its own, and fails on a name not seen exactly once.
    let (_, windows) = check_jobs();
    for needed in [
        "Get-Content -LiteralPath 'crates/tenawa-engine/tests/windows_facts.rs' -Raw",
        r"'(?s)const FACTS: \[&str; (\d+)\] = \[(.*?)\];'",
        "-cmatch ('^WINFACT-' + [regex]::Escape($name) + '=') }).Count -eq 1",
        "$factLines += @($log | Where-Object { $_ -cmatch '^WINFACT-PORT-WILDCARD(-PLAIN)?(-LOOPBACK)?=' })",
        "'{0} of {1} fact names seen once' -f $factOnce.Count, $factExpected",
        "if (($factNames.Count -ne $factExpected) -or ($factOnce.Count -ne $factExpected) -or ($factLines.Count -ne $factExpected)) { throw",
    ] {
        assert!(windows.contains(needed), "the counting step does not contain `{needed}`");
    }
}

/// The fact tests run once in the job: each is ignored, so that the step that runs every test of the engine's crate
/// passes over it, and no other step asks for ignored tests.
#[test]
fn the_fact_tests_are_run_by_no_step_but_the_one_that_asks_for_them() {
    let source = fs::read_to_string(root().join(FACT_FILE)).unwrap();
    let ignored = source.lines().filter(|line| line.starts_with("#[ignore = ")).count();
    assert_eq!(ignored, test_functions(&source).len(), "a fact test is not ignored");
    let (_, windows) = check_jobs();
    assert!(windows.matches("--ignored").count() <= 1, "a second step runs ignored tests");
    assert!(!windows.contains("--include-ignored"), "a step runs the ignored tests with the others");
}

/// The crates that do not depend on the operating system are run whole on Windows (decision 0115), each into a log of
/// its own (not the shared log, so that a named test is still counted only from the step that is meant to run it), and
/// the counting step demands a number of passed tests of each and no failed one.
#[test]
fn the_windows_job_counts_the_tests_of_every_suite_that_does_not_depend_on_the_system() {
    let (_, windows) = check_jobs();
    // The floors are pinned here as numbers: lowering one is a change of two files. They are what ran to ok on the
    // runner in a green run (51205016144, 2026-12-23; run 51194727458 counted the same). tenawa-core is one less than before decision 0116: the
    // test that a changing tool is refused even when the table names it went with that rule (the table is the whole rule now).
    const SUITE_FLOORS: [(&str, u32); 6] = [
        ("tenawa-core", 51),
        ("tenawa-session", 122),
        ("tenawa-agents", 100),
        ("tenawa-alerts", 218),
        ("tenawa-link", 158),
        ("tenawa-tools", 448),
    ];
    let from = windows.find("$suiteFloors = [ordered]@{").expect("the table of the floors");
    let floors = &windows[from..from + windows[from..].find("\n          }").unwrap()];
    let written: Vec<&str> = floors.lines().skip(1).map(str::trim).collect();
    let pinned: Vec<String> =
        SUITE_FLOORS.iter().map(|(name, floor)| format!("'{name}' = {floor}")).collect();
    assert_eq!(written, pinned, "the floors of the job are not the pinned ones");
    for (name, _) in SUITE_FLOORS {
        let run = format!(
            "cargo test --no-fail-fast -p {name} 2>&1 | Tee-Object -FilePath (Join-Path $env:RUNNER_TEMP 'windows-suite-{name}.log') | Out-Null"
        );
        assert!(windows.lines().any(|line| line.trim() == run), "no step runs the whole of {name}");
    }
    for needed in [
        r#"$path = Join-Path $env:RUNNER_TEMP "windows-suite-$crate.log""#,
        r"$passed = @($suiteLog | Where-Object { $_ -match '^test .+ \.\.\. ok$' }).Count",
        r"$broke = @($suiteLog | Where-Object { $_ -match '^test .+ \.\.\. FAILED$' }).Count",
        "if (($passed -lt $suiteFloors[$crate]) -or ($broke -gt 0)) { $suiteShort += $crate }",
        "if ($suiteShort.Count -gt 0) { throw",
    ] {
        assert!(windows.contains(needed), "the counting step does not contain `{needed}`");
    }
}

/// The step that runs the suites of the six crates, as the review read it (its lines that are not comments), has this
/// SHA-256. Its tests had never run on Windows and the log of the job is public, so what the step prints is what was
/// reviewed: the counts, the names of failed tests and hidden failure text.
const SUITES_STEP_SHA256: &str = "96c6ac65e9d7f639c860add873d24fe611ca5201e9b9d54a37d922f8b3e2931e";

#[test]
fn the_step_of_the_suites_prints_nothing_but_what_was_reviewed() {
    let (_, windows) = check_jobs();
    let step = windows
        .split("\n      - ")
        .find(|step| step.starts_with("name: Every test of the six crates"))
        .expect("the step of the suites");
    assert_eq!(
        sha256_hex(step.as_bytes()),
        SUITES_STEP_SHA256,
        "the step of the suites changed; it is what keeps untried test output out of the public log. If the change \
         is on purpose, review what the step prints and put the new SHA-256 in SUITES_STEP_SHA256"
    );
    // The counting step reads the same files, for their counts and nothing else.
    let read: Vec<&str> = windows.lines().map(str::trim).filter(|line| line.contains("$suiteLog")).collect();
    assert_eq!(
        read,
        [
            "$suiteLog = @()",
            "if (Test-Path -LiteralPath $path) { $suiteLog = @(Get-Content -LiteralPath $path) }",
            r"$passed = @($suiteLog | Where-Object { $_ -match '^test .+ \.\.\. ok$' }).Count",
            r"$broke = @($suiteLog | Where-Object { $_ -match '^test .+ \.\.\. FAILED$' }).Count",
        ],
        "the counting step does something else with the output of the suites"
    );
}

/// The output of the suites lies in files of the runner's temporary folder, unhidden. Only the step that writes them and
/// the counting step may reach them: a step of its own that printed them would pass every guard of those two. So every
/// other part of the job names a file of that folder by one of the reviewed names, and never the folder as a whole.
#[test]
fn no_other_step_of_the_windows_job_reaches_the_files_of_the_suites() {
    const OTHER_FILES: [&str; 6] = [
        "engine.zip",
        "engine",
        "windows-tests.log",
        "windows-facts.log",
        "windows-hiding-tests.log",
        "windows-ended-hidden-tests.log",
    ];
    let (_, windows) = check_jobs();
    assert!(!windows.contains("runner.temp"), "the job reaches the temporary folder through an expression");
    let mut allowed = 0;
    for step in windows.split("\n      - ") {
        if step.starts_with("name: Every test of the six crates") {
            allowed += 1;
            continue;
        }
        if step.starts_with("name: The tests that must have run, counted") {
            allowed += 1;
            // (What it does with what it reads there is held by the guard of the suites step.)
            let named: Vec<&str> =
                step.lines().map(str::trim).filter(|line| line.contains("windows-suite")).collect();
            assert_eq!(named, [r#"$path = Join-Path $env:RUNNER_TEMP "windows-suite-$crate.log""#]);
            continue;
        }
        assert!(!step.contains("windows-suite"), "a step names the files of the suites: {step}");
        for after in step.split("RUNNER_TEMP").skip(1) {
            let file = after.strip_prefix(" '").and_then(|rest| rest.split('\'').next());
            assert!(
                file.is_some_and(|file| OTHER_FILES.contains(&file)),
                "a step reaches the temporary folder other than by a reviewed file: {step}"
            );
        }
    }
    assert_eq!(allowed, 2, "the suites step and the counting step");
}

/// The failures of the fact tests and of the tests of the Windows space may quote anything, and the log of the job is
/// public: each puts the hiding of panic texts in before anything else.
#[test]
fn the_tests_that_may_quote_anything_hide_their_panics_first() {
    let facts = fs::read_to_string(root().join(FACT_FILE)).unwrap();
    for (name, body) in test_functions(&facts) {
        assert_eq!(body.lines().nth(1).map(str::trim), Some("let bench = Bench::start();"), "{name}");
    }
    assert!(
        facts.contains("fn start() -> Bench {\n        hide_panics_from_the_public_log();\n"),
        "`Bench::start` does not put the hiding in first"
    );
    let space = fs::read_to_string(root().join("crates/tenawa-testkit/tests/windows_space.rs")).unwrap();
    let tests = test_functions(&space);
    assert!(tests.len() >= 9, "the tests of the Windows space were not read: {}", tests.len());
    for (name, body) in tests {
        assert_eq!(body.lines().nth(1).map(str::trim), Some("hide_panics_from_the_public_log();"), "{name}");
    }
}

/// No fact test can take longer than the time limit of the job weighs it at: everything a test waits for is asked
/// through `Bench::fact` or `Bench::in_time`, which stop at the one limit of the test.
#[test]
fn everything_a_fact_test_waits_for_is_inside_the_limit_of_the_test() {
    let source = fs::read_to_string(root().join(FACT_FILE)).unwrap();
    for needed in [
        "tokio::time::timeout_at(self.until, asked)",
        "let until = tokio::time::Instant::now() + TEST_LIMIT;",
        "let value = self.in_time(asked).await",
    ] {
        assert!(source.contains(needed), "the fact tests do not contain `{needed}`");
    }
    for (name, body) in test_functions(&source) {
        let code: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        for statement in code.split(';').filter(|statement| statement.contains(".await")) {
            assert!(
                statement.contains(".fact(") || statement.contains(".in_time("),
                "`{name}` waits outside its limit: {statement}"
            );
        }
    }
}

/// Decision 0115 allows the tests to send methods to the engine, and lists them: the list is what the fact tests
/// send, no more and no less. (The public copy of this repository has no `docs/`: nothing is compared there.)
#[test]
fn the_decision_lists_exactly_the_methods_the_fact_tests_send() {
    let documents = root().join("docs");
    if !documents.is_dir() {
        println!("SKIPPED: this tree has no documents");
        return;
    }
    let source = fs::read_to_string(root().join(FACT_FILE)).unwrap();
    let code: String = source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<String>()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let mut sent = std::collections::BTreeSet::new();
    for rest in code.split("engine.").skip(1) {
        let name: String = rest.chars().take_while(|c| c.is_ascii_lowercase() || *c == '_').collect();
        if !rest[name.len()..].starts_with('(') {
            continue;
        }
        sent.insert(match name.as_str() {
            "hello" => "hello",
            "run" => "terminal.run",
            "read" => "terminal.read",
            "get" => "terminal.get",
            "send" => "terminal.send",
            "keys" => "terminal.keys",
            "interrupt" => "terminal.interrupt",
            "kill" => "terminal.kill",
            "remove" => "terminal.rm",
            "label" => "terminal.label",
            "wait" => "terminal.wait",
            "subscribe" => "events.subscribe",
            "call" => continue,
            other => {
                panic!("the fact tests call `engine.{other}`: say here which method of the engine it sends")
            }
        });
    }
    sent.extend(code.split(".call(\"").skip(1).map(|rest| rest.split('"').next().unwrap()));
    let decision = fs::read_to_string(documents.join(
        "tracking/decisions/0115-the-tests-of-the-windows-check-job-may-send-the-writing-methods-to-the-engine-of-their-own-test-space.md",
    ))
    .unwrap();
    let listed: std::collections::BTreeSet<&str> = decision
        .lines()
        .find_map(|line| line.strip_prefix("1. ")?.split_once("전부):"))
        .expect("item 1 of the decision lists the methods")
        .1
        .split('`')
        .skip(1)
        .step_by(2)
        .collect();
    assert_eq!(listed, sent, "the methods of decision 0115 are not the ones the fact tests send");
}

/// The test functions of a Rust file and their bodies: a `#[test]` or `#[tokio::test..]` attribute, then more attribute
/// or comment lines, then `fn` or `async fn`; the body runs to the first line that is a lone `}` with the indent of the `fn` line (so tests in an inline module are
/// seen one by one).
fn test_functions(text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at].trim();
        if line == "#[test]" || line.starts_with("#[tokio::test") {
            let mut next = at + 1;
            while next < lines.len()
                && (lines[next].trim().starts_with("#[") || lines[next].trim().starts_with("//"))
            {
                next += 1;
            }
            let signature = lines.get(next).map_or("", |line| line.trim());
            if let Some(rest) = signature.strip_prefix("async fn ").or(signature.strip_prefix("fn ")) {
                let name = rest.split('(').next().unwrap().to_string();
                // The body ends at the first line that is a lone `}` with the indent of the `fn` line, so a test inside
                // an inline module (indented) ends at its own brace and the tests after it are seen too.
                let indent = lines[next].len() - lines[next].trim_start().len();
                let closing = format!("{}}}", " ".repeat(indent));
                let one_line = lines[next].trim_end().ends_with('}');
                let end = if one_line {
                    next
                } else {
                    (next..lines.len()).find(|&index| lines[index] == closing).unwrap_or(lines.len() - 1)
                };
                found.push((name, lines[next..=end].join("\n")));
                at = end;
            }
        }
        at += 1;
    }
    found
}

#[test]
fn the_finder_of_tests_sees_every_test_of_a_file_also_in_an_inline_module_and_with_a_second_attribute() {
    let text = "#[test]\nfn a() {\n    let x = 1;\n}\n\nmod inner {\n    #[test]\n    fn b() {\n        {}\n    }\n\n    #[tokio::test]\n    #[ignore]\n    // a comment\n    async fn c() {}\n\n    #[test]\n    fn d() {}\n}\n\n#[test]\nfn e() {}\n";
    let found: Vec<String> = test_functions(text).into_iter().map(|(name, _)| name).collect();
    assert_eq!(found, ["a", "b", "c", "d", "e"]);
    let bodies = test_functions(text);
    assert!(bodies[0].1.contains("let x = 1;") && !bodies[0].1.contains("fn b"), "{:?}", bodies[0]);
    assert!(bodies[1].1.contains("{}") && !bodies[1].1.contains("fn c"), "{:?}", bodies[1]);
}

/// The start of the engine on Windows (`crates/tenawa-engine/tests/windows_start.rs`): the eight
/// tests are counted by name, each says its fixed line (the job DEMANDS it, with its value), each says it only after
/// its last assertion, every child is an ignored test, and the file names no folder of its own. The job itself never
/// starts an engine (its steps hold no `herdr-core.exe server`): only these tests do, through the guard of the test
/// space.
#[test]
fn the_windows_job_counts_the_eight_tests_of_the_start_of_the_engine_and_demands_their_lines() {
    let (_, windows) = check_jobs();
    let list_of = |marker: &str| {
        let from = windows.find(marker).unwrap_or_else(|| panic!("the job has no `{marker}`"));
        windows[from..from + windows[from..].find("\n          )").unwrap()].to_string()
    };
    let names = list_of("$names = @(");
    let start_names = list_of("$startNames = @(");
    let demanded_from = windows.find("$demanded = @{").expect("the table of the demanded lines");
    let demanded =
        &windows[demanded_from..demanded_from + windows[demanded_from..].find("\n          }").unwrap()];
    let text = fs::read_to_string(root().join("crates/tenawa-engine/tests/windows_start.rs")).unwrap();
    let tests: Vec<(String, String)> =
        test_functions(&text).into_iter().filter(|(name, _)| !name.starts_with("rig_child_")).collect();
    let said: [(&str, &str); 8] = [
        (
            "ensure_running_starts_an_engine_and_its_pipe_is_the_accounts",
            "ENGINE-STARTED=by-tenawa pipe=owner-me",
        ),
        ("the_engine_outlives_the_process_that_started_it", "ENGINE-OUTLIVES-STARTER=yes"),
        ("a_ctrl_break_to_the_starter_does_not_reach_the_engine", "ENGINE-SURVIVES-CTRL-BREAK=yes"),
        (
            "ensure_running_on_a_running_engine_is_already_running_and_starts_nothing",
            "ALREADY-RUNNING=started-nothing",
        ),
        ("what_a_second_server_start_of_a_running_session_does", "SECOND-SERVER-START=exit="),
        ("no_program_on_the_path_is_said_and_nothing_is_started", "NO-PROGRAM=said started-nothing"),
        (
            "a_name_taken_by_another_pipe_is_a_failed_start_and_gets_no_byte",
            "START-NAME-TAKEN=failed planted=0-bytes",
        ),
        (
            "what_tenawa_keeps_for_itself_does_not_reach_the_engine",
            "ENGINE-ENVIRONMENT=tenawa-names-withheld",
        ),
    ];
    // Every test of the file is one of the eight, and the other way round.
    assert_eq!(
        tests.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
        said.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "the tests of windows_start.rs are not the eight that the job names, in that order"
    );
    for (name, line) in said {
        assert!(names.contains(&format!("'{name}'")), "the job does not count `{name}`");
        assert!(start_names.contains(&format!("'{name}'")), "the job does not look for the line of `{name}`");
        assert!(
            demanded.contains(&format!("'{name}' = @('{line}")),
            "the job does not demand `{line}` of `{name}`"
        );
        let body = &tests.iter().find(|(found, _)| found == name).unwrap().1;
        // The start of the line as the test prints it: the whole fixed part (the report line prints its numbers).
        let printed = format!("println!(\"{line}");
        assert_eq!(body.matches(&printed).count(), 1, "`{name}` does not say `{line}` exactly once");
        let said_at = body.find(&printed).unwrap();
        // The line is said after the last assertion of the test.
        assert!(
            body.rfind("assert").is_none_or(|last| last < said_at),
            "`{name}` asserts after it said its line"
        );
        // A failure starts with the test's own word, and nothing says `unknown`: only the report line tells what was
        // seen, and that test fails when nothing could be seen.
        let word = line.split('=').next().unwrap();
        assert!(body.contains(&format!("Scene::new(\"{word}\")")), "`{name}` has not the scene of `{word}`");
        assert!(!body.contains("=unknown"), "`{name}` says `unknown`");
    }
    // The test that reports asserts nothing about the values it reports (the engine may do what it likes), but fails
    // when the engine could not be started or the command could not be run.
    let report = &tests[4].1;
    assert!(
        report.contains("could not be started") && report.contains("could not be run"),
        "the test that reports does not fail when nothing could be seen"
    );
    assert!(!report.contains("assert"), "the test that reports asserts what it reports");
    // The children are ignored tests that do nothing without the rig of a parent in their scratch folder.
    let lines: Vec<&str> = text.lines().collect();
    let children: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains("async fn rig_child_"))
        .map(|(at, _)| at)
        .collect();
    assert_eq!(children.len(), 3, "the file has {} children, not the three that it needs", children.len());
    for at in children {
        let before = lines[at.saturating_sub(4)..at].join("\n");
        assert!(
            before.contains("#[ignore"),
            "a child test of windows_start.rs is not ignored: {}",
            lines[at]
        );
        assert!(
            lines[at + 1].contains("start_as_a_child("),
            "a child test of windows_start.rs does not ask for its parent first: {}",
            lines[at + 1]
        );
    }
    // The folders are the space's, nothing is ended by a number, and the file starts no engine program itself.
    let code: String =
        text.lines().filter(|line| !line.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    assert!(
        !code.contains("TENAWA_DATA_DIR") && !code.contains("LOCALAPPDATA") && !code.contains("temp_dir()"),
        "a test names a folder of its own: the folders are the space's"
    );
    for forbidden in ["taskkill", "TerminateProcess", "Command::new(\"herdr", "Command::new(\"hc"] {
        assert!(
            !code.contains(forbidden),
            "windows_start.rs says `{forbidden}`: it never ends or starts an engine itself"
        );
    }
    // The job does not start an engine itself.
    assert!(
        !windows.to_lowercase().contains("herdr-core.exe server"),
        "the Windows job starts the engine itself"
    );
}

/// The real `tenawa.exe serve`, through the rig, at the ordinary level: the forty-five tests of `windows_serve.rs`
/// (twenty-four of the service, five of the outside entrance and the alerts, one fact about a port of loopback, two of the command line at the ordinary level and three building blocks that they stand on) and the
/// tests of the client and of the pipe that came before them are counted by name, and each of them says its fixed
/// lines, which the counting step DEMANDS (a test that ran to `ok` without one of them fails the step). The lines that
/// may say `unknown` are five, and no other test of the file says it. The commands that run the three files are the
/// ones that show the output of the tests that passed (`--show-output`), and the file of the service runs its tests
/// one at a time (each starts an engine and a service of its own).
#[test]
fn the_windows_job_runs_the_real_service_and_demands_the_lines_of_its_tests() {
    let (_, windows) = check_jobs();
    let names_from = windows.find("$names = @(").expect("the counted names");
    let names = &windows[names_from..names_from + windows[names_from..].find("\n          )").unwrap()];
    let demanded_from = windows.find("$demanded = @{").expect("the table of the demanded lines");
    let demanded =
        &windows[demanded_from..demanded_from + windows[demanded_from..].find("\n          }").unwrap()];
    let serve_from = windows.find("$serveNames = @(").expect("the names of the real service");
    let serve_names = &windows[serve_from..serve_from + windows[serve_from..].find("\n          )").unwrap()];
    // Each file: the tests in it, and the line each of them says (its prefix, as the line starts in the test).
    /// A test and the lines it says (the starts of them).
    type Said<'a> = (&'a str, &'a [&'a str]);
    let files: [(&str, &[Said]); 3] = [
        (
            "crates/tenawa/tests/windows_serve.rs",
            &[
                ("serve_at_medium_answers_status_over_its_pipe", &["SERVE-STATUS="]),
                ("overview_and_look_answer_over_the_cli_at_medium", &["OVERVIEW-LOOK="]),
                (
                    "a_tool_that_windows_does_not_offer_is_refused_and_the_screen_does_not_change",
                    &["CHANGING-TOOLS="],
                ),
                ("what_is_said_into_a_command_prompt_is_run_and_look_shows_it", &["SAY-CMD="]),
                (
                    "what_is_said_into_powershell_is_run_and_the_history_file_is_asked_about",
                    &["SAY-POWERSHELL="],
                ),
                ("keys_that_are_pressed_type_a_line_that_the_session_runs", &["PRESS-KEYS="]),
                ("stop_turn_stops_a_running_program_of_a_session", &["STOP-TURN="]),
                ("end_session_leaves_no_process_of_the_session", &["END-SESSION="]),
                ("keep_alive_answers_for_a_session_on_windows", &["KEEP-ALIVE="]),
                ("say_to_a_hidden_session_answers_an_inside_caller_as_everywhere", &["SAY-HIDDEN="]),
                ("hide_marks_the_session_and_the_command_line_shows_it_as_hidden", &["HIDE="]),
                ("a_cli_at_high_talks_to_the_service_at_medium", &["CLI-AT-HIGH="]),
                (
                    "the_service_pipe_is_protected_to_system_and_the_account_on_every_instance",
                    &["SERVICE-PIPE="],
                ),
                (
                    "a_name_taken_before_the_service_stops_serve_and_a_planted_pipe_gets_no_byte",
                    &["NAME-TAKEN="],
                ),
                (
                    "a_second_serve_command_on_the_same_folder_ends_well_and_says_already_running",
                    &["SECOND-SERVE="],
                ),
                ("no_service_is_server_unreachable_and_nothing_is_made", &["NO-SERVICE="]),
                ("the_service_pipe_refuses_a_remote_client", &["REMOTE="]),
                ("serve_ends_on_ctrl_break_and_a_new_serve_starts", &["SERVE-SHUTDOWN="]),
                (
                    "serve_with_engine_start_self_starts_the_engine_and_overview_lists_its_session",
                    &["ENGINE-START-SELF="],
                ),
                ("the_engine_that_serve_started_answers_after_serve_ended", &["ENGINE-AFTER-SERVE="]),
                ("serve_without_a_choice_starts_nothing_and_says_where_to_choose", &["ENGINE-START-NONE="]),
                ("serve_says_once_that_the_engine_program_is_not_on_the_path", &["ENGINE-NO-PROGRAM="]),
                ("nothing_listens_on_tcp_or_udp_while_serve_runs", &["NO-LISTENER="]),
                ("the_serve_command_refuses_in_an_elevated_window_and_makes_nothing", &["SERVE-AT-HIGH="]),
                ("stdio_mcp_lists_only_the_tools_of_the_table_and_look_answers", &["STDIO-MCP="]),
                ("doctor_at_medium_names_an_engine_started_as_administrator", &["DOCTOR-AT-MEDIUM="]),
                (
                    "the_store_that_the_elevated_test_made_opens_in_the_command_line_at_medium",
                    &["STORE-AT-MEDIUM="],
                ),
                (
                    "the_value_that_the_service_made_at_medium_is_read_by_the_elevated_test",
                    &["VALUE-AT-HIGH="],
                ),
                (
                    "a_setting_that_the_elevated_test_wrote_is_read_by_the_command_line_at_medium",
                    &["SETTINGS-AT-MEDIUM="],
                ),
                (
                    "a_batch_file_agent_gets_no_prompt_at_its_start_and_a_prompt_said_later_is_no_command",
                    &["BATCH-PROMPT="],
                ),
                (
                    "a_batch_file_does_not_run_the_program_of_that_name_in_the_session_folder",
                    &["BATCH-FOLDER="],
                ),
                ("a_batch_file_that_ends_at_once_is_a_failed_start_and_leaves_no_session", &["BATCH-ENDED="]),
                (
                    "new_project_starts_an_agent_by_its_full_path_and_no_name_leaves_the_root",
                    &["NEW-PROJECT="],
                ),
                (
                    "the_row_of_an_agent_that_a_batch_file_starts_with_a_script_names_the_agent",
                    &["SCRIPT-ROW="],
                ),
                ("open_terminal_opens_the_shell_of_the_engine_and_types_the_command", &["OPEN-TERMINAL="]),
                (
                    "the_home_folder_is_the_profile_folder_and_conversations_under_it_are_found",
                    &["HOME-FOLDER="],
                ),
                ("new_branch_makes_a_work_folder_with_git_and_starts_an_agent_in_it", &["NEW-BRANCH="]),
                (
                    "a_program_gets_no_prompt_at_its_start_and_the_prompt_said_later_is_typed_text",
                    &["EXE-PROMPT="],
                ),
                (
                    "args_with_a_character_of_the_command_prompt_are_refused_for_a_program_and_others_arrive_exact",
                    &["EXE-ARGS="],
                ),
                (
                    "whether_a_second_process_can_listen_on_the_port_of_a_listener_on_loopback",
                    &[
                        "WINFACT-PORT-SHARED=",
                        "WINFACT-PORT-SHARED-EXCLUSIVE=",
                        "WINFACT-PORT-WILDCARD=",
                        "WINFACT-PORT-WILDCARD-LOOPBACK=",
                        "WINFACT-PORT-WILDCARD-PLAIN=",
                        "WINFACT-PORT-WILDCARD-PLAIN-LOOPBACK=",
                    ],
                ),
                (
                    "the_entrance_opens_only_for_something_to_serve_on_one_port_of_loopback_that_no_second_process_takes",
                    &["ENTRANCE-PORT=", "ENTRANCE-WILDCARD="],
                ),
                ("the_entrance_stays_closed_with_a_key_when_the_settings_switch_it_off", &["ENTRANCE-OFF="]),
                (
                    "an_app_logs_in_is_approved_and_is_held_to_its_level_through_the_entrance",
                    &["ENTRANCE-LOGIN=", "NO-JOIN="],
                ),
                (
                    "a_hidden_session_is_not_there_for_an_outside_caller_and_no_alert_names_it",
                    &["OUTSIDE-HIDDEN=", "ALERT-WEBHOOK="],
                ),
                ("a_session_that_directs_gets_the_alert_typed_into_it", &["ALERT-TERMINAL="]),
            ],
        ),
        (
            "crates/tenawa/tests/windows_service_client.rs",
            &[
                (
                    "the_client_talks_to_a_pipe_that_is_the_accounts_alone",
                    &["CLIENT-TALKS ", "MASKS=client "],
                ),
                ("the_client_sends_nothing_to_a_pipe_that_is_not_the_accounts_alone", &["CLIENT-REFUSES "]),
                ("no_value_file_is_server_unreachable_and_the_client_makes_nothing", &["NO-VALUE "]),
                ("no_pipe_under_the_name_is_server_unreachable", &["NO-PIPE "]),
                ("a_busy_pipe_is_waited_for_within_the_limit", &["BUSY-FREED ", "BUSY-STAYS "]),
            ],
        ),
        (
            "crates/tenawa/tests/windows_service_pipe.rs",
            &[
                ("serve_refuses_at_high_integrity_and_says_why", &["SERVE-REFUSAL="]),
                (
                    "every_instance_of_the_service_pipe_is_the_accounts_alone_when_read_back",
                    &["MASKS=instance "],
                ),
                (
                    "a_client_that_connects_and_closes_before_the_service_waits_does_not_wedge_the_listener",
                    &["WEDGE="],
                ),
                (
                    "a_service_started_while_a_command_is_still_connected_to_the_one_that_stopped_is_refused_in_words_and_starts_when_it_ends",
                    &["RESTART-WITH-CLIENT="],
                ),
                (
                    "a_handle_closed_right_after_the_write_is_reported_done_loses_no_byte_of_a_large_answer",
                    &["LARGE-ANSWER=whole ", "LARGE-ANSWER-WAITS=the-write-waits-for-the-reader"],
                ),
                (
                    "the_check_that_a_write_was_taken_sends_nothing_to_the_client",
                    &["SETTLE-SENDS-NOTHING=seen"],
                ),
                (
                    "the_listener_hands_the_body_a_stream_that_carries_a_call_and_its_answer",
                    &["CARRIES=the-second-answer-arrived"],
                ),
                (
                    "a_client_that_finds_every_instance_in_use_is_not_handed_over_until_a_place_is_free",
                    &["BUSY=successor-waits", "BUSY=handed-over-when-a-place-was-free"],
                ),
                (
                    "a_service_that_loses_its_pipe_ends_with_a_failure_and_one_that_is_asked_to_stop_ends_clean",
                    &["PIPE-LOST=ended-with-a-failure", "STOP-REQUEST=ended-clean"],
                ),
            ],
        ),
    ];
    for (file, tests) in files {
        let text = fs::read_to_string(root().join(file)).unwrap();
        for (name, prefixes) in tests {
            assert!(names.contains(&format!("'{name}'")), "the job does not count `{name}`");
            assert!(
                serve_names.contains(&format!("'{name}'")),
                "the job does not look for the lines of `{name}`"
            );
            assert!(
                demanded.contains(&format!("'{name}' = @(")),
                "the job does not demand the lines of `{name}`"
            );
            let start =
                text.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("no test `{name}` in {file}"));
            let body = &text[start..];
            let body = &body[..body.find("\n}\n").unwrap_or(body.len())];
            for prefix in *prefixes {
                // The table of the job demands the prefix (the busy test also accepts the line that says its case
                // could not be built), and the test says it.
                assert!(
                    demanded.contains(&format!("'{prefix}")),
                    "the job does not demand `{prefix}` of `{name}`"
                );
                // (The test of the busy pipe says its two lines in the two functions it calls, and the test of the
                // instances says its line in the function that reads an instance back: both in the same file.)
                let judge_text =
                    fs::read_to_string(root().join("crates/tenawa-testkit/src/serve_judge.rs")).unwrap();
                let said_in = if matches!(
                    *name,
                    "a_busy_pipe_is_waited_for_within_the_limit"
                        | "every_instance_of_the_service_pipe_is_the_accounts_alone_when_read_back"
                ) {
                    text.as_str()
                } else if *name == "serve_ends_on_ctrl_break_and_a_new_serve_starts" {
                    // The line is made by the judge of the kit (which the kit tests on every system), and the test
                    // prints what the judge made, after the new service started and answered.
                    // The `seen` line is printed in one place, after the new service started and answered; the
                    // `unknown` line is another binding in the arm that returns, so one cannot stand for the other.
                    assert_eq!(
                        body.matches("scene.say(&line)").count(),
                        1,
                        "`{name}` prints the seen line not once"
                    );
                    assert!(body.contains("judge_serve_shutdown("), "`{name}` does not use the judge");
                    let seen_at = body.find("scene.say(&line)").unwrap();
                    let answered_at = body
                        .rfind("scene.tool(&[\"status\", \"--json\"])")
                        .expect("the new service is asked");
                    let served_at = body.rfind("scene.serve(false)").expect("a new service is started");
                    assert!(
                        served_at < answered_at && answered_at < seen_at,
                        "`{name}` prints its line before the new serve answered"
                    );
                    let arm = body.find("Shutdown::Unknown(unknown) =>").expect("the unknown arm");
                    let arm = &body[arm..];
                    let arm = &arm[..arm.find("return;").expect("the unknown arm returns")];
                    assert!(
                        arm.contains("scene.say(&unknown)") && !arm.contains("&line"),
                        "`{name}`: the unknown arm prints another binding"
                    );
                    assert!(arm.find("scene.say(").unwrap() < body.find("scene.say(&line)").unwrap());
                    judge_text.as_str()
                } else if *name == "stdio_mcp_lists_only_the_tools_of_the_table_and_look_answers" {
                    // The line is made by the judge of the kit (tested on every system) and the test prints it, with
                    // what the server did when its input closed; a failure of the judge is the failure of the test.
                    assert!(
                        body.contains("judge_stdio_mcp(")
                            && body.contains(
                                "Ok(line) => match judge_stdio_end(&ended, disconnect.as_deref()) {"
                            )
                            && body.contains("Ok(end) => scene.say(&format!(\"{line}; {end}\"))")
                            && body
                                .contains("scene.stop(\"the-server-did-not-end-well-when-its-input-closed\""),
                        "`{name}` does not print the line of the judge or does not stop on a bad end"
                    );
                    // The end of the server is read in three ways by the part that asks the handle.
                    assert!(
                        text.contains("let disconnect = self.stdin.close();")
                            && text.contains("(end, disconnect)")
                            && text.contains("Ok(Some(code)) => StdioEnd::Ended(code),")
                            && text.contains("Ok(None) => StdioEnd::StillRunning,")
                            && text.contains("Err(error) => StdioEnd::WaitFailed(error.to_string()),"),
                        "`McpAtMedium::finish` does not tell the three ends apart"
                    );
                    // The input is closed in a way that the child reads end of input at once: the runtime runs (mio
                    // keeps the handle of a pipe with a pending write until it does) and the client is disconnected.
                    let close_at =
                        text.find("    fn close(&mut self) -> Option<String> {").expect("`StdinPipe::close`");
                    let close = &text[close_at..close_at + text[close_at..].find("\n    }\n").unwrap()];
                    assert!(
                        close.contains("self.runtime.block_on(") && close.contains("server.disconnect()"),
                        "`StdinPipe::close` does not run the runtime and disconnect the client"
                    );
                    // All of it inside the context of the runtime: the wait, the disconnect and the drop of the end are
                    // in ONE `async` block that `block_on` runs, in this order (a `sleep` that is made as the argument
                    // of `block_on` is made outside the context and panics: run 50113806096).
                    let at = |needle: &str| close.find(needle);
                    let inside = at("self.runtime.block_on(async move {");
                    let sleep = at("tokio::time::sleep(");
                    let disconnect = at("server.disconnect()");
                    let dropped = at("drop(server);");
                    assert!(
                        matches!((inside, sleep, disconnect, dropped), (Some(a), Some(b), Some(c), Some(d)) if a < b && b < c && c < d),
                        "`StdinPipe::close` does not wait, disconnect and drop the end inside the one async block"
                    );
                    // An end that was not closed is dropped inside the runtime too.
                    assert!(
                        text.contains("impl Drop for StdinPipe {")
                            && text.contains(
                                "let _inside = self.runtime.enter();\n        drop(self.server.take());"
                            ),
                        "`StdinPipe` drops an end that was not closed outside the runtime"
                    );
                    judge_text.as_str()
                } else {
                    body
                };
                assert!(said_in.contains(&format!("\"{prefix}")), "`{name}` never says `{prefix}`");
            }
        }
    }
    // The premise of the settled write is first in the summary of the job (`$firstNames`: the settle test, then the
    // test of the stream that carries the second answer, the large answer and the wait for a place), the whole line of
    // a test that did not pass is copied (its `unknown` is a failure, not an accepted outcome), and the number left
    // unread by the large answer is shown and never demanded.
    let first = windows.split("$firstNames = @(").nth(1).expect("the job names the tests shown first");
    let first = &first[..first.find(')').unwrap()];
    let order: Vec<usize> = [
        "the_check_that_a_write_was_taken_sends_nothing_to_the_client",
        "the_listener_hands_the_body_a_stream_that_carries_a_call_and_its_answer",
        "a_handle_closed_right_after_the_write_is_reported_done_loses_no_byte_of_a_large_answer",
        "a_client_that_finds_every_instance_in_use_is_not_handed_over_until_a_place_is_free",
    ]
    .iter()
    .map(|name| first.find(name).unwrap_or_else(|| panic!("`{name}` is not shown first")))
    .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "the tests shown first are out of order");
    assert!(
        windows.contains("$shownNames = @($firstNames) + "),
        "the summary does not start with the tests shown first"
    );
    assert!(
        !demanded.contains("LARGE-ANSWER-UNREAD-AT-RETURN"),
        "the number left unread by the large answer is information and must not be demanded"
    );
    // How the table is read: a test that ran to `ok` without one of its lines fails the step, and a test that said
    // none at all too.
    for needed in [
        "foreach ($name in $demanded.Keys) {",
        "if (-not @($said | Where-Object { $_ -match ('^(?:' + $want + ')') })) { $absent += ('{0}: {1}' -f $name, $want) }",
        "if ($absent.Count -gt 0) { throw",
        "$silent = @($lineNames | Where-Object { -not $rigSaid.ContainsKey($_) })",
        "if ($silent.Count -gt 0) { throw",
    ] {
        assert!(windows.contains(needed), "the counting step does not contain `{needed}`");
    }
    // Every test of the file of the service is in the table: a test added without a line fails here. The tests are
    // found by their attributes (`#[test]` or `#[tokio::test..]`, with more attribute or comment lines between it and
    // the `fn`), so a test of the other kind is seen too.
    let text = fs::read_to_string(root().join("crates/tenawa/tests/windows_serve.rs")).unwrap();
    let in_file = test_functions(&text);
    assert_eq!(in_file.len(), 45, "{:?}", in_file.iter().map(|(name, _)| name).collect::<Vec<_>>());
    for (name, _) in &in_file {
        assert!(demanded.contains(&format!("'{name}' = @(")), "`{name}` has no demanded line");
    }
    // Every test of the files of the client and of the pipe is counted by name too: a test added without being named
    // is seen here.
    for file in ["windows_service_pipe.rs", "windows_service_client.rs"] {
        let text = fs::read_to_string(root().join("crates/tenawa/tests").join(file)).unwrap();
        let counted = test_functions(&text);
        assert_eq!(
            counted.len(),
            if file == "windows_service_pipe.rs" { 13 } else { 5 },
            "{file}: {:?}",
            counted.iter().map(|(name, _)| name).collect::<Vec<_>>()
        );
        for (name, _) in counted {
            assert!(names.contains(&format!("'{name}'")), "the job does not count `{name}` of {file}");
        }
    }
    // Which tests may say `unknown` instead of failing is pinned BY NAME, with how many lines of each say it: a test
    // that is not here and says it fails this, whatever it prints. The service's break is not here: its `unknown` is
    // said by `serve_judge` (only for a break that could not be sent), and the file prints what the judge returns.
    let may_say_unknown: [(&str, usize); 4] = [
        ("the_service_pipe_refuses_a_remote_client", 2),
        ("a_cli_at_high_talks_to_the_service_at_medium", 1),
        ("the_serve_command_refuses_in_an_elevated_window_and_makes_nothing", 1),
        ("doctor_at_medium_names_an_engine_started_as_administrator", 1),
    ];
    let says_unknown = |body: &str| {
        body.lines().filter(|line| line.contains("=unknown") && !line.trim_start().starts_with("//")).count()
    };
    let mut said_in_tests = 0;
    for (name, body) in &in_file {
        let allowed =
            may_say_unknown.iter().find(|(allowed, _)| allowed == name).map_or(0, |(_, lines)| *lines);
        assert_eq!(
            says_unknown(body),
            allowed,
            "`{name}` says `unknown` {} time(s), may {allowed}",
            says_unknown(body)
        );
        said_in_tests += allowed;
    }
    assert_eq!(says_unknown(&text), said_in_tests, "a part of the file that is no test says `unknown`");
    // The tests that must fail where they cannot show their claim take the decision from the judges, which the kit
    // tests on every system.
    for judge in [
        "judge_serve_shutdown(",
        "judge_cli_at_high(",
        "judge_planted_pipe(",
        "judge_job_of_a_service_that_started_nothing(",
        "judge_stdio_mcp(",
        "judge_doctor_at_medium(",
    ] {
        assert!(text.contains(judge), "the file of the service does not use `{judge}`");
    }
    // The header of the file and the comment of the job say which five tests may say `unknown`.
    let header: String = text.lines().filter(|line| line.starts_with("//!")).collect::<Vec<_>>().join("\n");
    let workflow = fs::read_to_string(root().join(".github/workflows/check.yml")).unwrap();
    let comment: String = workflow
        .lines()
        .skip_while(|line| !line.contains("Five tests, by name, may say"))
        .take_while(|line| line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    for name in ["REMOTE=", "SERVE-SHUTDOWN=", "SERVE-AT-HIGH=", "CLI-AT-HIGH=", "DOCTOR-AT-MEDIUM="] {
        assert!(
            header.contains(name),
            "the header of windows_serve.rs does not say that {name} may be unknown"
        );
        assert!(comment.contains(name), "the comment of check.yml does not say that {name} may be unknown");
    }
    assert!(
        header.contains("only these five by name"),
        "the header does not say that the five are the only ones"
    );
    // The job has the time for the serial tests of the real service when each of them runs into the limits of 90 s
    // twice (the service is not ready, then a command does not answer), which is 3.5 minutes apiece. The file has
    // forty-five tests (the stdio MCP test and the doctor test among them wait at most 90 s for each answer, so they
    // too are two limits of 90 s at the worst). The eight tests of the start of the engine
    // (`crates/tenawa-engine/tests/windows_start.rs`) and the seventeen fact tests (`windows_facts.rs` beside it, run
    // one after the other, 150 s for the facts of each) are weighed the same although their longest waits are shorter:
    // With the five tests of setup and uninstall (`windows_setup.rs`): 75 x 3.5 = 262.5 minutes. A cold build and the
    // steps before the tests take up to 30 more, and the step that runs the suites of the six crates is budgeted 20
    // (the whole job took 8 and 7 minutes on 2026-12-22): 313. The floor is 316 (three minutes of what the sum does not
    // know), and the limit of the job is 326, ten more than the floor, so that a run that is red from end to end still
    // ends with a summary instead of being cut off.
    const FACT_TESTS: u32 = 17;
    const SUITE_MINUTES: u32 = 20;
    let facts = fs::read_to_string(root().join("crates/tenawa-engine/tests/windows_facts.rs")).unwrap();
    assert_eq!(test_functions(&facts).len(), FACT_TESTS as usize, "a fact test was added or left");
    // No fact test can take longer than it is weighed at: its facts share a limit, and the start and the stop of its
    // engine take at most a minute.
    let shared: u32 = facts
        .split("const TEST_LIMIT: Duration = Duration::from_secs(")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .and_then(|seconds| seconds.parse().ok())
        .expect("the limit of the facts of one test");
    assert!(shared + 60 <= 210, "a fact test may take {shared} s and its engine, more than 3.5 minutes");
    let setup = fs::read_to_string(root().join("crates/tenawa/tests/windows_setup.rs")).unwrap();
    assert_eq!(test_functions(&setup).len(), 5, "a test of setup was added or left");
    const PLANNED_TESTS: u32 = 45 + 8 + 5 + FACT_TESTS;
    let worst_minutes = (PLANNED_TESTS * 7).div_ceil(2) + 30 + SUITE_MINUTES;
    assert_eq!(worst_minutes, 313, "the arithmetic of the time of the Windows job changed");
    let limit: u32 = windows
        .lines()
        .find_map(|line| line.trim().strip_prefix("timeout-minutes:"))
        .and_then(|minutes| minutes.trim().parse().ok())
        .expect("the Windows job has a time limit");
    assert!(
        limit >= worst_minutes + 3,
        "the Windows job may run {limit} minutes: {PLANNED_TESTS} serial tests may need {worst_minutes} and a margin"
    );
    // The real service is started only through the rig (held in a job), the command line only at the ordinary level
    // or in `run_high`, which ends what it started through its handle.
    assert!(text.contains("lowered::start_held("), "the service is not started through the rig");
    let code: String =
        text.lines().filter(|line| !line.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    assert!(
        !code.contains("TENAWA_DATA_DIR") && !code.contains("LOCALAPPDATA") && !code.contains("temp_dir()"),
        "a test names a folder of its own: the folders are the space's"
    );
}

/// Setup, uninstall and the outside address on Windows: the job runs their tests (the built program's before any
/// test that leaves an engine up), counts every test of the Windows files by name, demands the lines that
/// `windows_setup.rs` says, the library tests of the outside address and of `--purge` by name, and at least as many
/// tests of each module as ran when they were added.
#[test]
fn the_windows_job_runs_counts_and_demands_the_tests_of_setup_and_uninstall() {
    // Lowering a floor is a change of two files.
    const MODULE_FLOORS: [(&str, u32); 14] = [
        ("boundary::tests", 1),
        ("cli::address::tests", 6),
        ("cli::connect::on_windows", 3),
        ("cli::doctor::tests", 18),
        ("cli::said::tests", 8),
        ("cli::setup::outside::tests", 2),
        ("cli::setup::windows::tests", 52),
        ("cli::status::tests", 16),
        ("cli::uninstall::placed_tests", 1),
        ("cli::uninstall::purge_on_windows", 10),
        ("cli::uninstall::windows::tests", 6),
        ("engine::windows::tests", 32),
        ("remove::tests", 1),
        ("upkeep::installers_folder_line", 2),
    ];
    // The library tests that are counted by name, each with the file it is in.
    const LIBRARY_NAMES: [(&str, &[&str]); 6] = [
        ("crates/tenawa/src/cli/address.rs", &["a_tunnel_left_running_is_told_on_windows_alone"]),
        (
            "crates/tenawa/src/cli/connect.rs",
            &[
                "with_a_recorded_address_and_no_service_it_says_how_to_start_the_service_on_windows",
                "with_a_recorded_address_that_is_not_plain_it_names_the_command_that_writes_one",
                "on_a_computer_that_is_not_windows_the_start_it_names_is_that_systems",
            ],
        ),
        (
            "crates/tenawa/src/cli/setup/windows.rs",
            &[
                "the_record_says_what_this_run_placed_also_when_the_engine_then_does_not_answer",
                "a_later_run_drops_the_lines_that_no_longer_hold",
                "a_run_that_cannot_record_what_it_placed_stops_before_the_settings",
                "a_cloudflare_tunnel_is_refused_with_its_reason_before_anything",
                "a_refused_address_value_lists_no_cloudflare_tunnel_on_windows",
                "an_elevated_window_is_refused_before_an_address_is_written",
                "at_a_windows_terminal_the_outside_address_is_asked_and_no_cloudflare_tunnel_is_named",
                "on_windows_setup_looks_for_tailscale_and_knows_that_no_cloudflare_tunnel_is_set_up",
                "setup_turns_the_funnel_on_connect_has_the_address_and_uninstall_takes_it_back",
                "the_download_is_said_before_it_begins_and_only_when_there_is_one",
                "the_first_screen_says_whether_tailscale_was_found",
                "the_role_and_capture_are_not_asked_and_the_address_is",
                "a_new_window_that_will_not_find_tenawa_is_told_by_setup_and_doctor",
                "nothing_is_said_where_a_new_window_finds_tenawa_or_it_cannot_be_told",
                "an_entry_that_cannot_be_compared_silences_only_where_it_could_be_the_folder",
            ],
        ),
        (
            "crates/tenawa/src/cli/uninstall.rs",
            &[
                "an_engine_that_setup_placed_is_said_with_and_without_purge",
                "nothing_is_said_of_who_placed_an_engine_without_the_lines_or_without_that_engine",
                "what_is_said_of_an_engine_setup_placed_is_what_is_true_of_each_system",
                "a_funnel_that_is_not_seen_to_be_off_stops_the_purge_and_goes_with_the_next_one",
                "nothing_is_deleted_when_a_line_of_the_record_cannot_be_understood",
                "nothing_is_deleted_when_the_service_could_not_be_stopped",
                "nothing_is_deleted_when_what_the_value_holds_is_not_known",
                "nothing_is_deleted_while_a_funnel_line_is_recorded_and_not_known_to_be_off",
                "nothing_is_deleted_while_a_service_of_a_window_holds_the_lock",
                "nothing_is_deleted_while_a_value_that_is_not_setups_stands_under_the_name",
                "with_the_service_stopped_and_the_value_gone_both_folders_go",
            ],
        ),
        (
            "crates/tenawa/src/cli/doctor.rs",
            &[
                "on_windows_an_outside_address_tenawa_cannot_use_is_sent_to_the_address_command",
                "on_windows_the_entrance_line_says_where_it_stands_and_who_can_reach_it",
                "on_windows_the_next_step_is_the_one_of_other_systems_and_offers_no_cloudflare_tunnel",
                "a_folder_of_npm_that_no_path_holds_is_a_question_mark_line_and_nothing_to_fix",
            ],
        ),
        (
            "crates/tenawa/src/cli/setup/outside.rs",
            &[
                "on_windows_a_cloudflare_address_of_the_settings_is_said_to_be_nobodys_to_run_here",
                "on_windows_no_cloudflare_tunnel_is_offered_and_a_missing_tailscale_has_its_usual_folder",
            ],
        ),
    ];
    const LINES: &str = "SETUP|SETUP-AGAIN|SETUP-ENGINE-ENVIRONMENT|SETUP-FOLDER|SETUP-HIGH|SETUP-NO-ENGINE|UNINSTALL|UNINSTALL-PURGE";
    let (_, windows) = check_jobs();
    let read = |file: &str| fs::read_to_string(root().join(file)).unwrap();
    let block = |start: &str| {
        let from = windows.find(start).unwrap_or_else(|| panic!("the job has no `{start}`"));
        windows[from..from + windows[from..].find("\n          }").unwrap()].to_string()
    };
    for needed in [
        "cargo test --no-fail-fast -p tenawa --lib -- cli::setup::windows cli::uninstall cli::said cli::doctor cli::status upkeep::installers_folder_line cli::setup::outside cli::address cli::connect 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa-setup --lib 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa-setup --test windows_run_value --test windows_purge 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa-setup --test windows_address --test windows_tailscale -- --test-threads=1 2>&1 | Tee-Object",
        "cargo test --no-fail-fast -p tenawa --test windows_setup -- --test-threads=1 --show-output 2>&1 | Tee-Object",
        "$lineNames += $setupNames\n",
        &format!("if ($line -match '^({LINES})=') {{"),
        "if ($ran -lt $moduleFloors[$module]) { $modulesShort += $module }",
        "if ($modulesShort.Count -gt 0) { throw",
    ] {
        assert!(windows.contains(needed), "the Windows job does not contain `{needed}`");
    }
    let setup_run = windows.find("--test windows_setup ").unwrap();
    assert!(setup_run < windows.find("--test windows_serve ").unwrap(), "windows_setup runs after an engine");
    let written: Vec<String> =
        block("$moduleFloors = [ordered]@{").lines().skip(1).map(|line| line.trim().to_string()).collect();
    let pinned: Vec<String> =
        MODULE_FLOORS.iter().map(|(module, floor)| format!("'{module}' = {floor}")).collect();
    assert_eq!(written, pinned, "the floors of the job are not the pinned ones");

    let from = windows.find("$names = @(").expect("the counted names");
    let counted = &windows[from..from + windows[from..].find("\n          )").unwrap()];
    for file in [
        "crates/tenawa/tests/windows_setup.rs",
        "crates/tenawa-setup/tests/windows_run_value.rs",
        "crates/tenawa-setup/tests/windows_purge.rs",
        "crates/tenawa-setup/tests/windows_address.rs",
        "crates/tenawa-setup/tests/windows_tailscale.rs",
    ] {
        let text = read(file);
        let tests = test_functions(&text);
        assert!(!tests.is_empty(), "no test was found in {file}");
        for (name, _) in tests {
            let at = text.find(&format!("fn {name}(")).unwrap();
            let unix_only = text[..at]
                .lines()
                .rev()
                .map(str::trim)
                .skip_while(|line| line.is_empty() || *line == "async")
                .take_while(|line| line.starts_with("#[") || line.starts_with("//"))
                .any(|line| line == "#[cfg(unix)]");
            assert_eq!(
                counted.contains(&format!("'{name}'")),
                !unix_only,
                "`{name}` of {file}: the job names the tests that run on Windows, and those"
            );
        }
    }

    for (file, names) in LIBRARY_NAMES {
        let text = read(file);
        for name in names {
            assert!(text.contains(&format!("fn {name}(")), "{file} has no test `{name}`");
            assert!(counted.contains(&format!("'{name}'")), "the job does not count `{name}` of {file}");
        }
    }

    let demanded = block("$demanded = @{");
    let names = windows.find("$setupNames = @(").expect("the tests whose lines are looked for");
    let setup_names = &windows[names..names + windows[names..].find("\n          )").unwrap()];
    for (name, body) in test_functions(&read("crates/tenawa/tests/windows_setup.rs")) {
        assert!(
            setup_names.contains(&format!("'{name}'")),
            "the job does not look for the lines of `{name}`"
        );
        let row = demanded
            .lines()
            .find_map(|line| line.trim().strip_prefix(&format!("'{name}' = @(")))
            .unwrap_or_else(|| panic!("`{name}` has no demanded line"));
        for line in row.split('\'').skip(1).step_by(2) {
            let held = match line {
                "RIG=built" => body.contains("rig_must_be_built()"),
                line => body.contains(&format!("println!(\"{line}\")")),
            };
            assert!(held, "`{name}` does not say `{line}`");
        }
        for said in body.split("println!(\"").skip(1).map(|rest| rest.split('"').next().unwrap()) {
            assert!(
                row.contains(&format!("'{said}'")),
                "`{name}` says `{said}`, which the job does not demand"
            );
        }
    }
}

/// The counting step demands, for each test of the real service, a fixed text; a test that ran to `ok` without it fails
/// the step. The table above compares only the start of a line, so a test whose words changed after the word and the
/// job's text did not would pass here and fail on the runner: the WHOLE demanded text must be in the body of its test.
/// (Where a line has a part that is only known at run time, the job demands what stands before it.)
#[test]
fn every_line_that_the_job_demands_of_the_real_service_is_a_text_that_its_test_holds() {
    let workflow = fs::read_to_string(root().join(".github/workflows/check.yml")).unwrap();
    let from = workflow.find("$demanded = @{").expect("the table of the demanded lines");
    let demanded = &workflow[from..from + workflow[from..].find("\n          }").unwrap()];
    let text = fs::read_to_string(root().join("crates/tenawa/tests/windows_serve.rs")).unwrap();
    let mut wrong = Vec::new();
    let mut looked = 0;
    for (name, body) in test_functions(&text) {
        let row = demanded
            .lines()
            .find_map(|line| line.trim().strip_prefix(&format!("'{name}' = @(")))
            .unwrap_or_else(|| panic!("`{name}` has no demanded line"));
        for line in row.split('\'').skip(1).step_by(2) {
            looked += 1;
            if !body.contains(line) {
                wrong.push(format!("`{name}` holds no text `{line}`"));
            }
        }
    }
    assert!(looked >= 39, "the guard looked at {looked} lines only");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What the tests of the real service print when they fail goes to the public log of the job. The text that a program
/// wrote (a command's two outputs, the log of the service, the diagnosis of the space) holds the scratch folder, the
/// name of the computer, the name of the account; it reaches a failure only through `scrub`. The owner and the list of
/// a folder or file are said as kinds and counts (`looks_like`, `store_facts`), never by name.
#[test]
fn what_the_tests_of_the_real_service_print_when_they_fail_goes_through_scrub() {
    let text = fs::read_to_string(root().join("crates/tenawa/tests/windows_serve.rs")).unwrap();
    let code = without_comment_lines(&text);
    // A command's two outputs: in one place, which scrubs them (`Scene::said`).
    assert_eq!(
        code.matches(".both()").count(),
        1,
        "a command's outputs are printed in another place than `said`"
    );
    let said_at = code.find("fn said(").expect("`Scene::said`");
    let both_at = code.find(".both()").unwrap();
    assert!(both_at > said_at && both_at - said_at < 200, "`.both()` is not in `Scene::said`");
    assert!(code[said_at..both_at].contains("self.scrub("), "`Scene::said` does not scrub");
    // The diagnosis of the space, the log and the output of a service: scrubbed (or cut and scrubbed, or handed to
    // `stop`, which does both), or only looked into.
    for needle in ["diagnosis()", ".stderr()", ".stdout()"] {
        for (at, _) in code.match_indices(needle) {
            let before = &code[at.saturating_sub(160)..at];
            let after = &code[at + needle.len()..(at + needle.len() + 40).min(code.len())];
            let line_start = code[..at].rfind('\n').map_or(0, |newline| newline + 1);
            assert!(
                before.contains("scrub(")
                    || before.contains(".cut(")
                    || before.contains(".stop(")
                    || after.starts_with(".contains(")
                    || code[line_start..at].trim_start().starts_with("let said = "),
                "`{needle}` is used without `scrub` near: {before}{needle}{after}"
            );
        }
    }
    // The ways a failure says what the folders of tenawa are: kinds and counts, by the functions that make them.
    for needed in [
        "fn looks_like(path: &Path) -> String {",
        "fn store_facts(dirs: &Dirs) -> String {",
        "fn describe(code: u32, answer: &Value) -> String {",
        "the-space-made-a-folder-of-tenawa-before-the-store-did",
        "the-store-of-the-test-folders-cannot-be-opened-by-this-elevated-process",
    ] {
        assert!(text.contains(needed), "windows_serve.rs lacks `{needed}`");
    }
    // What is hidden: the scratch folder, the folder it is in, the computer, the account, the temporary folders.
    let hiding = &text[text.find("fn hiding(").expect("`hiding`")..];
    let hiding = &hiding[..hiding.find("\n}\n").unwrap()];
    for hidden in [
        "space.root()",
        ".parent()",
        "\"COMPUTERNAME\"",
        "\"USERNAME\"",
        "\"TEMP\"",
        "\"TMP\"",
        "\"USERPROFILE\"",
    ] {
        assert!(hiding.contains(hidden), "`hiding` does not hide what `{hidden}` stands for");
    }
    // How it is hidden is the kit's, which tests it on every system: the long form, the doubled backslashes and the
    // forward slashes of a folder, a name in any letter case, the value of a pipe before anything else, the longest
    // first.
    let kit = fs::read_to_string(root().join("crates/tenawa-testkit/src/scrub.rs")).unwrap();
    for how in [
        "canonicalize(",
        "to_ascii_lowercase()",
        "replace('\\\\', r\"\\\\\")",
        "replace('\\\\', \"/\")",
        "\"tnw_pipe_\"",
        "Reverse(what.len())",
        "SHORTEST_NAME",
    ] {
        assert!(kit.contains(how), "the scrub of the kit lacks `{how}`");
    }
    assert!(
        kit.find("let text = hide_values(text);").unwrap() < kit.find("items.sort_by_key").unwrap(),
        "the value of a pipe is not hidden before the names"
    );
}

/// The calls of `pattern` (`panic!(`, `.stop(`) in `code` (the comments of which are blanked), each as the text of its
/// arguments, split at the commas that are not inside a bracket, a string or a character, with the line the call is
/// on. A name that is the end of a longer name (`debug_assert!(`) is not the call.
fn calls_of(code: &str, pattern: &str) -> Vec<(usize, Vec<String>)> {
    let chars: Vec<char> = code.chars().collect();
    let pattern_chars: Vec<char> = pattern.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    let mut at = 0;
    while at + pattern_chars.len() <= chars.len() {
        if chars[at..at + pattern_chars.len()] != pattern_chars[..]
            || (word(pattern_chars[0]) && at > 0 && word(chars[at - 1]))
        {
            at += 1;
            continue;
        }
        let line = chars[..at].iter().filter(|c| **c == '\n').count() + 1;
        let (mut i, mut depth) = (at + pattern_chars.len(), 1);
        let (mut args, mut current) = (Vec::new(), String::new());
        while i < chars.len() {
            let c = chars[i];
            // A string: ordinary (a backslash skips a character) or raw (`r"` and `r#"`, no escapes).
            let raw =
                c == 'r' && (i == 0 || !word(chars[i - 1])) && matches!(chars.get(i + 1), Some('"' | '#'));
            if raw {
                let hashes = chars[i + 1..].iter().take_while(|c| **c == '#').count();
                if chars.get(i + 1 + hashes) == Some(&'"') {
                    let mut end = i + 2 + hashes;
                    while end < chars.len()
                        && !(chars[end] == '"' && chars[end + 1..].iter().take(hashes).all(|c| *c == '#'))
                    {
                        end += 1;
                    }
                    let end = (end + 1 + hashes).min(chars.len());
                    current.extend(&chars[i..end]);
                    i = end;
                    continue;
                }
            }
            if c == '"' {
                let mut end = i + 1;
                while end < chars.len() && chars[end] != '"' {
                    end += if chars[end] == '\\' { 2 } else { 1 };
                }
                let end = (end + 1).min(chars.len());
                current.extend(&chars[i..end]);
                i = end;
                continue;
            }
            if c == '\'' {
                // A character (`'x'`, `'\\'`, `'\u{..}'`) or a lifetime (`'a`, no closing quote right after).
                let end = if chars.get(i + 1) == Some(&'\\') {
                    (i + 2..chars.len()).find(|&j| chars[j] == '\'')
                } else if chars.get(i + 2) == Some(&'\'') {
                    Some(i + 2)
                } else {
                    None
                };
                if let Some(end) = end {
                    current.extend(&chars[i..=end]);
                    i = end + 1;
                    continue;
                }
            }
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                ',' if depth == 1 => {
                    args.push(current.trim().to_string());
                    current.clear();
                    i += 1;
                    continue;
                }
                _ => {}
            }
            current.push(c);
            i += 1;
        }
        if !current.trim().is_empty() {
            args.push(current.trim().to_string());
        }
        found.push((line, args));
        at = i.max(at + 1);
    }
    found
}

/// `text` with every line that is a comment blanked (the line numbers stay).
fn without_comment_lines(text: &str) -> String {
    text.lines()
        .map(|line| if line.trim_start().starts_with("//") { "" } else { line })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_reader_of_calls_that_the_guards_of_the_real_service_rely_on_reads_strings_characters_and_brackets() {
    let code = "panic!(\"a, b {x}\", f(1, 2), r\"\\\\.\\pipe, x\", r#\"q\"w, z\"#, ',', '\\\\', [1, 2], 'a)\nassert!(x, \"m\");\ndebug_assert!(y);";
    let panics = calls_of(code, "panic!(");
    assert_eq!(panics.len(), 1);
    assert_eq!(panics[0].0, 1);
    assert_eq!(
        panics[0].1,
        ["\"a, b {x}\"", "f(1, 2)", "r\"\\\\.\\pipe, x\"", "r#\"q\"w, z\"#", "','", "'\\\\'", "[1, 2]", "'a"]
    );
    let asserts = calls_of(code, "assert!(");
    assert_eq!(asserts.len(), 1, "debug_assert! is not assert!");
    assert_eq!(asserts[0], (2, vec!["x".to_string(), "\"m\"".to_string()]));
    let nested = calls_of("scene.stop(\"w\", &format!(\"{}\", g(a, b)));", ".stop(");
    assert_eq!(nested[0].1, ["\"w\"", "&format!(\"{}\", g(a, b))"]);
}

/// The names that a failure or a printed line of the tests of the real service may print as they are: the words that
/// the tests chose themselves (a fixed word of the line, what failed, the words of a command, a number).
const PRINTED_AS_THEY_ARE: [&str; 11] = [
    "word",
    "what",
    "tries",
    "code",
    "times",
    "bytes",
    "number",
    "which",
    "words",
    "masks",
    "control_connected",
];
/// The calls whose result is safe to print: they scrub (or say only kinds and counts), and their own bodies are
/// checked by `the_texts_that_...`.
const PRINTED_AFTER: [&str; 16] = [
    "scrub(",
    "scrub_blind(",
    "scene.scrub(",
    "self.scrub(",
    "scene.cut(",
    "self.cut(",
    "scene.show(",
    "self.show(",
    "scene.said(",
    "self.said(",
    "self.gave_up_line(",
    "scene.gave_up_line(",
    "store_facts(",
    "looks_like(",
    "shape(",
    "why_not_read(",
];

/// Whether a printed argument is a fixed text, a number, or the result of one of the calls that scrub.
fn is_printed_safely(arg: &str) -> bool {
    let arg = arg.trim().trim_start_matches('&').trim();
    let numberlike = |text: &str| {
        !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '(' | ')'))
    };
    if arg.starts_with('"') || arg.starts_with("r\"") || arg.starts_with("r#\"") {
        return true;
    }
    if let Some(inner) = arg.strip_prefix("one_line(&") {
        return is_printed_safely(inner);
    }
    if PRINTED_AFTER.iter().any(|call| arg.starts_with(call)) {
        return true;
    }
    if arg == "self.line" || PRINTED_AS_THEY_ARE.contains(&arg) {
        return true;
    }
    // A length, a count or a number of seconds, of anything.
    numberlike(arg) && (arg.ends_with(".len()") || arg.ends_with(".as_secs()"))
}

/// An operand that `assert_eq!` or `assert_ne!` prints when it fails (both operands are printed): a number.
fn is_number_operand(arg: &str) -> bool {
    let arg = arg.trim();
    arg.parse::<i64>().is_ok()
        || matches!(arg, "code" | "times")
        || arg == "rows.total()"
        || arg
            .strip_suffix(".exit_code")
            .is_some_and(|name| name.chars().all(|c| c.is_alphanumeric() || c == '_'))
}

/// The names of the `{name}` and `{name:?}` that a format string holds, and how many `{}` and `{:?}` it holds.
fn placeholders(literal: &str) -> (Vec<String>, usize) {
    let (mut names, mut positional) = (Vec::new(), 0);
    let chars: Vec<char> = literal.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' && chars.get(i + 1) == Some(&'{') {
            i += 2;
        } else if chars[i] == '{' {
            let end = (i..chars.len()).find(|&j| chars[j] == '}').unwrap_or(chars.len() - 1);
            let inside: String = chars[i + 1..end].iter().collect();
            let name = inside.split(':').next().unwrap_or("").trim().to_string();
            if name.is_empty() {
                positional += 1;
            } else {
                names.push(name);
            }
            i = end + 1;
        } else {
            i += 1;
        }
    }
    (names, positional)
}

/// Every place of `code` that prints or fails with a text and what is wrong with it, as `line N: ...`.
fn unsafe_prints(code: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    // (the call, how many arguments come before the format string, whether those are printed as operands)
    let kinds: [(&str, usize, bool); 9] = [
        ("panic!(", 0, false),
        ("println!(", 0, false),
        ("eprintln!(", 0, false),
        ("print!(", 0, false),
        ("unreachable!(", 0, false),
        ("todo!(", 0, false),
        ("assert!(", 1, false),
        ("assert_eq!(", 2, true),
        ("assert_ne!(", 2, true),
    ];
    for (call, before, operands) in kinds {
        for (line, args) in calls_of(code, call) {
            if operands {
                for operand in args.iter().take(before) {
                    if !is_number_operand(operand) {
                        wrong.push(format!(
                            "line {line}: `{call}` prints the operand `{operand}`, which is not a number"
                        ));
                    }
                }
            }
            let Some(format) = args.get(before) else { continue };
            if !format.starts_with('"') {
                wrong.push(format!("line {line}: `{call}` has a format that is not a literal: `{format}`"));
                continue;
            }
            let (names, _) = placeholders(format);
            for name in names {
                if !PRINTED_AS_THEY_ARE.contains(&name.as_str()) {
                    wrong.push(format!("line {line}: `{call}` prints `{{{name}}}` as it is"));
                }
            }
            for arg in &args[before + 1..] {
                // `name = expr`: the expression is what is printed.
                let arg = match arg.split_once('=') {
                    Some((name, rest))
                        if !name.trim().is_empty()
                            && name.trim().chars().all(|c| c.is_alphanumeric() || c == '_')
                            && !rest.starts_with('=') =>
                    {
                        rest
                    }
                    _ => arg,
                };
                if !is_printed_safely(arg) {
                    wrong.push(format!(
                        "line {line}: `{call}` prints `{arg}`, which is not a fixed text or scrubbed"
                    ));
                }
            }
        }
    }
    wrong
}

/// Everything that the tests of the real service print or fail with is a fixed text, a number, the result of a call that
/// scrubs, or the owner and list of a folder as kinds (`unsafe_prints`), and the calls that say what failed or what was
/// waited for are given a literal. The log of the job is public: a text that holds a path, a pipe, the computer or the
/// account must not be printed as it is by any `panic!`, `assert!`, `assert_eq!` or `println!` of the file.
#[test]
fn every_text_that_the_tests_of_the_real_service_print_or_fail_with_is_fixed_or_scrubbed() {
    let text = fs::read_to_string(root().join("crates/tenawa/tests/windows_serve.rs")).unwrap();
    let code = without_comment_lines(&text);
    let wrong = unsafe_prints(&code);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // The guard sees what it is meant to see.
    assert!(calls_of(&code, "panic!(").len() >= 10, "the guard sees too few `panic!`");
    assert!(calls_of(&code, "assert!(").len() >= 40, "the guard sees too few `assert!`");
    assert!(calls_of(&code, "println!(").len() >= 10, "the guard sees too few `println!`");
    // What says what failed or what was waited for is given a literal: the word is fixed, the detail is scrubbed inside.
    for call in [".stop(", ".gave_up_line(", ".must("] {
        let calls = calls_of(&code, call);
        assert!(!calls.is_empty(), "the file has no `{call}`");
        for (line, args) in calls {
            assert!(
                // (`Scene::must` hands on the `what` that it was given, and its own calls are checked here too)
                args.first().is_some_and(|first| first.starts_with('"') || first == "what"),
                "line {line}: `{call}` is not given a literal for what failed"
            );
        }
    }
    // The functions that the printing relies on do what they are trusted for.
    let body = |start: &str| {
        let from = code.find(start).unwrap_or_else(|| panic!("no `{start}`"));
        let body = &code[from..];
        body[..body.find("\n    }\n").or(body.find("\n}\n")).unwrap()].to_string()
    };
    assert!(body("fn cut(").contains("one_line(&self.scrub("), "`cut` does not scrub before it cuts");
    assert!(body("fn show(").contains("self.scrub_in("), "`show` does not scrub the strings of an answer");
    assert!(body("fn scrub_in(").contains("self.scrub(text)"), "`scrub_in` does not scrub");
    assert!(body("fn stop(").contains("self.cut(detail"), "`stop` does not scrub its detail");
    assert!(body("fn say(").contains("self.scrub(text)"), "`say` does not scrub");
    let gave_up = body("fn gave_up_line(");
    assert!(
        gave_up.contains("self.cut(last,") && gave_up.contains("tail(&self.cut(&self.space.diagnosis()"),
        "`gave_up_line` does not scrub what the last answer was, or does not keep the end of what the space says"
    );
    assert!(
        gave_up.contains("Some(held) =>") && gave_up.contains("tail(&self.cut(&held.stderr(),"),
        "`gave_up_line` does not keep the end of what the service itself said"
    );
    // What the judges quote of the program is hidden before they cut it to a line.
    assert!(
        code.contains("judge_stdio_mcp(&said, &expected, &hide)")
            && code
                .contains("judge_doctor_at_medium(Some(ordinary.exit_code), &ordinary.stdout, &high, &hide)"),
        "a judge is not given the scrub that it applies before it cuts"
    );
}

/// Every wait of the tests of the real service that can run out says so on one line with the word of its test: how many
/// tries there were and what the last answer was (`Scene::gave_up_line`), and every failure of a scene starts with the
/// fixed word of the test it is in (`Scene::new` is given it). A wait that ends in a plain `panic!` would cost a whole
/// run to learn nothing.
#[test]
fn every_wait_of_the_tests_of_the_real_service_says_its_tries_and_its_last_answer_when_it_runs_out() {
    let text = fs::read_to_string(root().join("crates/tenawa/tests/windows_serve.rs")).unwrap();
    let code = without_comment_lines(&text);
    // The functions: from a line that starts one to the next line that does.
    let starts: Vec<usize> = code
        .match_indices("fn ")
        .map(|(at, _)| at)
        .filter(|at| code[..*at].chars().next_back().is_none_or(|before| before == ' ' || before == '\n'))
        .collect();
    let mut waiting = 0;
    for (index, start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(code.len());
        let function = &code[*start..end];
        let name = function[3..].split(['(', '<']).next().unwrap();
        if name == "wait_until" || !function.contains("wait_until(") {
            continue;
        }
        waiting += 1;
        assert!(function.contains("tries += 1"), "`{name}` waits and does not count its tries");
        assert!(
            function.contains("gave_up_line("),
            "`{name}` waits and does not say its last answer when it runs out"
        );
        // What the last try saw is kept by the wait itself (`last = ...` in the closure, after the declaration), and
        // for the service, whose last answer is what it said by then, it is made after the wait from what it said
        // (the wait of the service is in `serve_with`, which `serve` hands its own environment to).
        if name == "serve" || name == "serve_with" {
            assert!(
                function.contains("let last = format!(") && function.contains("stderr=["),
                "`serve` waits and does not say what the service said"
            );
        } else {
            assert!(
                function.matches("last = ").count() >= 2,
                "`{name}` waits and does not keep what the last try saw"
            );
        }
    }
    assert_eq!(
        waiting, 13,
        "the waits of the file are the service, the screen (three), the program in front, the overview, the pipe, the answer of the stdio server, the file of a stand-in, the port of a listening process, the port the service listens on, an alert that is posted and a process that claims the port of every address"
    );
    // Every scene of a test is given the word of the line of that test.
    let workflow = fs::read_to_string(root().join(".github/workflows/check.yml")).unwrap();
    let demanded_from = workflow.find("$demanded = @{").expect("the table of the demanded lines");
    let demanded =
        &workflow[demanded_from..demanded_from + workflow[demanded_from..].find("\n          }").unwrap()];
    for (name, body) in test_functions(&text) {
        let from = demanded
            .find(&format!("'{name}' = @("))
            .unwrap_or_else(|| panic!("`{name}` has no demanded line"));
        let row = &demanded[from + name.len()..];
        let word = row.split('\'').nth(2).unwrap().split('=').next().unwrap().to_string();
        // (A scene whose engine is started at the level of this process is made by the second constructor: the same
        // word, the same checks.)
        let mut scenes = calls_of(&body, "Scene::new(");
        scenes.extend(calls_of(&body, "Scene::with_engine_at_the_level_of_this_process("));
        scenes.extend(calls_of(&body, "Scene::with_stand_ins("));
        assert!(!scenes.is_empty(), "`{name}` makes no scene");
        for (_, args) in scenes {
            assert_eq!(
                args[0],
                format!("\"{word}\""),
                "`{name}` makes a scene that does not carry the word of its line"
            );
        }
        // Whatever a test says when it fails starts with the fixed word of its line, so that the summary of the job,
        // which copies the lines that start with a word, shows the failure too: every `assert!`, `assert_eq!`,
        // `assert_ne!`, `panic!` and `.expect(` of a test, and no `.unwrap()` (its text says nothing).
        for (call, at) in
            [("assert!(", 1), ("assert_eq!(", 2), ("assert_ne!(", 2), ("panic!(", 0), (".expect(", 0)]
        {
            for (line, args) in calls_of(&body, call) {
                let starts = args.get(at).is_some_and(|text| text.starts_with(&format!("\"{word}=")));
                // (`panic!("{}", scene.gave_up_line(..))`: that line starts with the word by itself.)
                let by_itself = args.get(at).is_some_and(|text| text == "\"{}\"")
                    && args.get(at + 1).is_some_and(|text| text.starts_with("scene.gave_up_line("));
                assert!(
                    starts || by_itself,
                    "`{name}` (line {line} of the test): `{call}` does not start its text with `{word}=`"
                );
            }
        }
        assert!(
            !body.contains(".unwrap()"),
            "`{name}` has an `.unwrap()`: its failure says nothing of its test"
        );
        // The failure of `assert_eq!` and `assert_ne!` prints the line `assertion `left == right` failed: <text>`, which
        // does not start with the word, so the summary of the job (it copies the lines that start with a word) would
        // not copy it: a test compares with `assert!(a == b, "WORD=...")`.
        assert!(
            !body.contains("assert_eq!(") && !body.contains("assert_ne!("),
            "`{name}` has an `assert_eq!` or `assert_ne!`: its failure line does not start with `{word}=`"
        );
    }
}

/// A future of tokio that is made as the argument of `block_on` is made OUTSIDE the context of the runtime, and some
/// of them need that context when they are made (`tokio::time::sleep` reads the handle of the runtime then, tokio
/// 1.54.1 `time/sleep.rs:250`): in the run 50113806096 the test of the stdio server panicked with "there is no reactor
/// running" for that reason. The tests of the real service on Windows put such a future in an `async` block.
///
/// What this sees, and no more: a future written BY ITS FULL PATH (`tokio::time::`, `tokio::net::`, `tokio::io::`,
/// `tokio::task::`) as the DIRECT argument of `block_on` (whitespace is ignored). A future that is bound to a
/// variable first, or one that is written through an import (`sleep(`, `timeout(`), is not seen: the review of the
/// files is what covers those (the table of the report of run 50113806096 lists every call).
#[test]
fn no_tokio_future_is_written_by_its_full_path_as_the_argument_of_block_on_in_the_tests_of_the_real_service()
{
    for file in ["windows_serve.rs", "windows_service_pipe.rs", "windows_service_client.rs"] {
        let text = fs::read_to_string(root().join("crates/tenawa/tests").join(file)).unwrap();
        let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        for eager in [
            "block_on(tokio::time::",
            "block_on(tokio::net::",
            "block_on(tokio::io::",
            "block_on(tokio::task::",
        ] {
            assert!(
                !squeezed.contains(eager),
                "`{file}` makes a future of tokio as the argument of `block_on` (`{eager}`): it is made outside the runtime"
            );
        }
    }
}

/// The two tests that the second run of the real service showed to ask the wrong question ask the right one: the
/// command line at the high level is asked with an engine and a session in the space, and the list it gives must hold
/// that session (a service with no engine answers `engine_down`, which is the service's honest answer and no proof that
/// the list came through it); `press` is given the token of a `look`, because the input check answers before the gate
/// of Windows does.
#[test]
fn the_tests_of_the_command_line_at_high_and_of_the_changing_tools_ask_what_they_claim() {
    let text = fs::read_to_string(root().join("crates/tenawa/tests/windows_serve.rs")).unwrap();
    let tests = test_functions(&text);
    let body =
        |name: &str| tests.iter().find(|(found, _)| found == name).map(|(_, body)| body.clone()).unwrap();
    let high = body("a_cli_at_high_talks_to_the_service_at_medium");
    assert!(
        high.contains("Scene::new(\"CLI-AT-HIGH\", true)"),
        "the high-level test is made without an engine"
    );
    assert!(high.contains("scene.open_session()"), "the high-level test opens no session");
    assert!(
        high.contains("overview_lists_the_session:"),
        "the high-level test does not say whether the list holds the session"
    );
    let pressing = body("keys_that_are_pressed_type_a_line_that_the_session_runs");
    assert!(
        pressing.contains("\"--screen_token\", &token") && pressing.contains("looked[\"screen_token\"]"),
        "`press` is not given the token of a `look`"
    );
    let kit = fs::read_to_string(root().join("crates/tenawa-testkit/src/serve_judge.rs")).unwrap();
    assert!(
        kit.contains("&& talk.overview_lists_the_session"),
        "the judge of the high-level command line does not demand the session in the list"
    );
}

/// The lines that say what could not be known are not only the rig's: the retry of a rename over a
/// file held open says `RETRY=seen ...` or `RETRY=unknown ...`, and the Windows job copies every
/// line that starts with `RIG=`, `RETRY=` or `INHERITED=` into the summary and fails when the test of
/// the retry (or one of the rig) ran to `ok` and said none; `INHERITED=` is shown and not demanded.
#[test]
fn the_summary_of_the_windows_job_copies_the_rig_lines_and_the_retry_line() {
    let (_, windows) = check_jobs();
    for needed in [
        "if (($line -match '^(RIG|RETRY|INHERITED|JOB|GRANDCHILD|PIPE-AT-MEDIUM|ENGINE-AT-MEDIUM|SHUTDOWN)=') -or ($line -match '^RIG-TOKENS ') -or ($line -match '^(SERVE-STATUS|OVERVIEW-LOOK|CHANGING-TOOLS|SAY-CMD|SAY-POWERSHELL|PRESS-KEYS|STOP-TURN|END-SESSION|KEEP-ALIVE|SAY-HIDDEN|HIDE|CLI-AT-HIGH|SERVICE-PIPE|NAME-TAKEN|SECOND-SERVE|NO-SERVICE|REMOTE|SERVE-SHUTDOWN|ENGINE-START-SELF|ENGINE-AFTER-SERVE|ENGINE-START-NONE|ENGINE-NO-PROGRAM|NO-LISTENER|SERVE-AT-HIGH|STORE-AT-MEDIUM|VALUE-AT-HIGH|SETTINGS-AT-MEDIUM|BATCH-PROMPT|BATCH-FOLDER|BATCH-ENDED|NEW-PROJECT|SCRIPT-ROW|OPEN-TERMINAL|HOME-FOLDER|NEW-BRANCH|EXE-PROMPT|EXE-ARGS|STDIO-MCP|WINFACT-PORT-SHARED|WINFACT-PORT-SHARED-DETAIL|WINFACT-PORT-SHARED-EXCLUSIVE|WINFACT-PORT-WILDCARD|WINFACT-PORT-WILDCARD-LOOPBACK|WINFACT-PORT-WILDCARD-PLAIN|WINFACT-PORT-WILDCARD-PLAIN-LOOPBACK|ENTRANCE-WILDCARD|ENTRANCE-PORT|ENTRANCE-OFF|ENTRANCE-LOGIN|NO-JOIN|OUTSIDE-HIDDEN|ALERT-WEBHOOK|ALERT-TERMINAL|DOCTOR-AT-MEDIUM|SERVE-REFUSAL|MASKS|WEDGE|RESTART-WITH-CLIENT|LARGE-ANSWER|LARGE-ANSWER-WAITS|LARGE-ANSWER-UNREAD-AT-RETURN|SETTLE-SENDS-NOTHING|CARRIES|BUSY|PIPE-LOST|STOP-REQUEST)=') -or ($line -match 'failed: (SETTLE-SENDS-NOTHING|CARRIES|LARGE-ANSWER|LARGE-ANSWER-WAITS|BUSY|PIPE-LOST|STOP-REQUEST)=') -or ($line -match '^(CLIENT-TALKS|CLIENT-REFUSES|NO-VALUE|NO-PIPE|BUSY-FREED|BUSY-STAYS|CASE-NOT-BUILT) ') -or ($line -match '^(ENGINE-STARTED|ENGINE-OUTLIVES-STARTER|ENGINE-SURVIVES-CTRL-BREAK|ALREADY-RUNNING|SECOND-SERVER-START|NO-PROGRAM|START-NAME-TAKEN|ENGINE-ENVIRONMENT)=')) {",
        "$retryNames = @('a_file_held_open_is_replaced_after_a_retry')",
        "$lineNames = @($rigNames) + @($retryNames) + @($serviceNames) + @($serveNames) + @($startNames)",
        "$infoNames = @('an_administrators_owned_file_with_the_exact_list_is_taken_back')",
        "$shownNames = @($firstNames) + @(@($lineNames) + @($infoNames) | Where-Object { $firstNames -notcontains $_ })",
        "foreach ($name in $shownNames) {",
    ] {
        assert!(windows.contains(needed), "the counting step does not contain `{needed}`");
    }
    // The test of the retry is a counted name, and says one of the two lines in each way it can end.
    assert!(windows.contains("'a_file_held_open_is_replaced_after_a_retry'"));
    let text = fs::read_to_string(root().join("crates/tenawa-store/tests/windows_store.rs")).unwrap();
    let start = text.find("fn a_file_held_open_is_replaced_after_a_retry(").expect("the test of the retry");
    let body = &text[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    for line in ["eprintln!(\n            \"RETRY=unknown ", "eprintln!(\n        \"RETRY=seen "] {
        assert!(body.contains(line), "the test of the retry does not say `{}`", line.trim());
    } // The take-back test says an `INHERITED=` line, which is shown and not demanded: the test is not among the
    // names that fail the step when they say nothing.
    let start = text
        .find("fn an_administrators_owned_file_with_the_exact_list_is_taken_back(")
        .expect("the take-back test");
    let body = &text[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    // The test whose three lowered starts may differ in the kind of token says so when they do.
    let engine_text =
        fs::read_to_string(root().join("crates/tenawa-engine/tests/windows_medium.rs")).unwrap();
    let first = engine_text
        .find("fn an_engine_started_at_medium_is_greeted_through_the_ordinary_branch(")
        .expect("the first test of the rig");
    let first_body = &engine_text[first..];
    let first_body = &first_body[..first_body.find("\n}\n").unwrap()];
    assert!(
        first_body.contains("rig::tokens_line("),
        "the test with three lowered starts does not say when their tokens differ"
    );
    assert_eq!(
        body.matches("INHERITED=").count(),
        3,
        "the take-back test does not say its INHERITED= line in each of the three ways it can end"
    );
    assert!(
        !windows.contains("$lineNames = @($rigNames) + @($retryNames) + @($infoNames)"),
        "an information-only line was made one that must be said"
    );
}

/// A child test of the rig does nothing unless the rig of a test in the same scratch folder started it
/// (`tenawa_testkit::rig::require_parent`): run by hand it would otherwise open a store at the default
/// folders of a person or greet the engine of a person. The check is the first thing each one does, before
/// anything is opened, resolved or sent: in the body of every `fn rig_child_…` the call of the check (or of
/// `start_as_a_child`, whose first call is the check) comes before every use of the environment, a folder,
/// the store, a pipe or the engine client.
#[test]
fn every_child_test_of_the_rig_checks_that_its_parent_started_it_before_it_touches_anything() {
    let files = [
        "crates/tenawa-engine/tests/windows_medium.rs",
        "crates/tenawa-store/tests/windows_medium.rs",
        "crates/tenawa-engine/tests/windows_job.rs",
    ];
    let touches = [
        "Store::open",
        "dirs_from",
        "client_of(",
        "OpenOptions",
        "pipe_names",
        "engine_pipe_of",
        "std::env::var",
        "std::env::temp_dir",
        "SocketEngine",
        "print_own_facts",
        "fs::",
    ];
    let mut children = 0;
    for file in files {
        let text = fs::read_to_string(root().join(file)).unwrap();
        // The helper that the children of one file share starts with the check.
        if let Some(start) = text.find("fn start_as_a_child(") {
            let body = &text[start..];
            let body = &body[..body.find("\n}\n").unwrap()];
            let check =
                body.find("rig::require_parent(").expect("`start_as_a_child` does not check its parent");
            for touched in touches {
                if let Some(at) = body.find(touched) {
                    assert!(check < at, "`start_as_a_child` uses `{touched}` before it checks its parent");
                }
            }
        }
        let mut rest = text.as_str();
        while let Some(at) = rest.find("fn rig_child_") {
            let from = &rest[at..];
            let name = from["fn ".len()..from.find('(').unwrap()].to_string();
            let body = &from[..from.find("\n}\n").unwrap()];
            let gate = ["rig::require_parent(", "start_as_a_child("]
                .iter()
                .filter_map(|call| body.find(call))
                .min()
                .unwrap_or_else(|| panic!("`{name}` does not check that its parent started it"));
            for touched in touches {
                if let Some(first) = body.find(touched) {
                    assert!(
                        gate < first,
                        "`{name}` uses `{touched}` before it checks that its parent started it"
                    );
                }
            }
            children += 1;
            rest = &from[1..];
        }
    }
    assert!(children >= 4, "the child tests of the rig were not found ({children})");
}

/// The problems a PowerShell reader would meet in `text` that a text search cannot see, found without PowerShell:
/// a string that is not closed on its line (an apostrophe inside a single-quoted string, a double quote left open;
/// a backtick escapes in a double-quoted one, and a `#`
/// outside a string starts a comment), and a bracket (`(`, `{`, `[`) that is not closed by its own kind before the
/// text ends. It cannot find any other fault (an operator in the wrong place, a misspelled command, a variable that
/// is not set) and it does not read nested quotes inside `$( … )` in a double-quoted string: those are skipped as
/// part of the string.
fn powershell_problems(text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let mut open: Vec<(char, usize)> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let chars: Vec<char> = line.chars().collect();
        let (mut single, mut double) = (false, false);
        let mut at = 0;
        while at < chars.len() {
            let c = chars[at];
            if single {
                // (`''` inside a single-quoted string is an escaped apostrophe: closing and opening again at once
                // leaves the same state, so it needs no case of its own.)
                if c == '\'' {
                    single = false;
                }
            } else if double {
                if c == '`' {
                    at += 1;
                } else if c == '"' {
                    double = false;
                }
            } else {
                match c {
                    '\'' => single = true,
                    '"' => double = true,
                    '#' => break,
                    '(' | '{' | '[' => open.push((c, number)),
                    ')' | '}' | ']' => {
                        let wanted = match c {
                            ')' => '(',
                            '}' => '{',
                            _ => '[',
                        };
                        match open.pop() {
                            Some((kind, _)) if kind == wanted => {}
                            other => problems.push(format!("line {number}: `{c}` closes {other:?}")),
                        }
                    }
                    _ => {}
                }
            }
            at += 1;
        }
        if single {
            problems.push(format!("line {number}: a single-quoted string is not closed on its line: {line}"));
        }
        if double {
            problems.push(format!("line {number}: a double-quoted string is not closed on its line: {line}"));
        }
    }
    for (kind, number) in open {
        problems.push(format!("line {number}: `{kind}` is never closed"));
    }
    problems
}

/// The bodies of the `run:` blocks of the steps of the Windows job, with the name of the step.
fn windows_run_blocks(windows: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    for step in windows.split("\n      - ").skip(1) {
        let name = step
            .lines()
            .find_map(|line| line.trim().strip_prefix("name: "))
            .unwrap_or("(unnamed)")
            .to_string();
        let lines: Vec<&str> = step.lines().collect();
        let Some(start) = lines.iter().position(|line| line.trim() == "run: |") else { continue };
        let body: Vec<&str> = lines[start + 1..]
            .iter()
            .copied()
            .take_while(|line| line.trim().is_empty() || line.len() - line.trim_start().len() >= 10)
            .collect();
        blocks.push((name, body.join("\n")));
    }
    blocks
}

/// The text of the Windows job's counting step must be PowerShell that parses, and nothing on the Mac runs it: a
/// guard on its text found every name and word while a stray apostrophe made the whole step unable to run. The
/// check is of quotes and brackets only (see [`powershell_problems`]). Its stated limits: it cannot see a stray double
/// quote inside a string whose quotes still balance, nor a wrong name, command or operator.
#[test]
fn every_run_block_of_the_windows_job_closes_its_quotes_and_brackets() {
    let (_, windows) = check_jobs();
    let blocks = windows_run_blocks(&windows);
    assert!(blocks.len() >= 7, "the run blocks of the Windows job were not found ({})", blocks.len());
    assert!(
        blocks.iter().any(|(name, _)| name.starts_with("The tests that must have run, counted")),
        "the counting step was not among the run blocks"
    );
    for (name, body) in blocks {
        let problems = powershell_problems(&body);
        assert!(
            problems.is_empty(),
            "the step `{name}` does not close its quotes and brackets: {problems:?}"
        );
    }
}

#[test]
fn the_check_of_powershell_text_finds_what_it_is_for_and_no_more() {
    // What it is for: the apostrophe that broke the counting step, a double quote left open, a bracket not closed.
    let apostrophe = "$summary = @('### the service phase's lines', '')";
    assert!(
        powershell_problems(apostrophe)
            .iter()
            .any(|problem| problem.contains("single-quoted string is not closed"))
    );
    assert!(!powershell_problems("$a = \"open").is_empty());
    assert!(!powershell_problems("if ($a) { $b = @(1, 2 }").is_empty());
    assert!(!powershell_problems("foo(").is_empty());
    assert!(!powershell_problems("$x = @( }").is_empty(), "a bracket closed by another kind");
    assert!(!powershell_problems(")").is_empty());
    // What it must let through: an escaped apostrophe, an apostrophe in a double-quoted string or a comment, a `#` in a
    // string, a backtick-escaped quote, brackets in a regular expression in a string.
    for good in [
        "$a = 'it''s fine'",
        "$a = \"it's fine\"",
        "$a = 1 # it's a comment (",
        "$a = '^---- (\\S+) stdout ----$' # x",
        "$a = \"say `\"hi`\" now\"",
        "$a = \"x `\" (y\"",
        "if ($line -match '^(RIG|RETRY)=') { $x[0] = @('a', 'b') }",
        "throw \"these did not run: $($missing -join ', ')\"",
    ] {
        assert_eq!(powershell_problems(good), Vec::<String>::new(), "{good}");
    }
}

/// The test space of Windows does not make the two folders of tenawa. The test process of the runner is elevated, so a
/// folder it makes belongs to the Administrators group and inherits its list, and the store refuses such a folder
/// (decision 0101): the first run of the real service found all fourteen of its tests stopped by exactly that. The
/// store makes the folders, owned by the account. The space still says where they are (`config_dir`, `data_dir`, and
/// the two variables of `env`), and the Unix space, whose permission bits the store tightens, goes on making them.
#[test]
fn the_space_of_windows_does_not_make_the_two_folders_of_the_store() {
    let space = fs::read_to_string(root().join("crates/tenawa-testkit/src/windows_space.rs")).unwrap();
    let new = &space[space.find("pub fn new() -> io::Result<EngineSpace> {").expect("EngineSpace::new")..];
    let made = &new[new.find("for dir in [").expect("the list of folders the space makes")..];
    let made = &made[..made.find("] {").expect("the end of the list")];
    for folder in ["tenawa-config", "tenawa-data", "config_dir", "data_dir"] {
        assert!(
            !made.contains(folder),
            "the space of Windows makes the folder `{folder}` of tenawa: the store makes it"
        );
    }
    assert!(made.contains("\"home\""), "the list of the folders the space makes was not read: {made}");
    // It still says where they are.
    assert!(
        space.contains("self.root.join(\"tenawa-config\")")
            && space.contains("self.root.join(\"tenawa-data\")")
    );
    assert!(space.contains("(\"TENAWA_CONFIG_DIR\".to_string(), text(self.config_dir()))"));
    assert!(space.contains("(\"TENAWA_DATA_DIR\".to_string(), text(self.data_dir()))"));
    // The Unix space is as it was.
    let unix = fs::read_to_string(root().join("crates/tenawa-testkit/src/unix_space.rs")).unwrap();
    assert!(
        unix.contains("\"tenawa-config\", \"tenawa-data\"]"),
        "the Unix space no longer makes its folders"
    );
}

/// The test space of Windows ends a process only through a handle it holds: a process id is given to a kill
/// only while the space has an open handle to that very process (then no other process can have the number),
/// or the kill goes through the handle. There are two such places, both in the rig (`rig/lowered.rs`): the
/// timeout of the child it started and waits for, and the engine process the space confirmed and holds. The
/// space itself (`windows_space.rs`) names no way to end a process at all.
#[test]
fn the_test_space_of_windows_ends_a_process_only_through_a_handle_it_holds() {
    let space = fs::read_to_string(root().join("crates/tenawa-testkit/src/windows_space.rs")).unwrap();
    for ended_by_number in ["taskkill", "end_process_tree", "kill_process_tree", "TerminateProcess", "/PID"] {
        assert!(
            !space.contains(ended_by_number),
            "windows_space.rs names `{ended_by_number}`: no process is ended by its number there"
        );
    }
    let lowered = fs::read_to_string(root().join("crates/tenawa-testkit/src/rig/lowered.rs")).unwrap();
    // The one place a process id reaches a kill is a private function, and the program that kills is named once.
    assert_eq!(lowered.matches("taskkill.exe").count(), 1, "a second way to name taskkill");
    let defined = lowered.find("\nfn end_process_tree(").expect("end_process_tree is private (not `pub`)");
    assert!(!lowered.contains("pub fn end_process_tree"), "end_process_tree is public");
    let function = |start: &str, end: &str| {
        let from = lowered.find(start).unwrap_or_else(|| panic!("no `{start}`"));
        let body = &lowered[from..];
        body[..body.find(end).unwrap()].to_string()
    };
    let run = function("fn run_once(", "\n}\n");
    let end_tree = function("pub fn end_tree(", "\n    }\n");
    let in_definition = function("\nfn end_process_tree(", "\n}\n");
    assert!(in_definition.contains("taskkill.exe"), "the kill is not where it is said to be");
    // Every call is in one of the two places, and each is where its handle is open.
    let calls: Vec<usize> = lowered.match_indices("end_process_tree(").map(|(at, _)| at).collect();
    let outside = calls.iter().filter(|at| **at != defined + "\nfn ".len()).count();
    assert_eq!(
        outside, 2,
        "end_process_tree is called {outside} times; it may be called in the timeout of `run_once` and in `end_tree` only"
    );
    assert!(
        run.contains("end_process_tree(process_id)"),
        "the timeout of `run` does not end the tree it started"
    );
    assert!(run.contains("if waited == WAIT_TIMEOUT {"), "the kill of `run` is not at its timeout");
    assert!(
        run.find("end_process_tree(").unwrap() > run.find("if waited == WAIT_TIMEOUT {").unwrap(),
        "`run` ends a tree outside its timeout"
    );
    assert!(end_tree.contains("end_process_tree(self.pid)"), "`end_tree` does not end the engine it holds");
    // The ends of a process that go through a handle are the places that hold one: the timeout of a child that
    // was started and is waited for, the engine the space holds, a child that was made suspended and could not be
    // put in its job (it ran nothing, and its handle is open), and a job, which is ended through its own handle.
    let end_suspended = function("fn end_suspended(", "\n}\n");
    let job_end = function("pub fn end(&self) {", "\n    }\n");
    assert_eq!(lowered.matches("TerminateProcess(").count(), 3, "a fourth place ends a process by force");
    for (place, text) in [
        ("the timeout of run_once", &run),
        ("EngineProcess::end_tree", &end_tree),
        ("end_suspended", &end_suspended),
    ] {
        assert!(text.contains("TerminateProcess("), "{place} does not end a process through its handle");
    }
    assert_eq!(lowered.matches("TerminateJobObject(").count(), 1, "a second place ends a job");
    assert!(
        job_end.contains("TerminateJobObject("),
        "the job is not ended through its own handle in `HeldChild::end`"
    );
}

/// The five lines the service phase waits for are said by their five tests, each in the words of the rig, and the
/// Windows job copies them into its summary and fails only when a test said none: not for a value that says
/// `unknown` or `differs` (the orchestrator reads the summary and decides).
#[test]
fn the_five_tests_of_the_service_phase_say_their_lines_and_the_job_does_not_fail_on_what_they_say() {
    let (_, windows) = check_jobs();
    let tests = [
        (
            "a_child_that_dies_leaves_no_process_of_its_job",
            "crates/tenawa-testkit/tests/windows_job.rs",
            ["rig::JOB_HELD", "rig::job_unknown("],
        ),
        (
            "a_grandchild_of_the_rig_keeps_the_token",
            "crates/tenawa-testkit/tests/windows_job.rs",
            ["rig::grandchild_line(", "rig::grandchild_unknown("],
        ),
        (
            "a_pipe_made_at_medium_is_the_accounts_alone_and_carries_no_label",
            "crates/tenawa-engine/tests/windows_job.rs",
            ["rig::pipe_line(", "rig::pipe_unknown("],
        ),
        (
            "an_engine_started_outside_the_job_answers_two_processes_inside_it",
            "crates/tenawa-engine/tests/windows_job.rs",
            ["rig::ENGINE_REACHABLE", "engine_unknown("],
        ),
        (
            "a_stand_in_service_ends_on_ctrl_break",
            "crates/tenawa-testkit/tests/windows_job.rs",
            ["rig::shutdown_line(", "rig::shutdown_unknown("],
        ),
    ];
    let from = windows.find("$serviceNames = @(").expect("the job lists the tests of the service phase");
    let list = &windows[from..from + windows[from..].find("\n          )").unwrap()];
    for (name, file, says) in tests {
        assert!(list.contains(&format!("'{name}'")), "the job does not look for the line of `{name}`");
        let text = fs::read_to_string(root().join(file)).unwrap();
        let start = text.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("no test `{name}` in {file}"));
        let body = &text[start..];
        let body = &body[..body.find("\n}\n").unwrap()];
        for word in says {
            assert!(body.contains(word), "`{name}` never says `{word}`");
        }
    }
    // The test of the stand-in judges the stand-in first: it waits for the stand-in and gives its end to the
    // judgement together with what the sender said, and does not stop at the sender's report.
    let text = fs::read_to_string(root().join("crates/tenawa-testkit/tests/windows_job.rs")).unwrap();
    let start = text.find("fn a_stand_in_service_ends_on_ctrl_break(").unwrap();
    let body = &text[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(
        !body.contains("step::BREAK"),
        "the stand-in test ends on the sender's report before it looks at the stand-in"
    );
    let waits = body.find("wait_for_exit(").expect("the stand-in test never waits for the stand-in");
    let judges = body
        .find("rig::shutdown_line(&ended, &held.stdout(), &sender)")
        .expect("the stand-in test does not judge the stand-in by its end and what it said");
    assert!(waits < judges);
    assert!(body.contains("rig::SenderSaid::"), "the sender's words are not handed to the judgement");
    // The prefixes the summary copies.
    for prefix in ["JOB", "GRANDCHILD", "PIPE-AT-MEDIUM", "ENGINE-AT-MEDIUM", "SHUTDOWN"] {
        assert!(
            windows.contains(&format!("|{prefix}")) || windows.contains(&format!("({prefix}|")),
            "the summary does not copy the lines that start with `{prefix}=`"
        );
    }
    // The comment of the step names the good values of the pipe line, the new one too.
    let raw = fs::read_to_string(root().join(".github/workflows/check.yml")).unwrap();
    assert!(
        raw.contains("`owner-me no-label` or `owner-me label-medium`"),
        "the comment does not name both good values"
    );
    // Nothing in the code of the job fails on the value of a line.
    for forbidden in ["differs", "-match 'unknown", "-match '.*unknown", "unknown'"] {
        assert!(!windows.contains(forbidden), "the Windows job reads the value of a line (`{forbidden}`)");
    }
}

/// What a test step of the Windows job reports cannot be hidden by the step itself: it ends with
/// the exit code of the test run (or the last non-zero one of several), it never says `exit 0`,
/// and what it writes to the log shared with the counting step is added to it, not written over
/// it (a step that overwrote the log would erase the names the steps before it earned).
#[test]
fn what_a_test_step_of_the_windows_job_reports_is_not_hidden_by_the_step() {
    let (_, windows) = check_jobs();
    let steps: Vec<&str> = windows.split("\n      - ").skip(1).collect();
    let mut tested = 0;
    for step in steps.iter().filter(|step| step.contains("cargo test")) {
        tested += 1;
        let lines: Vec<&str> = step.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        let last = *lines.last().unwrap();
        assert!(
            last == "exit $LASTEXITCODE" || last == "exit $code",
            "a test step does not end with the exit code of its tests: {step}"
        );
        assert!(!lines.iter().any(|line| line.starts_with("exit 0")), "a test step says `exit 0`: {step}");
        for hiding in ["SilentlyContinue", "|| ", "continue-on-error"] {
            assert!(!step.contains(hiding), "a test step contains `{hiding}`: {step}");
        }
        for (at, line) in lines.iter().enumerate() {
            if line.contains("Tee-Object -FilePath $log") {
                assert!(line.contains("-Append"), "a test step writes over the shared log: {line}");
            }
            if line.starts_with("cargo test") {
                assert!(
                    line.contains("2>&1 | Tee-Object -FilePath"),
                    "a test run is not written to a log: {line}"
                );
                if last == "exit $code" {
                    assert_eq!(
                        lines.get(at + 1).copied(),
                        Some("if ($LASTEXITCODE -ne 0) { $code = $LASTEXITCODE }"),
                        "the exit code of a test run is lost: {line}"
                    );
                }
            }
        }
        if last == "exit $code" {
            assert!(
                lines.contains(&"$code = 0"),
                "the exit code of a step with several runs does not start at 0: {step}"
            );
        }
    }
    assert_eq!(tested, 10, "the ten test steps");
    // The counting step fails the job, it does not just print.
    assert!(windows.contains("throw \"these tests did not run to `ok`"));
}

// ---- what the public copy of this repository says about itself ---------------------------------------------------------
//
// The public tree leaves out the internal documents (`xtask/src/public.rs`). The three tests below keep what stays
// from pointing at what leaves, and keep a new document from being published without anybody having chosen so. They
// read the files git tracks, so they give the same answer in this checkout and in the public tree.

/// The paths git tracks in this checkout. The folder is not read: a `target/`, `.claude/` or `.cargo/` that only this
/// computer has must not change the answer. These tests do not skip: xtask is never built from a packaged tarball
/// (it is not published), so a folder that is not a git checkout, or a computer without `git`, is a failure here,
/// not a pass with nothing checked.
fn tracked_files() -> Vec<String> {
    let run = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE")
            .current_dir(root())
            .output()
            .unwrap_or_else(|error| panic!("git did not run, so nothing could be checked: {error}"));
        assert!(
            output.status.success(),
            "git {args:?} failed in {}: these tests read the files git tracks, so they need a git checkout: {}",
            root().display(),
            text(&output.stderr)
        );
        output
    };
    let top = PathBuf::from(text(&run(&["rev-parse", "--show-toplevel"]).stdout).trim());
    assert_eq!(
        top.canonicalize().ok(),
        root().canonicalize().ok(),
        "{} is not the top of a git checkout, so nothing could be checked",
        root().display()
    );
    let tracked: Vec<String> = run(&["ls-files", "-z"])
        .stdout
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(text)
        .collect();
    assert!(!tracked.is_empty(), "git tracks no file here, so nothing could be checked");
    tracked
}

fn is_markdown_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

/// The tracked markdown files that are published, with their text.
fn published_documents(tracked: &[String]) -> Vec<(String, String)> {
    tracked
        .iter()
        .filter(|path| is_markdown_file(path) && !public::is_left_out(path))
        .map(|path| (path.clone(), fs::read_to_string(root().join(path)).unwrap()))
        .collect()
}

/// `a/b/../c` as `a/c`; `None` when it leaves the root.
fn normalized(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// The relative link targets of a markdown text, with the line they are on: `](target)` and `[name]: target`, not
/// inside a fenced block or an inline code span.
fn relative_links(markdown: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut fenced = false;
    for (at, line) in markdown.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut outside = String::new();
        for (index, piece) in line.split('`').enumerate() {
            if index % 2 == 0 {
                outside.push_str(piece);
            }
        }
        let mut targets: Vec<String> = Vec::new();
        let mut rest = outside.as_str();
        while let Some(start) = rest.find("](") {
            rest = &rest[start + 2..];
            let end = rest.find(')').unwrap_or(rest.len());
            if let Some(word) = rest[..end].split_whitespace().next() {
                targets.push(word.trim_matches(['<', '>']).to_string());
            }
        }
        let definition = trimmed.starts_with('[').then(|| trimmed.split_once("]:")).flatten();
        if let Some(word) = definition.and_then(|(_, after)| after.split_whitespace().next()) {
            targets.push(word.trim_matches(['<', '>']).to_string());
        }
        for target in targets {
            let local = !(target.starts_with('#') || target.contains("://") || target.contains(':'));
            if local {
                found.push((at + 1, target));
            }
        }
    }
    found
}

#[test]
fn every_relative_link_of_a_published_document_points_at_a_published_file() {
    let tracked = tracked_files();
    let published: Vec<&String> = tracked.iter().filter(|path| !public::is_left_out(path)).collect();
    let mut broken = Vec::new();
    let mut checked = 0;
    for (document, markdown) in published_documents(&tracked) {
        let folder = document.rsplit_once('/').map_or("", |(folder, _)| folder);
        for (line, target) in relative_links(&markdown) {
            let path = target.split(['#', '?']).next().unwrap_or_default();
            if path.is_empty() {
                continue;
            }
            checked += 1;
            let full = match path.strip_prefix('/') {
                Some(from_root) => normalized(from_root),
                None => normalized(&format!("{folder}/{path}")),
            };
            let folder_prefix = full.as_ref().map(|full| format!("{full}/"));
            let points_at_published = full.as_ref().is_some_and(|full| {
                published.contains(&full)
                    || folder_prefix
                        .as_ref()
                        .is_some_and(|prefix| published.iter().any(|file| file.starts_with(prefix.as_str())))
            });
            if !points_at_published {
                broken.push(format!("{document}:{line}: ({target}) is not a published file"));
            }
        }
    }
    assert!(checked > 50, "only {checked} links were looked at: did the link reader break?");
    assert!(
        broken.is_empty(),
        "links of published documents that point at nothing published:\n{}",
        broken.join("\n")
    );
}

/// Lines that speak about what the program does with a name, not about a document to read. Each entry is a file and
/// words of one line of it; an entry that no line has any more is an error.
const MAY_NAME_A_LEFT_OUT_FILE: [(&str, &str); 6] = [
    ("CHANGELOG.md", "or become `CLAUDE.md`"),
    ("CHANGELOG.ko.md", "`CLAUDE.md` 가 되지도"),
    ("guide/security.md", "so it cannot be called `CLAUDE.md`, `AGENTS.md` or a dot file"),
    ("guide/security.ko.md", "`CLAUDE.md`·`AGENTS.md`·점 파일"),
    ("guide/tools.md", "nothing uploaded can be called `CLAUDE.md`, `AGENTS.md` or a dot file"),
    ("guide/tools.md", "its own `docs/security.md` begins"),
];

/// The decision numbers are four digits and start with 0; people write them shorter too (`decision 97`).
/// Whether the line names a decision by its number: the word `decision` or `결정` with a number right after it
/// (`decision 97`, `decision #0105`, `결정 97`, `「결정 97」`), a four-digit number that starts with 0 right before
/// `결정` (`0105 결정`, `0105번 결정`), `ADR-0105`, or the word with a four-digit number that starts with 0 a few
/// words later (`decision (see 0105)`).
fn names_a_decision_number(line: &str) -> bool {
    let chars: Vec<char> = line.to_lowercase().chars().collect();
    let digits_at = |from: usize| chars[from..].iter().take_while(|letter| letter.is_ascii_digit()).count();
    let word_before = |at: usize| at > 0 && chars[at - 1].is_alphanumeric();
    let starts =
        |at: usize, word: &str| chars[at..].iter().take(word.chars().count()).copied().eq(word.chars());
    for at in 0..chars.len() {
        let after_word = if starts(at, "decision") {
            Some(at + "decision".chars().count())
        } else if starts(at, "결정") {
            Some(at + 2)
        } else {
            None
        };
        if let Some(mut next) = after_word.filter(|_| !word_before(at) || starts(at, "결정")) {
            // Right after the word: spaces, a `#` or a dash, then a number of one to four digits.
            while chars.get(next).is_some_and(|letter| " \t#-".contains(*letter)) {
                next += 1;
            }
            let count = digits_at(next);
            let ends =
                chars.get(next + count).is_none_or(|letter| !letter.is_alphanumeric() || *letter == '번');
            if (1..=4).contains(&count) && ends {
                return true;
            }
            // A few words later: a four-digit number that starts with 0.
            let window = &chars[at..(at + 28).min(chars.len())];
            for place in 0..window.len().saturating_sub(3) {
                let four = window[place..place + 4].iter().all(char::is_ascii_digit);
                let before = place == 0 || !window[place - 1].is_ascii_alphanumeric();
                let after = window.get(place + 4).is_none_or(|letter| !letter.is_ascii_alphanumeric());
                if four && window[place] == '0' && before && after {
                    return true;
                }
            }
        }
        // A number before the word: `0105 결정`, `0105번 결정`.
        if starts(at, "결정") && at > 1 {
            let mut end = at;
            while end > 0 && (chars[end - 1] == ' ' || chars[end - 1] == '번') {
                end -= 1;
            }
            let four =
                end >= 4 && chars[end - 4..end].iter().all(char::is_ascii_digit) && chars[end - 4] == '0';
            if four && (end == 4 || !chars[end - 5].is_alphanumeric()) {
                return true;
            }
        }
        // `ADR-0105`, `adr 105`.
        if starts(at, "adr") && !word_before(at) {
            let mut next = at + 3;
            while chars.get(next).is_some_and(|letter| " -_#".contains(*letter)) {
                next += 1;
            }
            if (1..=4).contains(&digits_at(next)) {
                return true;
            }
        }
    }
    false
}

/// The file names that only the maintainers read and that no published file has the name of.
const INTERNAL_DOCUMENT_NAMES: [&str; 8] = [
    "standards.md",
    "findings.md",
    "engineering-notes.md",
    "business-rules.md",
    "contracts.md",
    "architecture.md",
    "operations.md",
    "status.md",
];

/// Whether `name` is in `line` as a whole name: not the end or the start of a longer one.
fn has_name(line: &str, name: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.match_indices(name).any(|(at, _)| {
        let before = lower[..at].chars().next_back();
        let after = lower[at + name.len()..].chars().next();
        !before.is_some_and(|letter| letter.is_ascii_alphanumeric() || "-_.".contains(letter))
            && !after.is_some_and(|letter| letter.is_ascii_alphanumeric() || letter == '_' || letter == '-')
    })
}

/// Whether the line has a path in `docs/` of this repository: at the start of a word, after `./` or `../`, or as the
/// path of a link to a file of this repository on GitHub (`…/blob/main/docs/…`, `…/tree/main/docs/…`).
fn names_a_path_in_docs(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    for at in 0..chars.len() {
        if !chars[at..].iter().take(5).copied().eq("docs/".chars()) {
            continue;
        }
        // Back over `./` and `../` (any number of them).
        let mut start = at;
        while start >= 2 && chars[start - 2] == '.' && chars[start - 1] == '/' {
            start -= 2;
            if start >= 1 && chars[start - 1] == '.' {
                start -= 1;
            }
        }
        let at_a_word_start =
            start == 0 || !(chars[start - 1].is_alphanumeric() || "/._-~".contains(chars[start - 1]));
        if at_a_word_start {
            return true;
        }
    }
    // A link into the repository: `/blob/<ref>/docs/`, `/tree/<ref>/docs/` or `/raw/<ref>/docs/`.
    ["/blob/", "/tree/", "/raw/"].iter().any(|kind| {
        line.match_indices(kind).any(|(at, _)| {
            let rest = &line[at + kind.len()..];
            rest.split_once('/').is_some_and(|(_, path)| path.starts_with("docs/"))
        })
    })
}

/// What on a line names an internal document: a path in `docs/`, a file name that only the maintainers read, or a
/// decision by number. A link target (`](…)`) is not looked at: the link test does that.
fn names_an_internal_document(line: &str) -> Option<&'static str> {
    let mut without_targets = String::new();
    let mut rest = line;
    while let Some(start) = rest.find("](") {
        without_targets.push_str(&rest[..start + 2]);
        rest = &rest[start + 2..];
        rest = rest.find(')').map_or("", |end| &rest[end..]);
    }
    without_targets.push_str(rest);
    let line = without_targets.as_str();
    for name in ["CLAUDE.md", "AGENTS.md", "RELEASING.md"] {
        if line.contains(name) {
            return Some("a file name only the maintainers read");
        }
    }
    if INTERNAL_DOCUMENT_NAMES.iter().any(|name| has_name(line, name)) {
        return Some("a file name only the maintainers read");
    }
    if names_a_path_in_docs(line) {
        return Some("a path in docs/");
    }
    names_a_decision_number(line).then_some("a decision by its number")
}

/// The ways to name an internal document that the test below looks for, as lines, and lines that are not one.
#[test]
fn the_finder_of_internal_documents_sees_every_way_of_naming_one() {
    let names = [
        "read docs/standards.md first",
        "read ./docs/standards.md first",
        "read ../docs/security.md first",
        "read ../../docs/x first",
        "<a href=\"docs/security.md\">the rules</a>",
        "<a href=\"../docs/security.md\">the rules</a>",
        "see https://github.com/someone/tenawa/blob/main/docs/security.md",
        "see https://github.com/someone/tenawa/tree/main/docs/",
        "see (docs/security.md)",
        "the rules are in standards.md",
        "the rules are in `findings.md`",
        "see engineering-notes.md, business-rules.md",
        "the contracts.md says",
        "the architecture.md says",
        "operations.md and status.md",
        "the notes of CLAUDE.md",
        "decision 0105",
        "decision 97",
        "Decision #97",
        "see the decision (0105)",
        "결정 97 에 적었습니다",
        "「결정 97」",
        "결정 0105",
        "0105 결정",
        "0105번 결정",
        "ADR-0105",
        "adr 97",
    ];
    for line in names {
        assert!(names_an_internal_document(line).is_some(), "not seen: {line}");
    }
    let does_not = [
        "the guide at guide/security.md",
        "see https://example.com/docs/page and https://docs.rs/serde",
        "the documents of the app are at /usr/share/docs/ here",
        "guide/docs/page.md",
        "the status of a session",
        "a state of the art, the contract of a call, the architecture of the program",
        "the standards of the field, a findings list",
        "the decision is yours",
        "the decision to wait 3 seconds",
        "after 3 decisions it stops",
        "결정하는 쪽에도 알립니다",
        "결정 3초 뒤에",
        "2026 결정",
        "adrift",
        "[the rules](docs/security.md)",
    ];
    for line in does_not {
        assert!(names_an_internal_document(line).is_none(), "seen where it must not: {line}");
    }
}

#[test]
fn no_published_file_names_an_internal_document_or_a_decision_number_as_something_to_read() {
    let tracked = tracked_files();
    let mut texts = published_documents(&tracked);
    // The files that are not markdown but are read by people: the issue form's own settings, the release workflow
    // and the two scripts that print to people. (The markdown ones, issue forms included, are in the list above.)
    for path in [
        ".github/ISSUE_TEMPLATE/config.yml",
        ".github/workflows/release.yml",
        "dist/install.sh",
        "dist/npm/assemble.js",
    ] {
        assert!(tracked.iter().any(|tracked| tracked == path), "{path} is not tracked: update the list");
        texts.push((path.to_string(), fs::read_to_string(root().join(path)).unwrap()));
    }
    for path in tracked.iter().filter(|path| path.starts_with(".github/ISSUE_TEMPLATE/")) {
        assert!(
            texts.iter().any(|(scanned, _)| scanned == path),
            "{path} is an issue form that no test reads: add it to the list"
        );
    }
    let mut used = [false; MAY_NAME_A_LEFT_OUT_FILE.len()];
    let mut named = Vec::new();
    for (file, body) in &texts {
        for (at, line) in body.lines().enumerate() {
            let Some(what) = names_an_internal_document(line) else { continue };
            let allowed = MAY_NAME_A_LEFT_OUT_FILE
                .iter()
                .position(|(name, words)| name == file && line.contains(words));
            match allowed {
                Some(index) => used[index] = true,
                None => named.push(format!(
                    "{file}:{}: {what}: {}",
                    at + 1,
                    line.trim().chars().take(100).collect::<String>()
                )),
            }
        }
    }
    assert!(
        named.is_empty(),
        "published files that name what the public tree leaves out:\n{}",
        named.join("\n")
    );
    for (index, (file, words)) in MAY_NAME_A_LEFT_OUT_FILE.iter().enumerate() {
        assert!(
            used[index],
            "the allowed line of {file} ({words}) is not there any more: take it out of the list"
        );
    }
}

#[test]
fn every_markdown_file_and_every_top_level_entry_is_named_as_published_or_left_out() {
    let tracked = tracked_files();
    let problems = public::unnamed_in(&tracked);
    assert!(
        problems.is_empty(),
        "choose a side for each (a new document is not published until `xtask/src/public.rs` names it):\n{}",
        problems.join("\n")
    );
    // The lists do not name what is not there to name: a published markdown file of the list that git does not
    // track would be a rename that left the list behind.
    for path in public::PUBLISHED_MARKDOWN {
        assert!(
            tracked.iter().any(|tracked| tracked == path),
            "{path} is named as published but not tracked"
        );
    }
}

/// The Windows job runs the tests of the service without a window (decision 0119) and counts them by name: every
/// test of the stop request and of the waits that runs on Windows, and every test of the real program. Each of the
/// last says one fixed line after its assertions held, which the job collects, shows and demands. A test added to
/// one of the three files without the job following fails here.
#[test]
fn the_windows_job_runs_counts_and_demands_the_tests_of_the_service_without_a_window() {
    let (_, windows) = check_jobs();
    let list_of = |marker: &str| {
        let from = windows.find(marker).unwrap_or_else(|| panic!("the job has no `{marker}`"));
        windows[from..from + windows[from..].find("\n          )").unwrap()].to_string()
    };
    for step in [
        "cargo test --no-fail-fast -p tenawa --lib -- service_body::stop_request cli::background_wait 2>&1 | Tee-Object -FilePath $log -Append",
        "cargo test --no-fail-fast -p tenawa --test windows_detached -- --test-threads=1 --show-output 2>&1 | Tee-Object -FilePath $log -Append",
    ] {
        assert!(windows.contains(step), "no step of the Windows job runs `{step}`");
    }
    let names = list_of("$names = @(");
    let read = |file: &str| fs::read_to_string(root().join(file)).unwrap();

    // The tests of the two modules: the ones for Unix only never run there and are not named.
    for file in
        ["crates/tenawa/src/service_body_stop_tests.rs", "crates/tenawa/src/cli/background_wait_tests.rs"]
    {
        let text = read(file);
        let tests = test_functions(&text);
        assert!(!tests.is_empty(), "no test was found in {file}");
        for (name, _) in tests {
            let at = text.find(&format!("fn {name}(")).unwrap();
            let unix_only = text[..at]
                .lines()
                .rev()
                .map(str::trim)
                .skip_while(|line| line.is_empty() || *line == "async")
                .take_while(|line| line.starts_with("#[") || line.starts_with("//"))
                .any(|line| line == "#[cfg(unix)]");
            assert_eq!(
                names.contains(&format!("'{name}'")),
                !unix_only,
                "`{name}` of {file}: the job names the tests that run on Windows, and those"
            );
        }
    }

    // The tests of the real program, with the line each one says.
    let said: [(&str, &str); 8] = [
        (
            "the_pipes_of_the_caller_come_to_their_end_while_the_detached_service_lives",
            "DETACHED-PIPES=ended service=alive",
        ),
        ("the_detached_service_does_not_share_the_console_of_its_starter", "DETACHED-CONSOLE=own"),
        ("the_log_of_a_detached_service_is_the_accounts_alone", "DETACHED-LOG=account-and-system protected"),
        (
            "a_second_start_leaves_the_service_that_runs_and_stop_ends_it",
            "DETACHED-STOP=ended second-stop=nothing",
        ),
        ("stop_where_nothing_ever_ran_ends_well_and_makes_nothing", "STOP-NOTHING=ok nothing-made"),
        (
            "a_service_that_runs_in_a_window_is_not_stopped_by_the_stop_request",
            "STOP-WINDOW=refused service=alive",
        ),
        ("a_service_that_does_not_start_is_said_with_what_it_said", "DETACH-FAILED=said"),
        ("detach_at_a_high_integrity_level_is_refused_and_makes_nothing", "DETACH-HIGH=refused nothing-made"),
    ];
    let detach_names = list_of("$detachNames = @(");
    let demanded_from = windows.find("$demanded = @{").expect("the table of the demanded lines");
    let demanded =
        &windows[demanded_from..demanded_from + windows[demanded_from..].find("\n          }").unwrap()];
    assert!(
        windows.contains(" + @($startNames) + @($detachNames)\n"),
        "the names of the service without a window are not among the ones whose lines are looked for"
    );
    let words: Vec<&str> = said.iter().map(|(_, line)| line.split('=').next().unwrap()).collect();
    let collected = format!("if ($line -match '^({})=') {{", words.join("|"));
    assert!(windows.contains(&collected), "the job does not collect the lines: `{collected}`");
    let text = read("crates/tenawa/tests/windows_detached.rs");
    let tests = test_functions(&text);
    assert_eq!(
        tests.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
        said.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "the tests of windows_detached.rs are not the eight that the job names, in that order"
    );
    for ((name, line), (_, body)) in said.iter().zip(&tests) {
        assert!(names.contains(&format!("'{name}'")), "the job does not count `{name}`");
        assert!(
            detach_names.contains(&format!("'{name}'")),
            "the job does not look for the line of `{name}`"
        );
        // A test that uses the rig says `RIG=built` first; the one of the high level does not use it.
        let rig = body.contains("rig_must_be_built()") || body.contains("start_piped()");
        let lines = if rig { format!("'RIG=built', '{line}'") } else { format!("'{line}'") };
        assert!(
            demanded.contains(&format!("'{name}' = @({lines})")),
            "the job does not demand {lines} of `{name}`"
        );
        let printed = format!("println!(\"{line}\")");
        assert_eq!(body.matches(&printed).count(), 1, "`{name}` does not say `{line}` exactly once");
        assert!(
            body.rfind("assert").is_none_or(|last| last < body.find(&printed).unwrap()),
            "`{name}` asserts after it said its line"
        );
    }
}
