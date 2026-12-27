#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The real boundary, against stand-in programs in a scratch folder and a
//! listener on this computer. Nothing here reaches the network.

mod support;

use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use support::Scratch;
use tenawa_setup::boundary::{Source, file_url, is_program, source_of};
use tenawa_setup::{Boundary, Call, FetchError, RunError, System, find_program};

fn call(program: &Path, args: &[&str], env: &[(&str, &str)], limit: Duration) -> Call {
    Call {
        program: program.to_path_buf(),
        args: args.iter().map(|word| (*word).to_string()).collect(),
        env: env.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect(),
        limit,
        dir: None,
        own_group: false,
    }
}

#[test]
fn a_program_is_found_only_in_the_folders_of_the_path_it_is_given() {
    let scratch = Scratch::new();
    let stand_in = scratch.stand_in("launchctl");
    let path = scratch.bin().display().to_string();
    assert_eq!(find_program(&path, "launchctl"), Some(stand_in.clone()));
    // A program this computer really has is not found: its folder is not on the path given.
    assert!(Path::new("/bin/ls").is_file(), "the test needs a program that really exists");
    assert_eq!(find_program(&path, "ls"), None);
    assert_eq!(find_program("", "ls"), None);
    // The first folder that holds it wins; folders that are not full paths are skipped.
    let other = scratch.root().join("other");
    support::write_program(&other.join("launchctl"), "#!/bin/sh\n");
    assert_eq!(
        find_program(&format!("{}:{path}", other.display()), "launchctl"),
        Some(other.join("launchctl"))
    );
    // (`other`, named the way it is reached from the folder the test runs in.)
    let cwd = std::env::current_dir().unwrap();
    let up: String = cwd.components().skip(1).map(|_| "../").collect();
    let relative = format!("{up}{}", other.strip_prefix("/").unwrap().display());
    assert!(Path::new(&relative).join("launchctl").is_file(), "{relative}");
    assert_eq!(find_program(&format!("{relative}:.::{path}"), "launchctl"), Some(stand_in));
    // A file that may not be run is not a program, and a name is a name, not a path.
    std::fs::write(scratch.bin().join("notes"), "text").unwrap();
    assert!(!is_program(&scratch.bin().join("notes")));
    assert_eq!(find_program(&path, "notes"), None);
    assert_eq!(find_program(&path, "/bin/ls"), None);
    assert_eq!(find_program(&path, "../bin/launchctl"), None);
    assert_eq!(find_program(&path, ""), None);
}

#[test]
fn a_program_runs_with_exactly_the_environment_of_its_call() {
    let scratch = Scratch::new();
    let program = scratch.script("show", "echo \"args:$*\"\n/usr/bin/env\necho problem >&2\nexit 3\n");
    let env = [("HOME", "/scratch/home"), ("ONLY", "this")];
    let ran = System.run(&call(&program, &["one", "two words"], &env, Duration::from_secs(20))).unwrap();
    assert_eq!(ran.code, Some(3));
    assert!(!ran.ok());
    assert!(ran.stdout.starts_with("args:one two words\n"), "{}", ran.stdout);
    assert_eq!(ran.stderr, "problem\n");
    assert_eq!(ran.said(), "problem");
    // What the shell sets for itself aside, the program saw the two variables and nothing else.
    let seen: BTreeMap<&str, &str> = ran
        .stdout
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| !matches!(*key, "PWD" | "SHLVL" | "_" | "OLDPWD"))
        .collect();
    assert_eq!(seen, BTreeMap::from([("HOME", "/scratch/home"), ("ONLY", "this")]));
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some(), "the test itself has more than that");
}

#[test]
fn a_program_that_does_not_finish_is_ended_at_its_time_limit() {
    let scratch = Scratch::new();
    let program = scratch.script(
        "waits",
        "echo 'Funnel is not enabled.' >&2\necho >&2\necho '  To enable, visit: https://x.example/f' >&2\nexec /bin/sleep 20\n",
    );
    let started = Instant::now();
    let ended = System.run(&call(&program, &[], &[], Duration::from_secs(1)));
    assert!(started.elapsed() < Duration::from_secs(20), "it was waited for: {:?}", started.elapsed());
    match ended {
        Err(RunError::TimedOut { program: which, said, .. }) => {
            assert_eq!(which, program);
            // Not only its first line: what it waits for is often said further down.
            assert_eq!(said.as_deref(), Some("Funnel is not enabled. To enable, visit: https://x.example/f"));
        }
        other => panic!("expected a time-out, got {other:?}"),
    }
}

/// Whether the process `pid` is gone, waiting up to `limit` for it (an
/// ended process is gone once it has been reaped).
fn gone_within(pid: Pid, limit: Duration) -> bool {
    let started = Instant::now();
    while test_kill_process(pid).is_ok() {
        if started.elapsed() >= limit {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

#[test]
fn a_program_of_a_group_of_its_own_is_ended_together_with_what_it_started() {
    let scratch = Scratch::new();
    let helper = scratch.root().join("helper.pid");
    let program = scratch.script(
        "starts-a-helper",
        &format!("/bin/sleep 30 &\necho $! > '{}'\nexec /bin/sleep 30\n", helper.display()),
    );
    let helper_pid = || {
        let pid = std::fs::read_to_string(&helper).unwrap().trim().parse().unwrap();
        Pid::from_raw(pid).unwrap()
    };
    let mut apart = call(&program, &[], &[], Duration::from_secs(1));
    apart.own_group = true;
    let ended = System.run(&apart);
    assert!(matches!(ended, Err(RunError::TimedOut { .. })), "{ended:?}");
    assert!(gone_within(helper_pid(), Duration::from_secs(10)), "what it started is still running");

    // Not as a group of its own: only the program itself is ended, and what it started runs on.
    std::fs::remove_file(&helper).unwrap();
    let ended = System.run(&call(&program, &[], &[], Duration::from_secs(1)));
    assert!(matches!(ended, Err(RunError::TimedOut { .. })), "{ended:?}");
    let left = helper_pid();
    let ran_on = !gone_within(left, Duration::from_millis(500));
    let _ = kill_process(left, Signal::KILL);
    assert!(ran_on, "without a group of its own, what it started outlives it");
}

#[test]
fn a_program_runs_in_the_folder_of_its_call() {
    let scratch = Scratch::new();
    let program = scratch.script("where", "/bin/pwd\n");
    let mut there = call(&program, &[], &[], Duration::from_secs(20));
    there.dir = Some(scratch.home());
    assert_eq!(System.run(&there).unwrap().stdout, format!("{}\n", scratch.home().display()));
}

#[test]
fn a_program_that_is_not_there_is_an_error_and_not_a_panic() {
    let scratch = Scratch::new();
    let missing = scratch.bin().join("missing");
    let ended = System.run(&call(&missing, &[], &[], Duration::from_secs(5)));
    assert!(matches!(&ended, Err(RunError::Start { program, .. }) if *program == missing), "{ended:?}");
}

#[test]
fn only_encrypted_local_and_file_addresses_are_fetched() {
    for fetched in
        ["https://releases.example/core/install.sh", "http://127.0.0.1:9/x", "http://localhost:9/x"]
    {
        assert_eq!(source_of(fetched), Ok(Source::Web(fetched.to_string())), "{fetched}");
    }
    assert_eq!(source_of("file:///tmp/a%20b/x"), Ok(Source::File("/tmp/a b/x".into())));
    // Over the network, only an encrypted address.
    for plain in
        ["http://releases.example/core/install.sh", "http://192.168.0.7/x", "http://127.0.0.1.example/x"]
    {
        assert_eq!(source_of(plain), Err(FetchError::NotEncrypted), "{plain}");
        assert_eq!(System.fetch(plain, 100), Err(FetchError::NotEncrypted), "{plain}");
    }
    for other in [
        "ftp://releases.example/x",
        "releases.example/x",
        "",
        "file://host/x",
        "file://relative",
        "file:///a%zz",
    ] {
        assert_eq!(source_of(other), Err(FetchError::BadAddress), "{other}");
    }
}

#[test]
fn a_file_address_gives_the_files_bytes_within_the_bound() {
    let scratch = Scratch::new();
    let folder = scratch.root().join("with space & more");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("build.tar.gz");
    std::fs::write(&file, b"\x00\x01binary\xff").unwrap();
    let url = file_url(&file);
    assert!(
        url.starts_with("file:///") && !url.contains(' ') && url.contains("%20") && url.contains("%26"),
        "{url}"
    );
    assert_eq!(System.fetch(&url, 100).unwrap(), b"\x00\x01binary\xff");
    assert_eq!(System.fetch(&url, 5), Err(FetchError::TooLarge(5)));
    assert!(matches!(System.fetch(&file_url(&folder.join("missing")), 100), Err(FetchError::Failed(_))));
}

/// A listener on this computer that answers every request with `answer`
/// and counts the requests.
fn serve(answer: impl Fn(&str) -> String + Send + 'static) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            counted.fetch_add(1, Ordering::SeqCst);
            let mut request = Vec::new();
            let mut piece = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut piece) {
                    Ok(count) if count > 0 => request.extend_from_slice(&piece[..count]),
                    _ => break,
                }
            }
            let request = String::from_utf8_lossy(&request).into_owned();
            let path = request.split_whitespace().nth(1).unwrap_or_default().to_string();
            let _ = stream.write_all(answer(&path).as_bytes());
        }
    });
    (port, hits)
}

fn ok(body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

#[test]
fn an_address_on_this_computer_is_fetched_over_http() {
    let (port, hits) = serve(|path| match path {
        "/core/install.sh" => ok("#!/bin/sh\necho installer\n"),
        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
    });
    let base = format!("http://127.0.0.1:{port}");
    assert_eq!(
        System.fetch(&format!("{base}/core/install.sh"), 1000).unwrap(),
        b"#!/bin/sh\necho installer\n"
    );
    assert_eq!(System.fetch(&format!("{base}/core/install.sh"), 5), Err(FetchError::TooLarge(5)));
    let missing = System.fetch(&format!("{base}/core/nothing"), 1000);
    assert!(matches!(&missing, Err(FetchError::Failed(why)) if why.contains("404")), "{missing:?}");
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}

#[test]
fn a_redirect_to_an_address_that_would_not_be_fetched_is_not_followed() {
    // The second listener stands for "somewhere else": it is reached as
    // 0.0.0.0, which is not one of the names of this computer itself.
    let (elsewhere, elsewhere_hits) = serve(|_| ok("from elsewhere"));
    let (port, _) = serve(move |path| match path {
        "/moved-here" => {
            "HTTP/1.1 302 Found\r\nLocation: /here\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_string()
        }
        "/here" => ok("from here"),
        _ => format!(
            "HTTP/1.1 302 Found\r\nLocation: http://0.0.0.0:{elsewhere}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    });
    // A redirect that stays on this computer is followed.
    assert_eq!(System.fetch(&format!("http://127.0.0.1:{port}/moved-here"), 100).unwrap(), b"from here");
    let refused = System.fetch(&format!("http://127.0.0.1:{port}/moved-away"), 100);
    assert!(matches!(&refused, Err(FetchError::Failed(why)) if why.contains("redirect")), "{refused:?}");
    assert_eq!(elsewhere_hits.load(Ordering::SeqCst), 0, "the other address was asked");
}

/// The code of a source text that ships: no comment lines, no test module.
///
/// A test module is a `#[cfg(test)]` at the start of a line, any further
/// attribute lines, and `mod <name>`: it is left out alone, up to the end of
/// its line when it ends there, or to the `}` at the start of a line that ends its body, and what follows it
/// is looked at. Any other `#[cfg(test)]` item is kept like the rest.
fn shipped_lines(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim_start().starts_with("//")).collect();
    let mut shipped = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if lines[at].starts_with("#[cfg(test)]") {
            let mut item = at + 1;
            while lines.get(item).is_some_and(|line| line.starts_with("#[")) {
                item += 1;
            }
            if let Some(module) = lines.get(item).filter(|line| line.starts_with("mod ")) {
                at = item + 1;
                if !module.trim_end().ends_with([';', '}']) {
                    while at < lines.len() && lines[at] != "}" {
                        at += 1;
                    }
                    at += 1;
                }
                continue;
            }
        }
        shipped.push(lines[at].to_string());
        at += 1;
    }
    shipped
}

/// The code of a source file that ships.
fn shipped_code(file: &Path) -> Vec<String> {
    shipped_lines(&std::fs::read_to_string(file).unwrap())
}

/// Every source file under `folder`, but for those that hold only tests
/// (`tests.rs`, and what is in a folder `tests`).
fn source_files(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap();
        if path.is_dir() {
            if name != "tests" {
                source_files(&path, files);
            }
        } else if name != "tests.rs" && path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

#[test]
fn the_look_leaves_out_the_test_module_and_nothing_that_ships() {
    let text = "\
fn before() {}
#[cfg(test)]
impl Before {}
fn after_a_test_item() {}
#[cfg(test)]
mod support;
fn after_a_declared_test_module() {}
#[cfg(test)]
#[cfg(unix)]
mod tests {
    fn only_a_test() {}
}
fn after_a_test_module() {}
";
    assert_eq!(
        shipped_lines(text),
        [
            "fn before() {}",
            "#[cfg(test)]",
            "impl Before {}",
            "fn after_a_test_item() {}",
            "fn after_a_declared_test_module() {}",
            "fn after_a_test_module() {}",
        ]
    );
}

#[test]
fn no_program_is_named_by_a_path_written_into_the_code() {
    // Everything that prepares or removes: this crate, and the commands that call it.
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let commands = here.parent().unwrap().join("tenawa").join("src").join("cli");
    let mut files = Vec::new();
    source_files(&here.join("src"), &mut files);
    for name in ["setup", "uninstall", "address", "capture", "here"] {
        files.push(commands.join(format!("{name}.rs")));
        // Its child modules, if it has any.
        let folder = commands.join(name);
        if folder.is_dir() {
            source_files(&folder, &mut files);
        }
    }
    assert!(files.len() >= 21, "{files:?}");
    let mut starts = Vec::new();
    for file in &files {
        for line in shipped_code(file) {
            // A text that begins like a full path (`"/bin/...`, `"/usr/...`, `"/Library/...`).
            let fixed = line
                .match_indices("\"/")
                .any(|(at, _)| line[at + 2..].chars().next().is_some_and(|next| next.is_ascii_alphabetic()));
            assert!(!fixed, "a path is written into the code of {}: {line}", file.display());
            if line.contains("Command::new(") {
                starts.push((
                    file.file_name().unwrap().to_string_lossy().into_owned(),
                    line.trim().to_string(),
                ));
            }
        }
    }
    // One place starts programs, and it starts the program of the call it was given.
    assert_eq!(
        starts,
        [("boundary.rs".to_string(), "let mut command = Command::new(&call.program);".to_string())]
    );
}
