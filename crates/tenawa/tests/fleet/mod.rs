//! Two real services joined: a main computer behind an encrypted front and a
//! computer that joins it, each in an isolated engine space. Shared by the
//! tests of several computers (`joined.rs`) and of the files of a session on a
//! joined computer (`far_files.rs`).
//!
//! The joining side is told to trust the front's test certificate the proper
//! way (`--ca-file`); nothing switches certificate checking off. These tests
//! need `openssl` to make that certificate; without it they skip and say so.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::common::{Service, TENAWA, cli_json_of, write_settings};
use super::remote_support::{Http, Mcp, entrance};
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::tls::TlsFront;

/// How long a test waits for something that takes the line's own times
/// (a computer out of reach is noticed within seconds).
pub const LINE_PATIENCE: Duration = Duration::from_secs(40);

pub const MAIN: &str = "studio";
pub const MEMBER: &str = "mb";

/// Whether these tests can run here. They need `openssl` to make the test
/// certificate; without it they skip and say so.
pub fn can_run(test: &str) -> bool {
    if TlsFront::available() {
        return true;
    }
    let said = "`openssl` is not installed, so no test certificate can be made";
    let _ = writeln!(std::io::stderr(), "SKIPPED: {test}: {said}");
    false
}

/// A main computer behind an encrypted front, and a computer that may join it.
///
/// (The order matters: fields are dropped from the top, and the services
/// and the front must be gone before the spaces delete their folders.)
pub struct Fleet {
    pub main_service: Service,
    pub member_service: Service,
    pub front: TlsFront,
    pub member: EngineSpace,
    pub main: EngineSpace,
    /// The program each computer runs: the program under test, or (in `older_program.rs`) the
    /// program of the version before.
    pub main_program: String,
    pub member_program: String,
    /// The loopback port of the main computer's entrance (0: any).
    pub port: u16,
}

/// `tenawa join` as a child process: it shows the number and waits.
pub struct Joining {
    child: Child,
    lines: Receiver<String>,
    said: Vec<String>,
}

impl Joining {
    pub fn start(space: &EngineSpace, words: &[&str]) -> Joining {
        Joining::start_of(TENAWA, space, words)
    }

    /// As [`Joining::start`], with another program in the place of the program under test.
    pub fn start_of(program: &str, space: &EngineSpace, words: &[&str]) -> Joining {
        let mut child = space
            .command(program)
            .arg("join")
            .args(words)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (sender, lines) = channel();
        for stream in [
            Box::new(child.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>,
            Box::new(child.stderr.take().unwrap()),
        ] {
            let sender = sender.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if sender.send(line).is_err() {
                        return;
                    }
                }
            });
        }
        Joining { child, lines, said: Vec::new() }
    }

    /// Wait for the confirmation number the command shows.
    pub fn number(&mut self) -> String {
        let started = Instant::now();
        loop {
            let left = LINE_PATIENCE.checked_sub(started.elapsed()).expect("no confirmation number");
            let line = self
                .lines
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("`tenawa join` showed no number; it said: {:?}", self.said));
            self.said.push(line.clone());
            if let Some(number) = line.strip_prefix("Confirmation number: ") {
                return number.trim().to_string();
            }
        }
    }

    /// Wait for the command to end: its exit code and everything it said.
    pub fn end(mut self) -> (i32, String) {
        let started = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(started.elapsed() < LINE_PATIENCE, "`tenawa join` did not end; it said: {:?}", self.said);
            std::thread::sleep(Duration::from_millis(20));
        };
        while let Ok(line) = self.lines.recv_timeout(Duration::from_millis(300)) {
            self.said.push(line);
        }
        (status.code().unwrap_or(-1), self.said.join("\n"))
    }
}

impl Drop for Joining {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Poll `check` until it gives a value, with the patience the line needs.
pub fn in_time<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < LINE_PATIENCE, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Fleet {
    /// The two services, not joined yet. `main_settings` is added to the
    /// main computer's settings (top-level keys only).
    pub fn new(main_settings: &str) -> Fleet {
        Fleet::on_port(main_settings, 0)
    }

    /// As [`Fleet::new`], with the main computer's entrance on a port of
    /// its own that stays the same when its service is put together anew
    /// (as the port of a real one does).
    pub fn on_a_port_that_stays() -> Fleet {
        let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        Fleet::on_port("", port)
    }

    pub fn on_port(main_settings: &str, port: u16) -> Fleet {
        Fleet::of_programs(main_settings, port, TENAWA, TENAWA)
    }

    /// As [`Fleet::new`], with each computer running the program it is given (a path).
    pub fn running(main_program: &str, member_program: &str) -> Fleet {
        Fleet::of_programs("", 0, main_program, member_program)
    }

    fn of_programs(main_settings: &str, port: u16, main_program: &str, member_program: &str) -> Fleet {
        let main = EngineSpace::start().unwrap();
        let member = EngineSpace::start().unwrap();
        let front = TlsFront::start(&main.root().join("front")).unwrap();
        // The main computer's outside address is the front's; its service
        // listens on loopback only, as always.
        write_settings(&main, &Fleet::settings_of_main(MAIN, main_settings, port, &front));
        let main_service = Service::start_of(main_program, &main);
        front.forward_to(entrance(&main));
        let member_service = Service::start_of(member_program, &member);
        Fleet {
            main,
            member,
            front,
            main_service,
            member_service,
            main_program: main_program.to_string(),
            member_program: member_program.to_string(),
            port,
        }
    }

    pub fn settings_of_main(host: &str, more: &str, port: u16, front: &TlsFront) -> String {
        format!(
            "host = \"{host}\"\n{more}\n[remote]\nport = {port}\n\n[outside]\naddress = \"{}\"\nmade_by = \"manual\"\n",
            front.address()
        )
    }

    /// Give the main computer another name: its service puts itself
    /// together anew.
    pub fn rename_main(&self, host: &str) {
        write_settings(&self.main, &Fleet::settings_of_main(host, "", self.port, &self.front));
    }

    pub fn ca(&self) -> String {
        self.front.ca_file().display().to_string()
    }

    /// Start `tenawa join` on the joining computer, trusting the front.
    pub fn joining(&self, host: &str) -> Joining {
        Joining::start_of(
            &self.member_program,
            &self.member,
            &[&self.front.address(), "--host", host, "--ca-file", &self.ca()],
        )
    }

    /// Join and approve; wait until the joined computer's line is up.
    pub fn join(&self) {
        let mut joining = self.joining(MEMBER);
        let number = joining.number();
        let (code, approved) =
            cli_json_of(&self.main_program, &self.main, &["approve", &number, "--join", "--json"]);
        assert_eq!((code, &approved["status"]), (0, &json!("approved")), "{approved}");
        let (code, said) = joining.end();
        assert_eq!(code, 0, "{said}");
        self.wait_joined();
    }

    /// Wait until the joined computer's service runs as `mb` and reaches
    /// the main computer, and the main computer sees it connected.
    pub fn wait_joined(&self) {
        in_time("the joined computer's line to be up", || {
            let status = cli_json_of(&self.member_program, &self.member, &["status", "--json"]).1;
            (status["service"]["host"] == MEMBER && status["main"]["reached"] == true).then_some(())
        });
        in_time("the main computer to see the joined one", || self.connected(true).then_some(()));
    }

    /// Whether the main computer says the joined one is connected (or not).
    pub fn connected(&self, wanted: bool) -> bool {
        let status = cli_json_of(&self.main_program, &self.main, &["status", "--json"]).1;
        status["computers"] == json!([{"host": MEMBER, "connected": wanted}])
    }

    /// An outside connection of the main computer: its MCP client.
    pub fn connection(&self, name: &str, level: &str) -> Mcp {
        let (code, answer) = cli_json_of(
            &self.main_program,
            &self.main,
            &["keys", "new", "--name", name, "--level", level, "--json"],
        );
        assert_eq!(code, 0, "{answer}");
        Mcp::new(&Http::to(entrance(&self.main)), answer["key"].as_str().unwrap())
    }

    /// Everything both services and the commands wrote.
    pub fn logs(&self) -> String {
        format!("{}\n{}", self.main_service.log(), self.member_service.log())
    }
}
