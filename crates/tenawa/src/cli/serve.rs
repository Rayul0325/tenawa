//! `tenawa serve`: the background service, in the foreground. (On Windows it can also be started without
//! a window and stopped again: [`super::background`], decision 0119.)
//!
//! When a service already runs for the same data folder, this one says so
//! and ends **with exit code 0**: the auto-start entries start the service
//! again when it ends with a failure, and a second one that failed would be
//! started again every few seconds for as long as the first one runs.

use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out, background};
use crate::lang::{Lang, Words};
use crate::service::{ServeError, serve};
use crate::upkeep::Log;
use clap::ArgMatches;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;
use tenawa_tools::SystemClock;

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "serve",
        about: Words::new(
            "Run the tenawa service in the foreground (stop it with Ctrl+C)",
            "tenawa 서비스를 이 터미널에서 실행합니다 (Ctrl+C 로 멈춥니다)",
        ),
        hidden: false,
        args: background::options,
        run,
    }
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let option = background::chosen(matches);
    #[cfg(not(windows))]
    if let Some(option) = option {
        return background::refuse(option, app.lang, out);
    }
    #[cfg(windows)]
    match option {
        Some("detach") => return background::detach(app, out),
        Some("stop") => return background::stop(app, out),
        _ => {}
    }

    // The clock the service log takes its times from is handed in here.
    // Everything `serve` says goes through this log, so that under launchd
    // every line of the service log starts with its time.
    let log = Log::to(std::io::stderr(), Arc::new(SystemClock));
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            log.line(&format!("the service could not set itself up: {error}"));
            return EXIT_FAILED;
        }
    };
    #[cfg(windows)]
    let served = match option {
        Some("detached") => runtime.block_on(crate::service::serve_detached(app.process, log.clone())),
        _ => runtime.block_on(serve(app.process, log.clone())),
    };
    #[cfg(not(windows))]
    let served = runtime.block_on(serve(app.process, log.clone()));
    match served {
        Ok(()) => EXIT_OK,
        Err(error) => said_at_the_end(&log, &error, app.lang),
    }
}

/// What `serve` says when it ends with `error`, and its exit code. Said
/// through the log, like every other line of the service: under launchd
/// these lines go to the service log too, and carry the time. A refusal that
/// has its sentence in Korean (the ones of Windows: the integrity rule and the
/// pipe) is said in the language of the person; every other line of the log
/// is English.
fn said_at_the_end(log: &Log, error: &ServeError, lang: Lang) -> u8 {
    match error {
        ServeError::AlreadyRunning(_) => {
            log.line(&format!("{error}; this one ends and leaves it running"));
            EXIT_OK
        }
        error => {
            log.line(&sentence_of(error, lang));
            EXIT_FAILED
        }
    }
}

/// The sentence of `error` in the language of the person, where there is one in it.
fn sentence_of(error: &ServeError, lang: Lang) -> String {
    match (lang, error.ko()) {
        (Lang::Ko, Some(korean)) => korean,
        _ => error.to_string(),
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use tenawa_store::chrono::{DateTime, Utc};

    #[test]
    fn the_lines_serve_ends_with_carry_the_time_like_every_line_of_the_service_log() {
        #[derive(Clone, Default)]
        struct Kept(Arc<Mutex<Vec<u8>>>);
        impl Write for Kept {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let at = DateTime::parse_from_rfc3339("2026-03-01T10:00:05Z").unwrap().with_timezone(&Utc);
        let kept = Kept::default();
        let log = Log::to(kept.clone(), Arc::new(tenawa_tools::ManualClock::new(at)));

        // A second service for the same folder ends well; anything else is a failure.
        let running = ServeError::AlreadyRunning(PathBuf::from("/h/data"));
        assert_eq!(said_at_the_end(&log, &running, Lang::En), EXIT_OK);
        assert_eq!(said_at_the_end(&log, &ServeError::NoFolders, Lang::En), EXIT_FAILED);
        assert_eq!(
            String::from_utf8(kept.0.lock().unwrap().clone()).unwrap(),
            "2026-03-01T10:00:05Z tenawa: a tenawa service is already running for /h/data; this one ends and leaves it running\n\
             2026-03-01T10:00:05Z tenawa: tenawa cannot tell where its folders are: HOME is not set\n"
        );
    }
}

/// What the command line says of the refusals of the service of Windows (they are the same words on every
/// operating system: the service itself only differs in what it can make): the sentence of the person's language,
/// the exit code the house uses (a refusal ends with 1; a second service for the same folder ends with 0), and
/// no name of the pipe in anything.
#[cfg(test)]
mod refusals {
    use super::*;
    use crate::pipe_listener::StartError;
    use crate::process::IntegrityRefusal;
    use std::io::Write;
    use std::sync::Mutex;
    use tenawa_store::chrono::{DateTime, Utc};

    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<Vec<u8>>>);
    impl Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn say(error: &ServeError, lang: Lang) -> (u8, String) {
        let at = DateTime::parse_from_rfc3339("2026-03-01T10:00:05Z").unwrap().with_timezone(&Utc);
        let kept = Kept::default();
        let log = Log::to(kept.clone(), Arc::new(tenawa_tools::ManualClock::new(at)));
        let code = said_at_the_end(&log, error, lang);
        (code, String::from_utf8(kept.0.lock().unwrap().clone()).unwrap())
    }

    #[test]
    fn a_refusal_of_the_service_of_windows_is_said_in_the_language_of_the_person_and_ends_with_1() {
        let refusals = [
            ServeError::Integrity(IntegrityRefusal::TooHigh),
            ServeError::Integrity(IntegrityRefusal::TooLow),
            ServeError::Pipe(StartError::NameTaken),
            // The service that stopped because its own pipe was lost ends with a failure and says why.
            ServeError::Pipe(StartError::PipeLost),
        ];
        for error in refusals {
            let korean = error.ko().expect("a refusal of Windows has its Korean sentence");
            let (code, english) = say(&error, Lang::En);
            assert_eq!(code, EXIT_FAILED, "{error}");
            assert_eq!(english, format!("2026-03-01T10:00:05Z tenawa: {error}\n"));
            let (code, said) = say(&error, Lang::Ko);
            assert_eq!(code, EXIT_FAILED, "{error}");
            assert_eq!(said, format!("2026-03-01T10:00:05Z tenawa: {korean}\n"));
            assert_ne!(korean, error.to_string(), "the Korean sentence is the English one");
        }
        // What has no Korean sentence is said as it is, in either language; a second service ends well.
        let (code, said) = say(&ServeError::NoFolders, Lang::Ko);
        assert_eq!(
            (code, said.as_str()),
            (
                EXIT_FAILED,
                "2026-03-01T10:00:05Z tenawa: tenawa cannot tell where its folders are: HOME is not set\n"
            )
        );
        let (code, said) = say(&ServeError::AlreadyRunning(PathBuf::from("data")), Lang::Ko);
        assert_eq!(code, EXIT_OK);
        assert!(said.contains("already running"), "{said}");
    }

    #[test]
    fn the_name_of_the_pipe_is_in_no_sentence_of_the_command() {
        for lang in [Lang::En, Lang::Ko] {
            for error in [StartError::NameTaken, StartError::PipeLost] {
                let (_, said) = say(&ServeError::Pipe(error), lang);
                // (Only a fixed word and a length: the text is what may hold the name.)
                assert!(
                    !said.contains(r"\\.\pipe") && !said.contains("tnw_pipe_"),
                    "{lang:?}: a sentence of the command names the pipe ({} bytes, not printed)",
                    said.len()
                );
            }
        }
    }
}
