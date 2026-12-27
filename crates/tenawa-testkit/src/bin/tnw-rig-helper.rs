//! The helper programs of the rig that keeps a child running (phase S1-가 of the tenth plan). One program
//! with a word for each, built for every platform and run only on Windows; it is not the product.
//!
//! - `facts`: say what the token of this process is like (the `RIG-FACTS` line) and end.
//! - `sleep`: wait for ten minutes (a process that only has to be there).
//! - `tree <folder>`: start a `sleep` and write its process id in `<folder>/grandchild.pid`, then end
//!   at once: a child that dies and leaves a grandchild behind, for the test of the job.
//! - `tree-facts`: say its own token, start a `facts` with plain `std::process::Command`, and say what the
//!   grandchild said (`GRANDCHILD-FACTS <line>`).
//! - `stand-in`: a stand-in for a service: wait, and when a console break reaches it say `STAND-IN=break-seen`
//!   and end with the code [`STAND_IN_EXIT`]; ended by nothing for two minutes, end with [`STAND_IN_LATE`].
//! - `server start`: the stand-in for the engine program `herdr-core.exe server start` of a test that
//!   looks at what reaches the engine program: it writes the NAMES of its environment variables, never a
//!   value, into the file that the variable [`rig::ENV_NAMES_FILE`] names, says nothing and ends with 0. It
//!   starts no engine and nothing else, and does nothing at all when the variable is not set.
//! - `start <program> [word...]`: run a program with a pipe on each of its outputs, as a shell does that pipes
//!   them, and say its exit code, whether the pipes came to their end after it, what came through them, and
//!   which processes are attached to the console: what a test of `tenawa serve --detach` needs to see that the
//!   service it leaves behind holds no pipe of the caller and shares no console with it.
//! - `break <pid>`: attach to the console of the process `pid`, ignore control events itself, and send a
//!   console break to the process group `pid` (the one that process leads). It does nothing unless the rig of
//!   a test in this very scratch folder started it (`tenawa_testkit::rig::require_parent`), because it sends a
//!   signal to whatever it is told to; it is started without a console of its own, so that the console of the
//!   test is never touched.
//! - `args <file> [word...]`: write the words it was given (and its own path, and whether
//!   `NoDefaultCurrentDirectoryInExePath` is set) into `<file>`, one per line in hexadecimal, and end.
//! - `osc-status <stop-file>`: turn on the console's processing of escape sequences, write the status signal
//!   `OSC 7501` with `state=working` and the word `TNWSENT`, and wait for the stop file (two minutes at most).
//! - `spawn <file>`: start a `linger` child, write this process id and the child's into `<file>`, and wait for
//!   `<file>.stop` (two minutes at most).
//! - `linger <stop-file>`: wait for the stop file (two minutes at most).
//! - `vars <name>...`: say what the process got under each of these names (`VAR <name>=<value>`), so that a test
//!   can see the environment its programs will have before it starts one.
//! - **Named `reg.exe`** (a copy): a stand-in for Windows' `reg.exe` for the test of `tenawa setup`: it keeps
//!   one value, `tenawa`, in a file beside itself (`value.txt`), answers `query`, `add` and `delete` the way the
//!   real one was seen to answer (a search with `/t` fails here), lists a value of another program with
//!   [`rig::OTHER_PROGRAMS_DATA`] as its data, and writes the verb of each call into `calls.txt`. It touches
//!   no registry.
//! - **Named `herdr-core.exe`** (a copy), with `--version`: say the line the engine says and end.
//! - `<something>.js`: the stand-in for a script that an interpreter runs: wait for `<something>.js.stop` (two
//!   minutes at most).
//!
//! `args`, `osc-status`, `spawn`, `linger` and the script word are for the fact tests of the engine
//! (`tenawa-engine/tests/windows_facts.rs`, decision 0115), which copy this program into their space under names
//! of their own. They write only the files they are told to and end by themselves.

use std::process::ExitCode;

#[cfg(windows)]
fn main() -> ExitCode {
    windows::main()
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "tnw-rig-helper: only on Windows");
    ExitCode::from(2)
}

#[cfg(windows)]
mod windows {
    use std::io::Write;
    use std::os::windows::io::AsRawSocket;
    use std::path::PathBuf;
    use std::process::{Command, ExitCode, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use tenawa_testkit::rig::{self, STAND_IN_EXIT, STAND_IN_LATE};
    use windows_sys::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOCKET, SOL_SOCKET, setsockopt};
    use windows_sys::Win32::System::Console::{
        AttachConsole, CTRL_BREAK_EVENT, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        FreeConsole, GenerateConsoleCtrlEvent, GetConsoleMode, GetConsoleProcessList, GetStdHandle,
        STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetConsoleMode,
    };

    /// The name the rig writes in its marker for the `break` word.
    pub const BREAK_TEST: &str = "tnw-rig-helper-break";
    /// The variable that names the file the sender of the break writes its report in (a file of the scratch
    /// folder of the test, checked like the folders of a child): attaching to another console may take the
    /// standard handles of this process away, so what it did is not told on them alone.
    pub const BREAK_REPORT: &str = "TNW_RIG_BREAK_REPORT";
    static BREAK_SEEN: AtomicBool = AtomicBool::new(false);

    fn say(text: &str) {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
    }

    /// Say `text` on the standard output and, when the report file is known, in it (one line, added at the end,
    /// closed at once).
    fn say_in(report: Option<&std::path::Path>, text: &str) {
        say(text);
        if let Some(file) = report
            && let Ok(mut open) = std::fs::OpenOptions::new().create(true).append(true).open(file)
        {
            let _ = writeln!(open, "{text}");
        }
    }

    /// What the file that this program is was called, in lower case, without its ending.
    fn own_name() -> Option<String> {
        Some(std::env::current_exe().ok()?.file_stem()?.to_string_lossy().to_lowercase())
    }

    /// The stand-in for `reg.exe`: see the head of this file.
    fn reg(args: &[String]) -> ExitCode {
        let folder = match std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)) {
            Some(folder) => folder,
            None => return ExitCode::from(1),
        };
        let file = folder.join("value.txt");
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let Some(verb) = words.first().copied() else { return ExitCode::from(1) };
        if let Ok(mut calls) =
            std::fs::OpenOptions::new().create(true).append(true).open(folder.join("calls.txt"))
        {
            let _ = writeln!(calls, "{}", words.join(" "));
        }
        let value = std::fs::read_to_string(&file).ok();
        let line = |name: &str, data: &str| format!("    {name}    REG_SZ    {data}");
        let done = |ok: bool| if ok { ExitCode::SUCCESS } else { ExitCode::from(1) };
        match (verb, words.len()) {
            ("query", 2) => {
                say(&line("other", rig::OTHER_PROGRAMS_DATA));
                if let Some(data) = &value {
                    say(&line("tenawa", data));
                }
                done(true)
            }
            ("query", _) if words.contains(&"/t") => done(false),
            ("query", 7) if words[2] == "/f" && words[4..] == ["/d", "/e", "/c"] => match &value {
                Some(data) if data == words[3] => {
                    say(&line("tenawa", data));
                    done(true)
                }
                _ => done(false),
            },
            ("add", 7) if words[2..4] == ["/v", "tenawa"] && words[4] == "/d" && words[6] == "/f" => {
                done(std::fs::write(&file, words[5]).is_ok())
            }
            ("delete", 5) if words[2..] == ["/v", "tenawa", "/f"] => {
                done(std::fs::remove_file(&file).is_ok())
            }
            _ => done(false),
        }
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match own_name().as_deref() {
            Some("reg") => return reg(&args),
            Some("herdr-core") if args == ["--version"] => {
                say("hc 0.1.21");
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
        match args.first().map(String::as_str) {
            Some("facts") => {
                rig::lowered::print_own_facts();
                ExitCode::SUCCESS
            }
            Some("vars") => {
                for name in args.get(1..).unwrap_or_default() {
                    say(&format!("VAR {name}={}", std::env::var(name).unwrap_or_default()));
                }
                ExitCode::SUCCESS
            }
            Some("sleep") => {
                std::thread::sleep(Duration::from_secs(600));
                ExitCode::SUCCESS
            }
            Some("tree") => tree(args.get(1)),
            Some("tree-facts") => tree_facts(),
            Some("stand-in") => stand_in(),
            Some("break") => send_break(args.get(1)),
            Some("start") => start_and_watch(args.get(1), args.get(2..).unwrap_or_default()),
            Some("server") if args.get(1).map(String::as_str) == Some("start") => write_environment_names(),
            Some("args") => write_words(args.get(1), args.get(2..).unwrap_or_default()),
            Some("ask") => ask(args.get(1), args.get(2..).unwrap_or_default()),
            Some("osc-status") => osc_status(args.get(1)),
            Some("agent") => reporting_agent(args.get(1), args.get(2), args.get(3)),
            Some("hold") => hold(args.get(1), args.get(2)),
            Some("claim") => claim(args.get(1), args.get(2)),
            Some("bind") => try_to_bind(args.get(1), args.get(2)),
            Some("spawn") => spawn_and_linger(args.get(1)),
            Some("linger") => args.get(1).map_or(ExitCode::from(2), |stop| linger(stop)),
            Some(script) if script.ends_with(".js") => linger(&format!("{script}.stop")),
            other => {
                say(&format!("tnw-rig-helper: unknown word {other:?}"));
                ExitCode::from(2)
            }
        }
    }

    /// How long the program of `start` may run, and how long its two pipes may stay open after it ended.
    const STARTED_LIMIT: Duration = Duration::from_secs(90);
    const PIPE_END_LIMIT: Duration = Duration::from_secs(15);

    /// `start <program> [word...]`: run the program as a shell that pipes its output does (nothing on its
    /// standard input, a pipe on each of its outputs) and say what a shell would meet: its exit code
    /// (`START-EXIT=`), whether each pipe came to its end once the program had ended (`START-OUT-END=`,
    /// `START-ERR-END=`: `seen` or `not-seen`, which is what a pipe gives that something else still holds
    /// open), what came through a pipe that ended (lines after `START-OUT| ` and `START-ERR| `), and the
    /// processes that are attached to the console of this program (`START-CONSOLE=`, their numbers), which
    /// the started program shares and which something it left behind is in only when it took no console of
    /// its own.
    fn start_and_watch(program: Option<&String>, words: &[String]) -> ExitCode {
        let Some(program) = program else {
            return ExitCode::from(2);
        };
        let child = Command::new(program)
            .args(words)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let Ok(mut child) = child else {
            return ExitCode::from(3);
        };
        let out = child.stdout.take().map(read_to_the_end);
        let err = child.stderr.take().map(read_to_the_end);
        let began = Instant::now();
        let ended = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) if began.elapsed() < STARTED_LIMIT => std::thread::sleep(Duration::from_millis(50)),
                _ => break None,
            }
        };
        say(&format!("START-EXIT={}", ended.map_or_else(|| "none".to_string(), |code| code.to_string())));
        for (name, pipe) in [("OUT", out), ("ERR", err)] {
            match pipe.and_then(|pipe| pipe.recv_timeout(PIPE_END_LIMIT).ok()) {
                Some(text) => {
                    say(&format!("START-{name}-END=seen"));
                    for line in text.lines() {
                        say(&format!("START-{name}| {line}"));
                    }
                }
                None => say(&format!("START-{name}-END=not-seen")),
            }
        }
        say(&format!("START-CONSOLE={}", console_processes()));
        // (The threads that read a pipe that did not end are still reading: they go with the process.)
        ExitCode::SUCCESS
    }

    /// Everything that comes through `pipe`, given once it has ended.
    fn read_to_the_end(mut pipe: impl std::io::Read + Send + 'static) -> std::sync::mpsc::Receiver<String> {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if pipe.read_to_end(&mut bytes).is_ok() {
                let _ = send.send(String::from_utf8_lossy(&bytes).into_owned());
            }
        });
        receive
    }

    /// The numbers of the processes attached to the console of this process, with commas between them, or
    /// `unknown` when the system does not say.
    fn console_processes() -> String {
        let mut numbers = [0u32; 64];
        // SAFETY: `numbers` has room for the 64 entries whose count is given.
        #[allow(unsafe_code)]
        let count = unsafe { GetConsoleProcessList(numbers.as_mut_ptr(), 64) };
        match usize::try_from(count).ok().filter(|count| (1..=numbers.len()).contains(count)) {
            Some(count) => numbers[..count].iter().map(u32::to_string).collect::<Vec<_>>().join(","),
            None => "unknown".to_string(),
        }
    }

    fn me() -> Option<PathBuf> {
        std::env::current_exe().ok()
    }

    /// The stand-in for `herdr-core.exe server start`: the names of the environment variables, one on each
    /// line, into the file that the test named in [`rig::ENV_NAMES_FILE`]. Never a value; no engine.
    fn write_environment_names() -> ExitCode {
        let Some(file) = std::env::var_os(rig::ENV_NAMES_FILE).filter(|file| !file.is_empty()) else {
            return ExitCode::from(2);
        };
        let names =
            rig::environment_names(std::env::vars_os().map(|(name, _)| name.to_string_lossy().into_owned()));
        match std::fs::write(PathBuf::from(file), names) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(3),
        }
    }

    /// The longest a waiting word of the fact tests stays when nobody makes its stop file.
    const LINGER: Duration = Duration::from_secs(120);

    fn linger(stop: &str) -> ExitCode {
        let began = Instant::now();
        while began.elapsed() < LINGER && !std::path::Path::new(stop).exists() {
            std::thread::sleep(Duration::from_millis(50));
        }
        ExitCode::SUCCESS
    }

    /// `text` as a whole file that appears at once: written beside its place and renamed into it.
    fn put_whole(file: &str, text: &str) -> std::io::Result<()> {
        let part = format!("{file}.part");
        std::fs::write(&part, text)?;
        std::fs::rename(part, file)
    }

    fn hex(text: &str) -> String {
        text.bytes().map(|byte| format!("{byte:02x}")).collect()
    }

    /// `args`: what reached this program, for a test to compare with what it sent.
    fn write_words(file: Option<&String>, words: &[String]) -> ExitCode {
        let (Some(file), Some(me)) = (file, me()) else {
            return ExitCode::from(2);
        };
        let guarded = std::env::var_os("NoDefaultCurrentDirectoryInExePath").is_some();
        let mut text = format!("exe={}\nguard={}\n", hex(&me.to_string_lossy()), u8::from(guarded));
        for word in words {
            text.push_str(&format!("arg={}\n", hex(word)));
        }
        match put_whole(file, &text) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::from(3),
        }
    }

    /// `ask`: `args`, then it reads one line as a program at a prompt does (the console shows what is typed only
    /// while somebody reads), says that it read it and waits for its stop file (`<file>.stop`).
    fn ask(file: Option<&String>, words: &[String]) -> ExitCode {
        let written = write_words(file, words);
        let Some(file) = file else {
            return written;
        };
        say("TNWREADY");
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_err() {
            return ExitCode::from(4);
        }
        say("TNWREAD");
        linger(&format!("{file}.stop"))
    }

    /// `spawn`: a process with a child of its own, both of which write down who they are and wait.
    fn spawn_and_linger(file: Option<&String>) -> ExitCode {
        let (Some(file), Some(me)) = (file, me()) else {
            return ExitCode::from(2);
        };
        let stop = format!("{file}.stop");
        let child = Command::new(me).args(["linger", &stop]).stdin(Stdio::null()).spawn();
        let Ok(child) = child else {
            return ExitCode::from(3);
        };
        if put_whole(file, &format!("{}\n{}\n", std::process::id(), child.id())).is_err() {
            return ExitCode::from(4);
        }
        linger(&stop)
    }

    /// `hold <file> plain|exclusive`: listen on a port of `127.0.0.1` that the system chooses, write the port into
    /// `file` and wait for `<file>.stop`. `plain` binds as the standard library (and tokio) binds; `exclusive` asks
    /// for the port for itself alone first (`SO_EXCLUSIVEADDRUSE`).
    fn hold(file: Option<&String>, how: Option<&String>) -> ExitCode {
        let (Some(file), Some(how)) = (file, how) else {
            return ExitCode::from(2);
        };
        let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0));
        let listener = match how.as_str() {
            "plain" => std::net::TcpListener::bind(address),
            "exclusive" => listen_alone(address),
            _ => return ExitCode::from(2),
        };
        let Ok(listener) = listener else {
            return ExitCode::from(3);
        };
        let Ok(bound) = listener.local_addr() else {
            return ExitCode::from(4);
        };
        answer_with(listener, "first");
        if put_whole(file, &bound.port().to_string()).is_err() {
            return ExitCode::from(5);
        }
        linger(&format!("{file}.stop"))
    }

    /// Say `word` to whoever connects to `listener`, for as long as this process lives.
    fn answer_with(listener: std::net::TcpListener, word: &'static str) {
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = writeln!(stream, "{word}");
            }
        });
    }

    /// `claim <file> <port>`: listen on `<port>` of EVERY address beside whoever holds it on `127.0.0.1` (plainly,
    /// and if that is refused asking to share), write `plain`, `reuse` or `refused` into `file`, say `second` to
    /// whoever reaches it and wait for `<file>.stop`.
    fn claim(file: Option<&String>, port: Option<&String>) -> ExitCode {
        let (Some(file), Some(port)) = (file, port.and_then(|port| port.parse::<u16>().ok())) else {
            return ExitCode::from(2);
        };
        let address = std::net::SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, port));
        let taken = ["plain", "reuse"].into_iter().find_map(|how| {
            let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).ok()?;
            if how == "reuse" {
                socket.set_reuse_address(true).ok()?;
            }
            socket.bind(&address.into()).ok()?;
            socket.listen(16).ok()?;
            Some((how, std::net::TcpListener::from(socket)))
        });
        let how = match taken {
            Some((how, listener)) => {
                answer_with(listener, "second");
                how
            }
            None => "refused",
        };
        if put_whole(file, how).is_err() {
            return ExitCode::from(5);
        }
        linger(&format!("{file}.stop"))
    }

    fn listen_alone(address: std::net::SocketAddr) -> std::io::Result<std::net::TcpListener> {
        let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)?;
        let on: i32 = 1;
        // SAFETY: the socket is open; the value is one `i32` that lives across the call, and its length is given.
        #[allow(unsafe_code)]
        let set = unsafe {
            setsockopt(
                socket.as_raw_socket() as SOCKET,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                std::ptr::from_ref(&on).cast(),
                4,
            )
        };
        if set != 0 {
            return Err(std::io::Error::last_os_error());
        }
        socket.bind(&address.into())?;
        socket.listen(16)?;
        Ok(socket.into())
    }

    /// `bind <port> plain|reuse|wildcard|wildcard-reuse`: whether this process can listen on `<port>` too (on
    /// `127.0.0.1`, or for the `wildcard` words on every address), asking to share (`SO_REUSEADDR`) or not. Says `BIND=bound` or `BIND=refused <code>`.
    fn try_to_bind(port: Option<&String>, how: Option<&String>) -> ExitCode {
        let (Some(port), Some(how)) = (port.and_then(|port| port.parse::<u16>().ok()), how) else {
            return ExitCode::from(2);
        };
        // `wildcard` and `wildcard-reuse` ask for every address of the computer, the others for loopback alone.
        let host = if how.starts_with("wildcard") {
            std::net::Ipv4Addr::UNSPECIFIED
        } else {
            std::net::Ipv4Addr::LOCALHOST
        };
        let address = std::net::SocketAddr::from((host, port));
        let bound =
            socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).and_then(|socket| {
                if how.ends_with("reuse") {
                    socket.set_reuse_address(true)?;
                }
                socket.bind(&address.into())?;
                socket.listen(16)?;
                Ok(socket)
            });
        match bound {
            Ok(_) => say("BIND=bound"),
            Err(error) => say(&format!("BIND=refused {}", error.raw_os_error().unwrap_or_default())),
        }
        ExitCode::SUCCESS
    }

    /// `osc-status`: the status signal a coding agent writes, as a program with escape sequences turned on writes it.
    fn osc_status(stop: Option<&String>) -> ExitCode {
        let Some(stop) = stop else {
            return ExitCode::from(2);
        };
        say_status("working");
        say("TNWSENT");
        linger(stop)
    }

    /// Write the status signal that says `state`, with the escape sequences of the console turned on.
    fn say_status(state: &str) {
        // SAFETY: no pointers; it gives a handle that is not closed by this program.
        #[allow(unsafe_code)]
        let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        let mut mode = 0;
        // SAFETY: `output` is the standard output handle; `mode` is a place for one u32.
        #[allow(unsafe_code)]
        let read = unsafe { GetConsoleMode(output, &mut mode) };
        if read != 0 {
            let wanted = mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
            // SAFETY: `output` is the standard output handle of this process's console.
            #[allow(unsafe_code)]
            let _ = unsafe { SetConsoleMode(output, wanted) };
        }
        let mut out = std::io::stdout();
        let _ = write!(out, "\x1b]7501;state={state}\x1b\\");
        let _ = out.flush();
    }

    /// `agent <state> <go> <stop>`: an agent that reports nothing until the file `go` is there, then reports
    /// `state` once, and reads the lines that are typed (the console shows what is typed while somebody reads)
    /// until its stop file is there.
    fn reporting_agent(state: Option<&String>, go: Option<&String>, stop: Option<&String>) -> ExitCode {
        let (Some(state), Some(go), Some(stop)) = (state, go, stop) else {
            return ExitCode::from(2);
        };
        say("TNWREADY");
        std::thread::spawn(|| {
            let mut line = String::new();
            while std::io::stdin().read_line(&mut line).is_ok_and(|read| read > 0) {
                say("TNWGOT");
                line.clear();
            }
        });
        let began = Instant::now();
        while began.elapsed() < LINGER && !std::path::Path::new(go).exists() {
            std::thread::sleep(Duration::from_millis(50));
        }
        say_status(state);
        say("TNWSENT");
        linger(stop)
    }

    fn tree(folder: Option<&String>) -> ExitCode {
        let (Some(folder), Some(me)) = (folder, me()) else {
            say("tnw-rig-helper tree: needs a folder");
            return ExitCode::from(2);
        };
        let grandchild = Command::new(me)
            .arg("sleep")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(grandchild) = grandchild else {
            say("tnw-rig-helper tree: the grandchild did not start");
            return ExitCode::from(3);
        };
        let target = PathBuf::from(folder).join("grandchild.pid");
        let part = PathBuf::from(folder).join("grandchild.pid.part");
        if std::fs::write(&part, grandchild.id().to_string())
            .and_then(|()| std::fs::rename(&part, &target))
            .is_err()
        {
            say("tnw-rig-helper tree: the process id could not be written");
            return ExitCode::from(4);
        }
        // The child ends here, with the grandchild still running: only the job can end the grandchild.
        ExitCode::from(5)
    }

    fn tree_facts() -> ExitCode {
        rig::lowered::print_own_facts();
        let Some(me) = me() else {
            return ExitCode::from(2);
        };
        match Command::new(me).arg("facts").stdin(Stdio::null()).output() {
            Ok(output) => {
                let said = String::from_utf8_lossy(&output.stdout);
                match said.lines().find(|line| line.starts_with(rig::FACTS_PREFIX)) {
                    Some(line) => say(&format!("GRANDCHILD-FACTS {line}")),
                    None => say(&format!("GRANDCHILD-FACTS-ERROR it said no facts: {}", said.trim())),
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                say(&format!("GRANDCHILD-FACTS-ERROR it did not start: {error}"));
                ExitCode::from(3)
            }
        }
    }

    /// The handler of console control events: a break is noted, and the main loop ends the program.
    #[allow(unsafe_code)]
    unsafe extern "system" fn on_control_event(kind: u32) -> i32 {
        if kind == CTRL_BREAK_EVENT {
            BREAK_SEEN.store(true, Ordering::SeqCst);
            1
        } else {
            0
        }
    }

    fn stand_in() -> ExitCode {
        // SAFETY: the handler is a function with the signature the call asks for that lives as long as the
        // program; adding it changes how this process answers console events, nothing else.
        #[allow(unsafe_code)]
        let installed = unsafe { SetConsoleCtrlHandler(Some(on_control_event), 1) };
        if installed == 0 {
            say("STAND-IN=no-handler");
            return ExitCode::from(6);
        }
        say("STAND-IN=ready");
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(120) {
            if BREAK_SEEN.load(Ordering::SeqCst) {
                say("STAND-IN=break-seen");
                return ExitCode::from(u8::try_from(STAND_IN_EXIT).unwrap_or(1));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        say("STAND-IN=no-break");
        ExitCode::from(u8::try_from(STAND_IN_LATE).unwrap_or(1))
    }

    fn last() -> u32 {
        std::io::Error::last_os_error().raw_os_error().and_then(|code| u32::try_from(code).ok()).unwrap_or(0)
    }

    fn send_break(target: Option<&String>) -> ExitCode {
        // It does nothing for anybody but the rig of a test in this scratch folder; the report file is one of the
        // paths that check holds to be inside that folder.
        let scope = match rig::require_parent(BREAK_TEST, &[BREAK_REPORT]) {
            Ok(scope) => scope,
            Err(why) => {
                say(&format!("BREAK=refused {why}"));
                return ExitCode::from(3);
            }
        };
        let report = scope.folder(BREAK_REPORT).map(std::path::Path::to_path_buf);
        let report = report.as_deref();
        let Some(pid) = target.and_then(|text| text.parse::<u32>().ok()) else {
            say_in(report, "BREAK=no-pid");
            return ExitCode::from(2);
        };
        // SAFETY: no arguments; this process gives up the console it may have (it was started without one).
        #[allow(unsafe_code)]
        let _ = unsafe { FreeConsole() };
        // SAFETY: the process id of the process whose console is attached to; the call changes only this process's console.
        #[allow(unsafe_code)]
        let attached = unsafe { AttachConsole(pid) };
        if attached == 0 {
            say_in(report, &format!("BREAK=attach-failed error {}", last()));
            return ExitCode::from(4);
        }
        // SAFETY: no handler and `TRUE` means this process ignores console control events, so that what it sends does not stop it.
        #[allow(unsafe_code)]
        let ignored = unsafe { SetConsoleCtrlHandler(None, 1) };
        if ignored == 0 {
            say_in(report, &format!("BREAK=ignore-failed error {}", last()));
            return ExitCode::from(5);
        }
        // SAFETY: the event is `CTRL_BREAK_EVENT` and the group is the one the target process leads (it was started
        // as the leader of a new process group); the console that receives it is the one attached above.
        #[allow(unsafe_code)]
        let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
        if sent == 0 {
            say_in(report, &format!("BREAK=send-failed error {}", last()));
            return ExitCode::from(6);
        }
        say_in(report, "BREAK=sent");
        std::thread::sleep(Duration::from_millis(300));
        // SAFETY: no arguments; gives the attached console back.
        #[allow(unsafe_code)]
        let _ = unsafe { FreeConsole() };
        ExitCode::SUCCESS
    }
}
