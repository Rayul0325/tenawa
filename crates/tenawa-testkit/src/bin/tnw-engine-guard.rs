//! The engine guard of the Windows engine space (decision 0100): the program
//! that stands where the Unix space has its `hc` shim. A test runs every engine
//! command through it. It refuses (exit code 97) a session or a pipe that is
//! not its space's, and otherwise runs the real engine program with every
//! folder the engine would write in set to a folder of the space. Its decision is
//! `tenawa_testkit::guard::decide`, a pure function that is tested on every
//! platform; what is left here is a few lines that read the environment and
//! run a program.
use std::io::Write;
use std::process::{Command, ExitCode};
use tenawa_testkit::guard::{Decision, REFUSED, decide};

fn main() -> ExitCode {
    match decide(|key| std::env::var(key).ok()) {
        Decision::Refuse(message) => {
            let _ = writeln!(std::io::stderr(), "{message}");
            ExitCode::from(u8::try_from(REFUSED).unwrap_or(97))
        }
        Decision::Run(plan) => {
            let mut command = Command::new(&plan.engine);
            command.args(std::env::args().skip(1));
            for (key, value) in &plan.set {
                command.env(key, value);
            }
            for key in &plan.remove {
                command.env_remove(key);
            }
            match command.status() {
                Ok(status) => ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)),
                Err(error) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "tenawa-testkit: the engine program {} did not start: {error}",
                        plan.engine
                    );
                    ExitCode::from(1)
                }
            }
        }
    }
}
