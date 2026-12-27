#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The library half of setup on Windows: the `Run` value, how programs are
//! found, the engine that is there.
//!
//! The kind of computer is a value of the `Place`, so these run on every
//! computer. `reg.exe` is a stand-in inside this process ([`Registry`]) that
//! answers as the real one was seen to answer, and the only `PATH` is a
//! scratch folder: nothing here can reach a registry.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tenawa_core::names::Dirs;
use tenawa_setup::autostart::{registered_service_program, set_service_variables, undo_commands, unregister};
use tenawa_setup::run_value::{
    AccessProblem, MAX_COMMAND, NoAnswer, RUN_KEY, RunValueError, Value, command, register, remove, value,
};
use tenawa_setup::{
    Arch, AutoStartError, Boundary, Call, EngineError, EntryKind, FetchError, HerdrApp, Os, Place, Platform,
    Ran, RunError, engine_there, ensure_engine, look_for_herdr_app,
};

/// Stands for what another program keeps in the key: it must show nowhere.
const SECRET: &str = "SECRET-of-another-program";

/// A scratch computer, deleted when dropped.
struct Scratch {
    root: PathBuf,
    env: BTreeMap<String, String>,
}

impl Scratch {
    fn new() -> Scratch {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let name = format!("rv-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut scratch = Scratch { root, env: BTreeMap::new() };
        scratch.program_file(&scratch.root.join("bin").join("reg.exe"));
        scratch.program_file(&scratch.program());
        let path = scratch.entry("bin");
        scratch.env.insert("PATH".to_string(), path);
        scratch
    }

    /// A folder of the scratch computer as an entry of `PATH`.
    fn entry(&self, folder: &str) -> String {
        format!("{}{MAIN_SEPARATOR}", self.root.join(folder).display())
    }

    fn program_file(&self, path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "a stand-in that nothing runs").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn program(&self) -> PathBuf {
        self.root.join("opt").join("tenawa.exe")
    }

    fn record(&self) -> PathBuf {
        self.root.join("data").join("setup-made")
    }

    fn recorded(&self) -> Vec<String> {
        fs::read_to_string(self.record())
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix("run-value\t"))
            .map(str::to_string)
            .collect()
    }

    fn with<T>(&self, boundary: &dyn Boundary, program: &Path, work: impl FnOnce(&Place<'_>) -> T) -> T {
        let env = |key: &str| self.env.get(key).cloned();
        work(&Place {
            home: self.root.join("home"),
            env: &env,
            dirs: Dirs { config: self.root.join("config"), data: self.root.join("data") },
            program: program.to_path_buf(),
            platform: Platform { os: Os::Windows, arch: Arch::X86_64 },
            uid: 0,
            apps_root: self.root.join("apps"),
            boundary,
        })
    }

    fn at<T>(&self, boundary: &dyn Boundary, work: impl FnOnce(&Place<'_>) -> T) -> T {
        self.with(boundary, &self.program(), work)
    }

    /// The text the value is to hold for the scratch tenawa.
    fn command(&self) -> String {
        format!("\"{}\" serve --detach", self.program().display())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// What the stand-in does instead of answering.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Fault {
    #[default]
    None,
    /// Every call ends with 1, as a failing `reg.exe` does, and prints.
    AllFail,
    /// Every call runs out of time after having printed.
    AllTimeOut,
    /// `add` and `delete` end with 1 and change nothing.
    ChangeFails,
    /// `add` and `delete` end with 0 and change nothing.
    ChangeLies,
    /// `add` and `delete` do their work and then run out of time.
    ChangeThenTimeOut,
    /// `add` and `delete` do their work, and from then on the setup record cannot be read or
    /// written (a folder stands in its place).
    ChangeThenSpoilRecord,
    /// The same from the moment the whole key is listed: nothing needs to be changed for it.
    ListingSpoilsRecord,
}

/// What `query` does once an `add` or a `delete` has been run.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Later {
    #[default]
    AsBefore,
    /// Every query runs out of time.
    TimesOut,
    /// A search for a text ends with 1, as a failure does; a listing works.
    SearchFails,
    /// Every query ends with 1.
    QueriesFail,
    /// A search ends with 0 and shows no line of the value, as when only
    /// another value holds the text; a listing works.
    SearchShowsOthersOnly,
}

/// The `Run` key and the `reg.exe` that reads and writes it.
#[derive(Default)]
struct Registry {
    /// Name to type and data. (Names of the registry have no case.)
    values: RefCell<BTreeMap<String, (String, String)>>,
    runs: RefCell<Vec<Vec<String>>>,
    envs: RefCell<Vec<BTreeMap<String, String>>>,
    fault: Cell<Fault>,
    later: Cell<Later>,
    /// How many changes had been asked for when `later` was set.
    changes_before_later: Cell<usize>,
    /// The paths somebody else can write.
    writable: RefCell<Vec<PathBuf>>,
    access_unknown: Cell<bool>,
    /// The setup record to copy at the moment of a write, and the copy.
    watch: RefCell<Option<PathBuf>>,
    record_at_write: RefCell<Option<String>>,
}

fn ran(code: i32, stdout: String) -> Result<Ran, RunError> {
    Ok(Ran { code: Some(code), stdout, stderr: String::new() })
}

/// A value's line as `reg query` prints it. What is not ASCII does not come
/// back as it was: the console's code page is not what the reader takes.
fn line(name: &str, kind: &str, data: &str) -> String {
    let data: String = data.chars().map(|c| if c.is_ascii() { c } else { '\u{FFFD}' }).collect();
    format!("    {name}    {kind}    {data}\r\n")
}

impl Registry {
    fn set(&self, name: &str, data: &str) {
        self.set_typed(name, "REG_SZ", data);
    }

    fn set_typed(&self, name: &str, kind: &str, data: &str) {
        self.values.borrow_mut().retain(|there, _| !there.eq_ignore_ascii_case(name));
        self.values.borrow_mut().insert(name.to_string(), (kind.to_string(), data.to_string()));
    }

    fn data(&self, name: &str) -> Option<String> {
        self.values.borrow().get(name).map(|(_, data)| data.clone())
    }

    /// What `query` does after the next `add` or `delete` from now on.
    fn after_the_next_change(&self, later: Later) {
        self.changes_before_later.set(self.count("add") + self.count("delete"));
        self.later.set(later);
    }

    /// How many calls began with `word` (`add`, `delete`, `query`).
    fn count(&self, word: &str) -> usize {
        self.runs.borrow().iter().filter(|args| args[0] == word).count()
    }

    fn query(&self, options: &[String]) -> Result<Ran, RunError> {
        let has = |flag: &str| options.iter().any(|word| word == flag);
        // The real one ignores the text then and answers with everything, so
        // nobody may ask that way.
        if has("/f") && has("/t") {
            return ran(1, String::new());
        }
        let head = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n";
        let Some(at) = options.iter().position(|word| word == "/f") else {
            assert!(options.is_empty(), "{options:?}");
            let lines: String =
                self.values.borrow().iter().map(|(name, (kind, data))| line(name, kind, data)).collect();
            return ran(0, format!("{head}{lines}\r\n"));
        };
        let wanted = &options[at + 1];
        let fold = |text: &str| if has("/c") { text.to_string() } else { text.to_lowercase() };
        let found: Vec<String> = self
            .values
            .borrow()
            .iter()
            .filter(|(name, (_, data))| {
                let in_field = |field: &str| {
                    if has("/e") { fold(field) == fold(wanted) } else { fold(field).contains(&fold(wanted)) }
                };
                in_field(data) || (!has("/d") && in_field(name))
            })
            .map(|(name, (kind, data))| line(name, kind, data))
            .collect();
        let count = found.len();
        let footer = format!("\r\nEnd of search: {count} match(es) found.\r\n");
        ran(i32::from(count == 0), format!("{head}{}{footer}", found.concat()))
    }
}

impl Boundary for Registry {
    fn run(&self, call: &Call) -> Result<Ran, RunError> {
        assert_eq!(call.program.file_name().unwrap(), "reg.exe");
        self.runs.borrow_mut().push(call.args.clone());
        self.envs.borrow_mut().push(call.env.clone());
        let words: Vec<&str> = call.args.iter().map(String::as_str).collect();
        assert_eq!(words[1], RUN_KEY);
        match self.fault.get() {
            Fault::AllFail => {
                return Ok(Ran {
                    code: Some(1),
                    stdout: line("other", "REG_SZ", SECRET),
                    stderr: format!("ERROR: {SECRET}"),
                });
            }
            Fault::AllTimeOut => {
                return Err(RunError::TimedOut {
                    program: call.program.clone(),
                    limit: Duration::from_secs(30),
                    said: Some(line("other", "REG_SZ", SECRET)),
                });
            }
            _ => {}
        }
        let timed_out = || {
            Err(RunError::TimedOut {
                program: call.program.clone(),
                limit: Duration::from_secs(30),
                said: Some(line("other", "REG_SZ", SECRET)),
            })
        };
        let spoil_record = || {
            let record = self.watch.borrow().clone().unwrap();
            fs::remove_file(&record).unwrap();
            fs::create_dir(&record).unwrap();
        };
        if words[0] == "query" {
            if words.len() == 2 && self.fault.get() == Fault::ListingSpoilsRecord {
                spoil_record();
            }
            if self.count("add") + self.count("delete") > self.changes_before_later.get() {
                match self.later.get() {
                    Later::AsBefore => {}
                    Later::TimesOut => return timed_out(),
                    Later::SearchFails if words.len() > 2 => return ran(1, String::new()),
                    Later::SearchFails => {}
                    Later::QueriesFail => return ran(1, String::new()),
                    Later::SearchShowsOthersOnly if words.len() > 2 => return ran(0, String::new()),
                    Later::SearchShowsOthersOnly => {}
                }
            }
            return self.query(&call.args[2..]);
        }
        if let Some(record) = self.watch.borrow().as_ref() {
            *self.record_at_write.borrow_mut() = fs::read_to_string(record).ok();
        }
        match self.fault.get() {
            Fault::ChangeFails => {
                return Ok(Ran { code: Some(1), stdout: String::new(), stderr: format!("ERROR: {SECRET}") });
            }
            Fault::ChangeLies => return ran(0, String::new()),
            _ => {}
        }
        match words.as_slice() {
            ["add", _, "/v", name, "/d", data, "/f"] => self.set(name, data),
            ["delete", _, "/v", name, "/f"] => {
                self.values.borrow_mut().retain(|there, _| !there.eq_ignore_ascii_case(name));
            }
            other => panic!("unexpected reg call {other:?}"),
        }
        if self.fault.get() == Fault::ChangeThenTimeOut {
            return timed_out();
        }
        if self.fault.get() == Fault::ChangeThenSpoilRecord {
            spoil_record();
        }
        ran(0, "The operation completed successfully.\r\n".to_string())
    }

    fn fetch(&self, _url: &str, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        panic!("nothing is fetched here")
    }

    fn writable_by_others(&self, path: &Path) -> io::Result<bool> {
        if self.access_unknown.get() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "access is denied"));
        }
        Ok(self.writable.borrow().iter().any(|there| there == path))
    }
}

/// A registry that keeps one value of another program.
fn registry() -> Registry {
    let registry = Registry::default();
    registry.set("other", SECRET);
    registry
}

#[test]
fn the_value_is_written_once_and_is_then_setups_own() {
    let (scratch, registry) = (Scratch::new(), registry());
    let command_text = scratch.command();
    let first = scratch.at(&registry, register).unwrap();
    assert!(first.wrote);
    assert_eq!(first.command, command_text);
    assert_eq!(registry.data("tenawa"), Some(command_text.clone()));
    assert_eq!(registry.count("add"), 1);
    assert_eq!(scratch.recorded(), std::slice::from_ref(&command_text));
    assert_eq!(scratch.at(&registry, value).unwrap(), Value::Ours(command_text));
    assert!(!scratch.at(&registry, register).unwrap().wrote);
    assert_eq!(registry.count("add"), 1, "a second run writes nothing");
    assert_eq!(scratch.at(&registry, registered_service_program), Some(scratch.program()));
    assert!(scratch.at(&registry, remove).unwrap().existed);
    assert_eq!(registry.data("tenawa"), None);
    assert_eq!(registry.data("other"), Some(SECRET.to_string()), "another program's value stays");
    assert_eq!(scratch.recorded(), Vec::<String>::new());
}

#[test]
fn with_no_record_reg_is_not_run_to_tell_what_program_is_registered() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.set("tenawa", "somebody's");
    assert_eq!(scratch.at(&registry, registered_service_program), None);
    assert!(registry.runs.borrow().is_empty());
}

#[test]
fn a_value_setup_did_not_write_is_left() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.set("tenawa", "\"C:\\somewhere\\tenawa.exe\" serve");
    assert_eq!(scratch.at(&registry, value).unwrap(), Value::NotOurs);
    assert_eq!(scratch.at(&registry, register), Err(RunValueError::NotOurs));
    assert_eq!(scratch.at(&registry, remove), Err(RunValueError::NotOurs));
    assert_eq!(scratch.at(&registry, registered_service_program), None);
    assert_eq!((registry.count("add"), registry.count("delete")), (0, 0));
    assert_eq!(registry.data("tenawa").unwrap(), "\"C:\\somewhere\\tenawa.exe\" serve");
    let said = RunValueError::NotOurs.to_string();
    assert!(said.contains("`tenawa`") && said.contains(RUN_KEY), "{said}");
}

#[test]
fn a_value_that_holds_more_than_setup_wrote_is_left() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    let changed = format!("{} --verbose", scratch.command());
    registry.set("tenawa", &changed);
    assert_eq!(scratch.at(&registry, register), Err(RunValueError::NotOurs));
    assert_eq!(scratch.at(&registry, remove), Err(RunValueError::NotOurs));
    assert_eq!(registry.data("tenawa"), Some(changed));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

#[test]
fn a_value_whose_text_is_in_other_letter_case_is_left() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    let changed = scratch.command().to_uppercase();
    registry.set("tenawa", &changed);
    assert_eq!(scratch.at(&registry, remove), Err(RunValueError::NotOurs));
    assert_eq!(registry.data("tenawa"), Some(changed));
}

#[test]
fn a_value_named_in_another_case_is_the_same_value_and_is_left() {
    // The registry's names have no case: writing `tenawa` would write over it.
    let (scratch, registry) = (Scratch::new(), registry());
    registry.set("Tenawa", "somebody's");
    assert_eq!(scratch.at(&registry, register), Err(RunValueError::NotOurs));
    assert_eq!(registry.data("Tenawa"), Some("somebody's".to_string()));
}

#[test]
fn another_value_that_holds_the_recorded_text_does_not_make_the_value_setups() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    // Somebody else's value of the name, and the text setup wrote under another one.
    registry.set("tenawa", "another program's");
    registry.set("copy", &scratch.command());
    assert_eq!(scratch.at(&registry, value).unwrap(), Value::NotOurs);
    assert_eq!(scratch.at(&registry, remove), Err(RunValueError::NotOurs));
    assert_eq!(scratch.at(&registry, register), Err(RunValueError::NotOurs));
    assert_eq!(registry.data("tenawa"), Some("another program's".to_string()));
}

#[test]
fn a_value_of_another_type_that_holds_the_recorded_text_is_not_setups() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    registry.set_typed("tenawa", "REG_EXPAND_SZ", &scratch.command());
    assert_eq!(scratch.at(&registry, value).unwrap(), Value::NotOurs);
    assert_eq!(scratch.at(&registry, remove), Err(RunValueError::NotOurs));
    assert_eq!(registry.data("tenawa"), Some(scratch.command()));
}

#[test]
fn a_path_with_a_name_in_hangul_is_recognised_as_setups_own() {
    let (scratch, registry) = (Scratch::new(), registry());
    let program = scratch.root.join("사용자 이름").join("tenawa.exe");
    scratch.program_file(&program);
    scratch.with(&registry, &program, register).unwrap();
    let command_text = format!("\"{}\" serve --detach", program.display());
    assert_eq!(scratch.with(&registry, &program, value).unwrap(), Value::Ours(command_text));
    assert!(!scratch.with(&registry, &program, register).unwrap().wrote);
    assert!(scratch.with(&registry, &program, remove).unwrap().existed);
    assert_eq!(registry.data("tenawa"), None);
}

#[test]
fn with_no_answer_nothing_is_written_or_deleted() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    for (fault, why) in [(Fault::AllFail, NoAnswer::Failed(Some(1))), (Fault::AllTimeOut, NoAnswer::TimedOut)]
    {
        registry.fault.set(fault);
        let refused = Err(RunValueError::NoAnswer(why.clone()));
        assert_eq!(scratch.at(&registry, remove), refused);
        assert_eq!(scratch.at(&registry, register).map(|_| ()), Err(RunValueError::NoAnswer(why.clone())));
        assert_eq!(scratch.at(&registry, value).unwrap(), Value::NoAnswer(why));
    }
    assert_eq!((registry.count("add"), registry.count("delete")), (1, 0));
    assert_eq!(registry.data("tenawa"), Some(scratch.command()));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

#[test]
fn without_a_reg_exe_on_the_path_nothing_is_known() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    fs::remove_file(scratch.root.join("bin").join("reg.exe")).unwrap();
    assert_eq!(scratch.at(&registry, remove), Err(RunValueError::NoAnswer(NoAnswer::NotFound)));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

#[test]
fn what_other_programs_keep_in_the_key_is_passed_on_nowhere() {
    let (scratch, registry) = (Scratch::new(), registry());
    let mut said = Vec::new();
    let mut note =
        |what: &dyn std::fmt::Debug, words: String| said.push(format!("{what:?} {what:#?} {words}"));
    let words = |result: &Result<(), RunValueError>| {
        result.as_ref().err().map(ToString::to_string).unwrap_or_default()
    };
    // Success, with another program's value in the listing.
    let written = scratch.at(&registry, register);
    note(&written, String::new());
    note(&scratch.at(&registry, value), String::new());
    note(&scratch.at(&registry, remove), String::new());
    // A value that is not setup's, holding something of somebody's.
    registry.set("tenawa", SECRET);
    note(&scratch.at(&registry, value), String::new());
    let left = scratch.at(&registry, register).map(|_| ());
    note(&left, words(&left));
    for fault in [Fault::AllFail, Fault::AllTimeOut] {
        registry.fault.set(fault);
        let failed = scratch.at(&registry, remove).map(|_| ());
        note(&failed, words(&failed));
        note(&scratch.at(&registry, value), String::new());
    }
    // A write that fails and says why.
    registry.values.borrow_mut().remove("tenawa");
    registry.fault.set(Fault::ChangeFails);
    let refused = scratch.at(&registry, register).map(|_| ());
    assert!(refused.is_err());
    note(&refused, words(&refused));
    for text in said {
        assert!(!text.contains("SECRET"), "{text}");
    }
}

#[test]
fn a_command_longer_than_windows_runs_is_refused() {
    let (scratch, registry) = (Scratch::new(), registry());
    // A program whose command is exactly `length` long.
    let program_for = |length: usize| {
        let empty = scratch.root.join("x").join("tenawa.exe");
        let without = format!("\"{}\" serve --detach", empty.display()).encode_utf16().count();
        scratch.root.join("x".repeat(length - without + 1)).join("tenawa.exe")
    };
    let longest = program_for(MAX_COMMAND);
    scratch.program_file(&longest);
    assert_eq!(scratch.with(&registry, &longest, command).unwrap().encode_utf16().count(), 260);
    scratch.with(&registry, &longest, register).unwrap();
    let runs = registry.runs.borrow().len();
    let too_long = program_for(MAX_COMMAND + 1);
    scratch.program_file(&too_long);
    assert_eq!(scratch.with(&registry, &too_long, register).map(|_| ()), Err(RunValueError::TooLong(261)));
    assert_eq!(registry.runs.borrow().len(), runs, "nothing was run");
}

#[test]
fn a_path_that_cannot_stand_between_quotes_in_the_value_is_refused() {
    let (scratch, registry) = (Scratch::new(), registry());
    let quoted = scratch.root.join("a\"b").join("tenawa.exe");
    for program in [quoted, PathBuf::from("bin").join("tenawa.exe"), scratch.root.join("a\nb")] {
        assert_eq!(
            scratch.with(&registry, &program, register).map(|_| ()),
            Err(RunValueError::Unwritable),
            "{}",
            program.display()
        );
    }
    assert!(registry.runs.borrow().is_empty());
}

/// Windows: the answer of the computer itself, which only reads an access
/// list. Every ordinary user may add to the computer's shared data folder.
#[cfg(windows)]
#[test]
fn a_boundary_that_gives_no_answer_of_its_own_asks_the_computer() {
    struct Plain;
    impl Boundary for Plain {
        fn run(&self, _call: &Call) -> Result<Ran, RunError> {
            panic!("nothing is run here")
        }
        fn fetch(&self, _url: &str, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
            panic!("nothing is fetched here")
        }
    }
    let shared = PathBuf::from(std::env::var_os("ProgramData").unwrap());
    assert!(Plain.writable_by_others(&shared).unwrap());
}

#[test]
fn a_path_that_is_not_text_is_refused() {
    // Half of a pair of UTF-16 (Windows), a byte that is no UTF-8 (elsewhere).
    #[cfg(windows)]
    let name: std::ffi::OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x61, 0xd800]);
    #[cfg(unix)]
    let name: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(vec![0x61, 0xff]);
    let (scratch, registry) = (Scratch::new(), registry());
    let program = scratch.root.join(name).join("tenawa.exe");
    assert_eq!(scratch.with(&registry, &program, register).map(|_| ()), Err(RunValueError::Unwritable));
    assert!(registry.runs.borrow().is_empty());
}

#[test]
fn a_program_another_account_can_write_is_not_set_to_start() {
    let scratch = Scratch::new();
    for path in [scratch.program(), scratch.program().parent().unwrap().to_path_buf()] {
        let registry = registry();
        registry.writable.borrow_mut().push(path.clone());
        assert_eq!(scratch.at(&registry, register).map(|_| ()), Err(RunValueError::WritableByOthers(path)));
        assert!(registry.runs.borrow().is_empty());
        assert_eq!(scratch.recorded(), Vec::<String>::new());
    }
}

#[test]
fn when_who_can_write_the_program_cannot_be_read_it_is_not_set_to_start() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.access_unknown.set(true);
    let refused = scratch.at(&registry, register).unwrap_err();
    assert!(
        matches!(refused, RunValueError::AccessUnknown { problem: AccessProblem::Denied, .. }),
        "{refused:?}"
    );
    assert!(refused.to_string().contains("could not be read"), "{refused}");
    assert!(registry.runs.borrow().is_empty());
}

#[cfg(unix)]
#[test]
fn a_program_reached_through_a_link_is_judged_by_where_it_leads_too() {
    let (scratch, registry) = (Scratch::new(), registry());
    let real = scratch.root.join("elsewhere").join("tenawa.exe");
    scratch.program_file(&real);
    let link = scratch.root.join("linked").join("tenawa.exe");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let folder = fs::canonicalize(real.parent().unwrap()).unwrap();
    registry.writable.borrow_mut().push(folder.clone());
    assert_eq!(
        scratch.with(&registry, &link, register).map(|_| ()),
        Err(RunValueError::WritableByOthers(folder))
    );
}

#[test]
fn the_text_is_in_the_record_before_it_is_written() {
    let (scratch, registry) = (Scratch::new(), registry());
    *registry.watch.borrow_mut() = Some(scratch.record());
    scratch.at(&registry, register).unwrap();
    let seen = registry.record_at_write.borrow().clone().unwrap_or_default();
    assert!(seen.contains(&format!("run-value\t{}", scratch.command())), "{seen:?}");
}

#[test]
fn an_older_text_stays_in_the_record_until_the_new_one_is_in_place() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    let old = scratch.command();
    let moved = scratch.root.join("new").join("tenawa.exe");
    scratch.program_file(&moved);
    let new = format!("\"{}\" serve --detach", moved.display());
    registry.fault.set(Fault::ChangeFails);
    assert_eq!(
        scratch.with(&registry, &moved, register).map(|_| ()),
        Err(RunValueError::Failed(NoAnswer::Failed(Some(1))))
    );
    assert_eq!(scratch.recorded(), [old.clone(), new.clone()]);
    assert_eq!(scratch.with(&registry, &moved, value).unwrap(), Value::Ours(old));
    registry.fault.set(Fault::None);
    assert!(scratch.with(&registry, &moved, register).unwrap().wrote);
    assert_eq!(scratch.recorded(), std::slice::from_ref(&new));
    assert_eq!(registry.data("tenawa"), Some(new));
}

#[test]
fn an_older_text_stays_while_the_new_one_is_not_confirmed() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    let moved = scratch.root.join("new").join("tenawa.exe");
    scratch.program_file(&moved);
    let new = format!("\"{}\" serve --detach", moved.display());
    registry.after_the_next_change(Later::TimesOut);
    assert!(scratch.with(&registry, &moved, register).is_err());
    assert_eq!(scratch.recorded(), [scratch.command(), new]);
}

#[test]
fn a_write_that_did_not_take_is_not_reported_as_done() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.fault.set(Fault::ChangeLies);
    assert_eq!(scratch.at(&registry, register).map(|_| ()), Err(RunValueError::NotAsAsked));
}

#[test]
fn a_delete_that_did_not_take_is_not_reported_as_done() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    registry.fault.set(Fault::ChangeLies);
    assert_eq!(scratch.at(&registry, remove), Err(RunValueError::NotAsAsked));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

/// The words say that nothing happened: true only of a failure before any change.
fn claims_no_change(refused: &RunValueError) -> bool {
    let words = refused.to_string();
    words.contains("nothing was changed")
        || words.contains("could not be written")
        || words.contains("is not as it should be")
}

/// A failure that came after `reg.exe` was told to change something, whose
/// outcome is not known.
fn says_only_what_is_known(refused: &RunValueError) {
    assert!(!matches!(refused, RunValueError::NoAnswer(_) | RunValueError::NotAsAsked), "{refused:?}");
    assert!(!claims_no_change(refused), "{refused}");
}

#[test]
fn a_write_whose_check_gets_no_answer_is_not_said_to_have_changed_nothing() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.after_the_next_change(Later::TimesOut);
    let refused = scratch.at(&registry, register).unwrap_err();
    says_only_what_is_known(&refused);
    assert_eq!(refused, RunValueError::Unconfirmed(NoAnswer::TimedOut));
    assert_eq!(registry.data("tenawa"), Some(scratch.command()));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

#[test]
fn a_delete_whose_check_gets_no_answer_is_not_said_to_have_changed_nothing() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    registry.after_the_next_change(Later::TimesOut);
    let refused = scratch.at(&registry, remove).unwrap_err();
    assert_eq!(registry.count("delete"), 1, "the check that got no answer is the one after it");
    says_only_what_is_known(&refused);
    assert_eq!(refused, RunValueError::Unconfirmed(NoAnswer::TimedOut));
    assert_eq!(registry.data("tenawa"), None);
    assert_eq!(scratch.recorded(), [scratch.command()], "what setup did is not forgotten");
    // Asked again when it can be: there is nothing left to delete.
    registry.later.set(Later::AsBefore);
    assert!(!scratch.at(&registry, remove).unwrap().existed);
}

#[test]
fn a_search_that_fails_after_a_write_does_not_say_the_value_is_wrong() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.after_the_next_change(Later::SearchFails);
    let refused = scratch.at(&registry, register).unwrap_err();
    says_only_what_is_known(&refused);
    assert_eq!(refused, RunValueError::Unconfirmed(NoAnswer::Failed(Some(1))));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

#[test]
fn when_nothing_can_be_asked_after_a_write_the_value_is_not_said_to_be_wrong() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.after_the_next_change(Later::QueriesFail);
    let refused = scratch.at(&registry, register).unwrap_err();
    says_only_what_is_known(&refused);
    assert_eq!(refused, RunValueError::Unconfirmed(NoAnswer::Failed(Some(1))));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

#[test]
fn a_write_that_is_not_reported_is_not_said_to_have_failed() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.fault.set(Fault::ChangeThenTimeOut);
    let refused = scratch.at(&registry, register).unwrap_err();
    says_only_what_is_known(&refused);
    assert_eq!(refused, RunValueError::Failed(NoAnswer::TimedOut));
    assert_eq!(registry.data("tenawa"), Some(scratch.command()));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

#[test]
fn a_search_that_answers_without_the_value_after_a_write_is_an_answer() {
    let (scratch, registry) = (Scratch::new(), registry());
    registry.after_the_next_change(Later::SearchShowsOthersOnly);
    assert_eq!(scratch.at(&registry, register).map(|_| ()), Err(RunValueError::NotAsAsked));
    assert_eq!(scratch.recorded(), [scratch.command()]);
}

#[test]
fn a_record_that_cannot_be_tidied_after_a_write_still_says_that_it_was_written() {
    let (scratch, registry) = (Scratch::new(), registry());
    *registry.watch.borrow_mut() = Some(scratch.record());
    registry.fault.set(Fault::ChangeThenSpoilRecord);
    let refused = scratch.at(&registry, register).unwrap_err();
    assert!(refused.to_string().contains("was written"), "{refused}");
    assert_eq!(registry.data("tenawa"), Some(scratch.command()));
}

#[test]
fn a_record_that_cannot_be_tidied_after_a_delete_still_says_that_it_was_deleted() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    *registry.watch.borrow_mut() = Some(scratch.record());
    registry.fault.set(Fault::ChangeThenSpoilRecord);
    let refused = scratch.at(&registry, remove).unwrap_err();
    assert!(refused.to_string().contains("was deleted"), "{refused}");
    assert_eq!(registry.data("tenawa"), None);
}

#[test]
fn with_no_value_to_delete_an_untidied_record_is_not_said_as_a_delete() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    registry.values.borrow_mut().remove("tenawa");
    *registry.watch.borrow_mut() = Some(scratch.record());
    registry.fault.set(Fault::ListingSpoilsRecord);
    let refused = scratch.at(&registry, remove).unwrap_err();
    assert!(!refused.to_string().contains("was deleted"), "{refused}");
    assert_eq!(registry.count("delete"), 0);
}

#[test]
fn an_absent_value_is_nothing_to_remove_and_its_record_goes() {
    let (scratch, registry) = (Scratch::new(), registry());
    scratch.at(&registry, register).unwrap();
    registry.values.borrow_mut().remove("tenawa");
    assert_eq!(scratch.at(&registry, value).unwrap(), Value::Absent);
    assert!(!scratch.at(&registry, remove).unwrap().existed);
    assert_eq!(registry.count("delete"), 0);
    assert_eq!(scratch.recorded(), Vec::<String>::new());
}

#[test]
fn with_a_record_that_cannot_be_read_nothing_is_asked_or_changed() {
    let (scratch, registry) = (Scratch::new(), registry());
    fs::create_dir_all(scratch.record().parent().unwrap()).unwrap();
    fs::write(scratch.record(), [0xff, 0xfe, 0x00]).unwrap();
    assert!(scratch.at(&registry, value).is_err());
    for refused in [scratch.at(&registry, register).map(|_| ()), scratch.at(&registry, remove).map(|_| ())] {
        assert!(matches!(refused, Err(RunValueError::RecordUnreadable(_))), "{refused:?}");
    }
    assert!(registry.runs.borrow().is_empty());
}

#[test]
fn the_tunnel_has_no_entry_and_the_service_has_no_entry_file() {
    let (scratch, registry) = (Scratch::new(), registry());
    let tunnel = scratch.at(&registry, |place| unregister(place, EntryKind::Tunnel)).unwrap();
    assert!(!tunnel.existed && !tunnel.unloaded && !tunnel.never_loaded);
    let service = scratch.at(&registry, |place| unregister(place, EntryKind::Service));
    assert!(matches!(service, Err(AutoStartError::Unsupported)), "{service:?}");
    assert!(registry.runs.borrow().is_empty());
    assert_eq!(scratch.at(&registry, |place| undo_commands(place, EntryKind::Tunnel)), Vec::<String>::new());
    assert_eq!(
        scratch.at(&registry, |place| undo_commands(place, EntryKind::Service)),
        [format!("reg delete \"{RUN_KEY}\" /v tenawa /f")]
    );
}

// ---- finding programs

fn found(scratch: &Scratch, name: &str) -> Option<PathBuf> {
    scratch.at(&Registry::default(), |place| place.find(name))
}

#[test]
fn a_program_is_found_as_name_exe_in_the_folders_of_path_of_any_case() {
    let mut scratch = Scratch::new();
    let reg = scratch.root.join("bin").join("reg.exe");
    // As an ordinary Windows computer spells the variable.
    scratch.env = BTreeMap::from([("Path".to_string(), scratch.entry("bin"))]);
    assert_eq!(found(&scratch, "reg"), Some(reg.clone()));
    assert_eq!(found(&scratch, "reg.exe"), Some(reg.clone()));
    // A file without the ending is not the program.
    scratch.program_file(&scratch.root.join("bin").join("tar"));
    assert_eq!(found(&scratch, "tar"), None);
    // Two folders, split at `;`.
    scratch.program_file(&scratch.root.join("second").join("tailscale.exe"));
    let both = format!("{};{}", scratch.entry("bin"), scratch.entry("second"));
    scratch.env = BTreeMap::from([("pAtH".to_string(), both)]);
    assert_eq!(found(&scratch, "tailscale"), Some(scratch.root.join("second").join("tailscale.exe")));
    // With two spellings the one the engine's finder takes counts: upper case first.
    let second = scratch.entry("second");
    scratch.env.insert("PATH".to_string(), second);
    assert_eq!(found(&scratch, "reg"), None);
}

#[test]
fn a_folder_of_path_with_a_space_and_hangul_in_its_name_is_looked_in() {
    let mut scratch = Scratch::new();
    let program = scratch.root.join("프로그램 파일 (x86)").join("tailscale.exe");
    scratch.program_file(&program);
    let entry = scratch.entry("프로그램 파일 (x86)");
    scratch.env = BTreeMap::from([("Path".to_string(), entry)]);
    assert_eq!(found(&scratch, "tailscale"), Some(program));
}

#[test]
fn only_full_folders_of_path_are_looked_in() {
    let mut scratch = Scratch::new();
    // The same folder by a way that depends on the current folder.
    let here = std::env::current_dir().unwrap();
    let up: PathBuf = here.components().skip(1).map(|_| "..").collect();
    let down: PathBuf = scratch
        .root
        .join("bin")
        .components()
        .filter(|part| matches!(part, std::path::Component::Normal(_)))
        .collect();
    let relative = up.join(down);
    assert!(relative.join("reg.exe").is_file(), "{}", relative.display());
    let entry = format!("{}{MAIN_SEPARATOR}", relative.display());
    scratch.env = BTreeMap::from([("Path".to_string(), format!(".;;{entry}"))]);
    assert_eq!(found(&scratch, "reg"), None);
    // An entry in quotation marks is skipped.
    scratch.env = BTreeMap::from([("Path".to_string(), format!("\"{}\"", scratch.entry("bin")))]);
    assert_eq!(found(&scratch, "reg"), None);
    scratch.env = BTreeMap::new();
    assert_eq!(found(&scratch, "reg"), None);
}

#[test]
fn a_program_of_windows_gets_the_variables_windows_programs_need() {
    let mut scratch = Scratch::new();
    for (key, value) in [("SystemRoot", "C:\\Windows"), ("LOCALAPPDATA", "C:\\l"), ("API_TOKEN", "t")] {
        scratch.env.insert(key.to_string(), value.to_string());
    }
    scratch.env.insert("TEMP".to_string(), "C:\\t".to_string());
    scratch.env.insert("WINDIR".to_string(), "C:\\Windows".to_string());
    let registry = registry();
    scratch.at(&registry, value).unwrap();
    let env = registry.envs.borrow()[0].clone();
    assert_eq!(env.get("SystemRoot").map(String::as_str), Some("C:\\Windows"));
    assert_eq!(env.get("windir").map(String::as_str), Some("C:\\Windows"));
    assert_eq!(env.get("PATH"), Some(&scratch.entry("bin")));
    assert!(env.contains_key("LOCALAPPDATA") && env.contains_key("TEMP"));
    assert!(!env.contains_key("API_TOKEN"));
}

#[test]
fn the_variables_that_send_the_service_elsewhere_are_named_without_the_shell() {
    let mut scratch = Scratch::new();
    assert!(scratch.at(&Registry::default(), set_service_variables).is_empty());
    for key in ["SHELL", "TENAWA_DATA_DIR", "HC_SESSION", "XDG_STATE_HOME"] {
        scratch.env.insert(key.to_string(), "x".to_string());
    }
    assert_eq!(
        scratch.at(&Registry::default(), set_service_variables),
        ["TENAWA_DATA_DIR", "XDG_STATE_HOME", "HC_SESSION"]
    );
}

// ---- the engine

/// A boundary of an engine that says its version, and of nothing else.
struct Engine;

impl Boundary for Engine {
    fn run(&self, call: &Call) -> Result<Ran, RunError> {
        assert_eq!(call.program.file_name().unwrap(), "herdr-core.exe");
        assert_eq!(call.args, ["--version"]);
        ran(0, "hc 0.1.21\r\n".to_string())
    }

    fn fetch(&self, url: &str, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        panic!("`{url}` was to be fetched")
    }
}

#[test]
fn the_engine_of_windows_is_herdr_core_exe_on_the_path() {
    let scratch = Scratch::new();
    scratch.program_file(&scratch.root.join("bin").join("hc.exe"));
    assert_eq!(scratch.at(&Engine, engine_there), None);
    let engine = scratch.root.join("bin").join("herdr-core.exe");
    scratch.program_file(&engine);
    assert_eq!(scratch.at(&Engine, engine_there), Some(engine.clone()));
    let there = scratch.at(&Engine, ensure_engine).unwrap();
    assert_eq!((there.program, there.version.as_str()), (engine, "0.1.21"));
    assert!(there.on_path && !there.installed);
}

#[test]
fn with_no_engine_on_windows_nothing_is_fetched_or_written() {
    let mut scratch = Scratch::new();
    scratch.program_file(&scratch.root.join("bin").join("tar.exe"));
    scratch.env.insert("HERDR_RELEASES_URL".to_string(), "https://releases.invalid".to_string());
    let refused = scratch.at(&Engine, ensure_engine).unwrap_err();
    assert!(matches!(&refused, EngineError::NoOwnFolder), "{refused:?}");
    assert!(!scratch.root.join("data").exists() && !scratch.root.join("home").exists());
}

#[test]
fn the_herdr_app_is_not_looked_for_on_windows() {
    let scratch = Scratch::new();
    assert_eq!(scratch.at(&Registry::default(), look_for_herdr_app), HerdrApp::NotLookedFor);
}
