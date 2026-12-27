//! `tenawa uninstall`: take away what `tenawa setup` made.
//!
//! - the capture line, out of every shell start-up file;
//! - the auto-start entry (unloaded, then its file deleted);
//! - the outside address: the setting, and the tunnel when setup had
//!   turned it on (a tunnel the person made is never touched);
//! - on a computer that is joined: it leaves its main computer first, as
//!   `tenawa leave` does.
//!
//! Each of these is undone only as far as it can be: an auto-start entry
//! that cannot be unloaded keeps its file, a tunnel that cannot be turned
//! off stays in the settings, and the command says what is left, how to
//! finish it by hand, and ends with a failure. Running it again tries
//! again.
//!
//! The engine is never removed, and tenawa's own files (settings, agent
//! definitions, connections, history) stay, so that a later `tenawa setup`
//! finds them. `--purge` deletes those two folders as well, the person's
//! own agent definition files included, and still not the engine.
//!
//! **`--purge` deletes nothing unless everything before it went well.**
//! tenawa's settings and its setup record are what a later run needs to
//! take away what is still in effect (a tunnel that is still on, an entry
//! that is still loaded, a start-up file that still holds the line): with
//! any of those left, the folders stay, and the command says to run
//! `tenawa uninstall --purge` again afterwards.
//!
//! Nothing is created by uninstalling: on a computer where setup never
//! ran, it changes nothing.
//!
//! `--purge` does not delete tenawa's folders from under a service that is
//! still running. A service the auto-start entry ran ends when the entry
//! is unloaded; it is given a moment ([`GONE_LIMIT`]) to do so. A service
//! that accepts the question and does not answer it ([`STATUS_LIMIT`]) is
//! there too.
//!
//! **`--purge` holds the service lock while it deletes.** The service takes
//! its lock (`service.lock` in the data folder) before it opens its socket,
//! up to 20 s earlier, so a missing socket is no proof that no service is
//! starting. Before anything is purged, uninstall takes that same lock and
//! keeps it until the purge has returned; when it cannot, a service holds it,
//! and nothing is deleted. A service that this run stopped (its entry was
//! unloaded now) closes its socket a moment before its process lets the lock
//! go, so for that one the lock is tried again until the end of the same
//! [`GONE_LIMIT`] window it had to stop answering; anywhere else it is tried
//! once. A service that is started while uninstall holds
//! the lock ends with its "already running" message, and is started again
//! once uninstall is over. The lock file is one of the files the purge
//! deletes, in the order the store deletes them, so the lock is no longer
//! held on the file at its name once that file has gone: a service started
//! in the last moments of the purge is not kept out.
//!
//! **A setup record that cannot be read is not an empty one**: it is read
//! first, and when it is there and cannot be read, nothing at all is taken
//! away (not even leaving the main computer; no entry is unloaded, no setting
//! changed, no tunnel touched, no file or folder removed, nothing purged),
//! the command fails, and it says which file it is and how to go on.

use super::address::forget_address;
use super::background::Stopped;
use super::capture::{setting_not_off_sentence, still_there_sentence};
use super::here::{
    Here, by_hand_text, files_text, level_refusal, record_unreadable_sentence, update_settings,
};
use super::join::{is_joined, leave_main, not_told};
use super::status::shown_outside_address;
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out, said};
use crate::channel::{Client, SOCKET_FILE, ending};
use crate::lang::{Lang, Words};
use crate::ops::OP_STATUS;
use crate::service::LOCK_FILE as SERVICE_LOCK_FILE;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::json;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tenawa_agents::USER_DIR_NAME;
use tenawa_setup::autostart::{undo_commands, unregister};
use tenawa_setup::made::{self, PlacedAs, PlacedEntry};
use tenawa_setup::{
    AutoStartError, EntryKind, HerdrApp, Os, Place, PurgeError, ShellFileError, Unregistered, capture_off,
    look_for_herdr_app, purge, still_placed,
};
use tenawa_store::{Kept, Others, Purged, SETTINGS_FILE};
use tokio::time::Instant;

mod windows;

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "uninstall",
        about: Words::new(
            "Take away what setup made: the capture line, the auto-start entry, the outside address",
            "준비 명령이 만든 것을 걷어 냅니다: 붙잡기 줄, 자동 시작 등록, 바깥 주소",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            command.arg(
                Arg::new("purge").long("purge").action(ArgAction::SetTrue).help(
                    lang.pick(
                        "Also delete tenawa's data folder and config folder: settings, connections, history, and your own agent definition files. The engine is never removed",
                        "tenawa 의 자료 폴더와 설정 폴더도 지웁니다: 설정, 연결, 기록, 그리고 직접 만든 에이전트 정의 파일까지. 엔진은 지우지 않습니다",
                    )
                    .to_string(),
                ),
            )
        },
        run,
    }
}

/// How long a service is given to end once its auto-start entry was unloaded.
pub const GONE_LIMIT: Duration = Duration::from_secs(10);
/// How often it is looked at meanwhile.
const GONE_POLL: Duration = Duration::from_millis(100);
/// How long one question to the service may go unanswered. A service that
/// accepted the connection and says nothing is there: it is not asked again.
const STATUS_LIMIT: Duration = Duration::from_secs(5);

/// A service that is still there.
#[derive(Debug, PartialEq, Eq)]
struct Running {
    /// Its process id; `None` when all it said was that it is stopping or
    /// starting over (that answer carries no pid).
    pid: Option<String>,
}

/// The service that still answers on the inside channel once `limit` is
/// over; `None` as soon as none answers.
///
/// A service that refuses in words because it is stopping or starting over
/// is there: that is an answer, and the deleting that follows may not start
/// while it is. Only a connection that fails, or one that closes without an
/// answer, counts as gone. A connection that is taken and not answered
/// within [`STATUS_LIMIT`] is something that is there: the question ends
/// then (the limit lives here, not in `Client::request`, whose long tool
/// calls have none), and it is not asked again.
async fn still_running(client: &Client, limit: Duration) -> Option<Running> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let pid = match tokio::time::timeout(STATUS_LIMIT, client.request(OP_STATUS, json!({}))).await {
            Ok(Ok(status)) => Some(status["pid"].to_string()),
            Ok(Err(error)) if ending(&error).is_some() => None,
            Ok(Err(_)) => return None,
            Err(_silent) => return Some(Running { pid: None }),
        };
        if tokio::time::Instant::now() >= deadline {
            return Some(Running { pid });
        }
        tokio::time::sleep(GONE_POLL).await;
    }
}

/// What the deleting of `--purge` waits for first: the service that the entry of this run ran
/// (`unloaded`: the entry was unloaded now) gets [`GONE_LIMIT`] to stop answering, and its lock has
/// to be free by the END OF THE SAME window (the moment returned). One window for both, counted from
/// here. Where nothing was unloaded nothing is waited for: one question, one try of the lock.
async fn wait_for_the_service(client: &Client, unloaded: bool) -> (Option<Running>, Instant) {
    let limit = if unloaded { GONE_LIMIT } else { Duration::ZERO };
    let ends = Instant::now() + limit;
    (still_running(client, limit).await, ends)
}

/// What is said of a service that is still running.
fn still_running_sentence(lang: Lang, running: &Running) -> String {
    match (&running.pid, lang) {
        (Some(pid), Lang::En) => {
            format!("A tenawa service is still running (pid {pid}). Stop it: kill {pid}")
        }
        (Some(pid), Lang::Ko) => {
            format!("tenawa 서비스가 아직 켜져 있습니다 (pid {pid}). 끄려면: kill {pid}")
        }
        (None, Lang::En) => format!(
            "A tenawa service is still running: it answered that it is stopping or starting over, or it took the question and did not answer it within {} seconds. Neither gives a pid. Run this again when it has stopped.",
            STATUS_LIMIT.as_secs()
        ),
        (None, Lang::Ko) => format!(
            "tenawa 서비스가 아직 켜져 있습니다. 멈추는 중이거나 다시 짜는 중이라고 답했거나, 물음을 받고도 {} 초 안에 답하지 않았습니다. 어느 쪽도 pid 를 알려 주지 않습니다. 멈춘 뒤 이 명령을 다시 실행하세요.",
            STATUS_LIMIT.as_secs()
        ),
    }
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    // Before anything is changed or run: an elevated window (Windows).
    if let Some(refusal) = level_refusal(app.process, "uninstall", app.lang) {
        out.complain(&refusal);
        return EXIT_FAILED;
    }
    let here = match Here::of(app) {
        Ok(here) => here,
        Err(problem) => {
            out.complain(&problem);
            return EXIT_FAILED;
        }
    };
    let purging = matches.get_flag("purge");
    if here.platform.os == Os::Windows
        && let Some(refusal) = windows::refusal(app.process, app.lang)
    {
        out.complain(&refusal);
        return EXIT_FAILED;
    }
    let stop = || super::background::stop_now(app, app.lang);
    here.with(app, |place| take_away(app, place, purging, out, stop))
}

/// What is said about an auto-start entry that could not be taken away:
/// why, that running the command again tries again, and how to take it
/// away by hand (`by_hand`: the commands, each of which can be run alone).
fn entry_left_sentence(lang: Lang, error: &AutoStartError, by_hand: &[String]) -> String {
    let error = said::auto_start(lang, error);
    let by_hand = by_hand_text(lang, by_hand);
    match lang {
        Lang::En => format!(
            "{error}. Run `tenawa uninstall` again when that is fixed, or take the entry away by hand: {by_hand}"
        ),
        Lang::Ko => {
            format!(
                "{error}. 그 문제를 고친 뒤 `tenawa uninstall` 을 다시 실행하거나, 직접 걷어 내세요: {by_hand}"
            )
        }
    }
}

/// What is said about an auto-start entry (`what`: which one) that was
/// taken away: only what happened, on this kind of computer (`os`). `None`:
/// there was none, and nothing was loaded.
fn entry_gone_sentence(lang: Lang, os: Os, what: &str, file: &str, entry: &Unregistered) -> Option<String> {
    Some(match (entry.existed, entry.unloaded, entry.never_loaded, lang) {
        (false, false, _, _) => return None,
        // Linux: the unit's file was gone; systemd said that the unit was
        // active, and stopped it. Nothing was disabled or unloaded there.
        (false, true, _, Lang::En) if os == Os::Linux => {
            format!("{what}: its file was gone already; the unit was still running and was stopped.")
        }
        (false, true, _, Lang::Ko) if os == Os::Linux => {
            format!("{what}: 파일은 이미 없었습니다. 아직 돌고 있던 유닛을 멈췄습니다.")
        }
        (false, true, _, Lang::En) => {
            format!("{what}: its file was gone already; the entry was still loaded and was unloaded.")
        }
        (false, true, _, Lang::Ko) => {
            format!("{what}: 파일은 이미 없었습니다. 아직 올라가 있던 등록을 내렸습니다.")
        }
        // Linux: `systemctl --user disable --now` ended well. Nobody asked
        // whether the unit was loaded, so "unloaded" is not what is known.
        (true, true, _, Lang::En) if os == Os::Linux => format!("{what}: disabled and deleted {file}"),
        (true, true, _, Lang::Ko) if os == Os::Linux => {
            format!("{what}: 켜지도록 한 등록을 풀고 지웠습니다 {file}")
        }
        (true, true, _, Lang::En) => format!("{what}: unloaded and deleted {file}"),
        (true, true, _, Lang::Ko) => format!("{what}: 내리고 지웠습니다 {file}"),
        // Linux only: systemd could not be told; the setup record does not
        // say that setup enabled the unit (not since the entry was last
        // taken away: "never" would say more), and no link enables it now.
        (true, false, true, Lang::En) => format!(
            "{what}: deleted {file} (setup did not enable it, nothing enables it now, and systemd could not be asked)"
        ),
        (true, false, true, Lang::Ko) => format!(
            "{what}: 지웠습니다 {file} (준비 명령이 켜지도록 등록하지 않았고, 지금 그렇게 등록해 둔 것도 없습니다. systemd 에는 물어볼 수 없었습니다)"
        ),
        (true, false, false, Lang::En) => format!("{what}: deleted {file} (it was not loaded)"),
        (true, false, false, Lang::Ko) => format!("{what}: 지웠습니다 {file} (올라가 있지 않았습니다)"),
    })
}

/// What is said instead of purging when something setup made is still in
/// effect (`still`: each thing, in a few words).
fn purge_skipped_sentence(lang: Lang, still: &[String]) -> String {
    let still = still.join("; ");
    match lang {
        Lang::En => format!(
            "tenawa's folders were not deleted, because not everything setup made could be taken away ({still}): tenawa's settings and its setup record are what lets a later run take that away, so nothing of them was deleted. Finish what is said above, then run `tenawa uninstall --purge` again."
        ),
        Lang::Ko => format!(
            "tenawa 의 폴더를 지우지 않았습니다. 준비 명령이 만든 것 중 걷어 내지 못한 것이 있고 ({still}), 그것을 나중에 걷어 내려면 tenawa 의 설정과 준비 기록이 있어야 하므로 아무것도 지우지 않았습니다. 위에 적힌 대로 마무리한 뒤 `tenawa uninstall --purge` 를 다시 실행하세요."
        ),
    }
}

/// What is said about a folder nothing was deleted in: why, and which
/// entries in it are tenawa's (the ones to delete by hand). Deleting the
/// folder itself is never advised: it may be the person's own.
fn kept_sentence(lang: Lang, folder: &str, kept: &Kept) -> String {
    let (unknown, own) = (kept.unknown.join(", "), kept.own.join(", "));
    let mut text = match (&kept.not_settings, lang) {
        (Some(problem), Lang::En) => format!(
            "{folder} holds a {SETTINGS_FILE} that cannot be read as tenawa's settings ({problem}), so tenawa does not take the folder for its own, and nothing in it was deleted. If it is tenawa's, correct that file and run `tenawa uninstall --purge` again."
        ),
        (Some(problem), Lang::Ko) => format!(
            "{folder} 의 {SETTINGS_FILE} 을 tenawa 의 설정으로 읽을 수 없어 ({problem}) 이 폴더를 tenawa 의 것으로 보지 않았고, 그 안의 것은 아무것도 지우지 않았습니다. tenawa 의 것이 맞다면 그 파일을 고친 뒤 `tenawa uninstall --purge` 를 다시 실행하세요."
        ),
        (None, Lang::En) => {
            format!("{folder} holds what tenawa did not put there ({unknown}), so nothing in it was deleted.")
        }
        (None, Lang::Ko) => format!(
            "{folder} 에 tenawa 가 넣지 않은 것이 있어 ({unknown}) 그 안의 것은 아무것도 지우지 않았습니다."
        ),
    };
    if kept.not_settings.is_some() && !kept.unknown.is_empty() {
        text.push_str(&match lang {
            Lang::En => format!(" It also holds what tenawa did not put there ({unknown})."),
            Lang::Ko => format!(" tenawa 가 넣지 않은 것도 있습니다 ({unknown})."),
        });
    }
    text.push_str(&match (kept.own.is_empty(), lang) {
        (true, Lang::En) => " Nothing in it carries a name tenawa uses.".to_string(),
        (true, Lang::Ko) => " 그 안에 tenawa 가 쓰는 이름은 없습니다.".to_string(),
        (false, Lang::En) => format!(
            " What carries a name tenawa uses there: {own}. To have those gone, delete exactly those yourself; the folder and everything else in it stay yours."
        ),
        (false, Lang::Ko) => format!(
            " 그 안에서 tenawa 가 쓰는 이름: {own}. 지우려면 그것만 직접 지우세요. 폴더와 나머지는 그대로 사용자의 것입니다."
        ),
    });
    text
}

/// The service lock, held for as long as this lives (nothing, where there was
/// nothing to lock). What deletes takes it by reference, so it cannot be
/// dropped before the deleting has returned.
struct Held(#[allow(dead_code)] Option<File>);

/// Why the service lock could not be taken.
#[derive(Debug)]
enum LockProblem {
    /// Another process holds it: a service is running, or is starting.
    Held,
    /// It could not be opened or asked for.
    Io(std::io::Error),
}

/// Take the service lock of the data folder (`try_lock` on the file the
/// service locks before it opens its socket). It is held for as long as the
/// returned [`Held`] lives. Nothing is held where there is nothing to lock: no data
/// folder, or one that is no folder of its own (the purge refuses such a
/// thing in its own words), or no lock file in it (no service has ever run
/// there; uninstall makes no file in a folder that may be somebody else's,
/// so a service that starts for the first time during the purge is not
/// held off).
fn hold_service_lock(data: &Path) -> Result<Held, LockProblem> {
    match std::fs::symlink_metadata(data) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(Held(None)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Held(None)),
        Err(error) => return Err(LockProblem::Io(error)),
    }
    let file = match OpenOptions::new().write(true).open(data.join(SERVICE_LOCK_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Held(None)),
        Err(error) => return Err(LockProblem::Io(error)),
    };
    match file.try_lock() {
        Ok(()) => Ok(Held(Some(file))),
        Err(TryLockError::WouldBlock) => Err(LockProblem::Held),
        Err(TryLockError::Error(error)) => Err(LockProblem::Io(error)),
    }
}

/// Take the service lock, trying again until `ends` while somebody holds it. A service closes its
/// channel before its process lets the lock go, so one that has just stopped answering may hold it
/// for a moment longer. Anything but "held" is the answer at once; at `ends` (or when `ends` is not
/// in the future) a held lock stays [`LockProblem::Held`].
async fn hold_service_lock_until(data: &Path, ends: Instant) -> Result<Held, LockProblem> {
    loop {
        match hold_service_lock(data) {
            Err(LockProblem::Held) if Instant::now() < ends => tokio::time::sleep(GONE_POLL).await,
            answer => return answer,
        }
    }
}

/// The deleting of `--purge`: under the service lock, waited for until `ends`, and held until the
/// folders are gone. Whether it failed.
async fn purge_under_the_lock(lang: Lang, place: &Place<'_>, ends: Instant, out: &mut Out<'_>) -> bool {
    match hold_service_lock_until(&place.dirs.data, ends).await {
        Ok(held) => purge_folders(lang, place, out, &held),
        Err(problem) => {
            out.complain(&lock_sentence(lang, &problem));
            true
        }
    }
}

/// What is said when the folders are not deleted because the service lock
/// could not be taken.
fn lock_sentence(lang: Lang, problem: &LockProblem) -> String {
    match (problem, lang) {
        (LockProblem::Held, Lang::En) => "tenawa's folders were not deleted: a tenawa service holds the service lock of the data folder (it is running, or it is starting). Stop it and run `tenawa uninstall --purge` again.".to_string(),
        (LockProblem::Held, Lang::Ko) => "tenawa 의 폴더를 지우지 않았습니다. tenawa 서비스가 자료 폴더의 서비스 잠금을 쥐고 있습니다 (켜져 있거나 켜지는 중입니다). 서비스를 끄고 `tenawa uninstall --purge` 를 다시 실행하세요.".to_string(),
        (LockProblem::Io(error), Lang::En) => format!(
            "tenawa's folders were not deleted: the service lock of the data folder could not be taken, so it is not known whether a service is starting ({error}). Run `tenawa uninstall --purge` again when that is fixed."
        ),
        (LockProblem::Io(error), Lang::Ko) => format!(
            "tenawa 의 폴더를 지우지 않았습니다. 자료 폴더의 서비스 잠금을 잡지 못해 서비스가 켜지는 중인지 알 수 없습니다 ({error}). 그 문제를 고친 뒤 `tenawa uninstall --purge` 를 다시 실행하세요."
        ),
    }
}

/// Delete tenawa's two folders (what `--purge` is for) and say what became
/// of each. Whether it failed. The caller holds the service lock.
fn purge_folders(lang: Lang, place: &Place<'_>, out: &mut Out<'_>, _held: &Held) -> bool {
    let mut failed = false;
    // What the service keeps in the data folder besides the store's
    // files (its socket is made under `<socket>.new` first).
    let socket_being_made = format!("{SOCKET_FILE}.new");
    let service_files = [SOCKET_FILE, socket_being_made.as_str(), SERVICE_LOCK_FILE];
    let others = Others {
        data_files: &service_files,
        data_folders: &[],
        config_files: &[],
        agents: USER_DIR_NAME,
        last: None,
    };
    // Refused before anything was deleted, or stopped midway.
    let (purged, refused, stopped) = match purge(place, &others) {
        Ok(purged) => (purged, None, None),
        Err(PurgeError::Stopped { done, source }) => (*done, None, Some(source.to_string())),
        Err(error) => (Purged::default(), Some(said::purge(lang, &error)), None),
    };
    if !purged.agent_files.is_empty() {
        let files: Vec<String> = purged.agent_files.iter().map(|file| place.shown(file)).collect();
        out.say(&format!(
            "{} {}",
            lang.pick("Your own agent definition files: deleted", "직접 만든 에이전트 정의 파일: 지웠습니다"),
            files.join(", ")
        ));
    }
    let nothing_there =
        purged.removed.is_empty() && purged.kept.is_empty() && refused.is_none() && stopped.is_none();
    if nothing_there {
        out.say(lang.pick("tenawa's folders: there were none.", "tenawa 의 폴더: 없었습니다."));
    } else if !purged.removed.is_empty() {
        let folders: Vec<String> = purged.removed.iter().map(|folder| place.shown(folder)).collect();
        out.say(&format!(
            "{} {}",
            lang.pick("tenawa's folders: deleted", "tenawa 의 폴더: 지웠습니다"),
            folders.join(", ")
        ));
    }
    for kept in &purged.kept {
        failed = true;
        out.complain(&kept_sentence(lang, &place.shown(&kept.folder), kept));
    }
    if !purged.kept.is_empty() {
        // One folder that is kept keeps the other: the setup record in
        // the data folder is what lets a later run finish.
        out.complain(lang.pick(
            "Nothing was deleted in tenawa's other folder either. Clear up what is said above, then run `tenawa uninstall --purge` again: it deletes both.",
            "tenawa 의 다른 폴더도 지우지 않았습니다. 위에 적힌 것을 정리한 뒤 `tenawa uninstall --purge` 를 다시 실행하면 둘 다 지웁니다.",
        ));
    }
    if let Some(problem) = &refused {
        failed = true;
        out.complain(problem);
    }
    if let Some(problem) = stopped {
        failed = true;
        // What went before it stopped: the folders that went whole,
        // and the entries of a folder that is still there.
        let in_removed = |path: &PathBuf| purged.removed.iter().any(|folder| path.starts_with(folder));
        let gone: Vec<String> = purged
            .removed
            .iter()
            .chain(purged.deleted.iter().filter(|path| !in_removed(path)))
            .map(|path| place.shown(path))
            .collect();
        let gone = if gone.is_empty() { lang.pick("nothing", "없음").to_string() } else { gone.join(", ") };
        out.complain(&match lang {
            Lang::En => format!(
                "tenawa's folders could not be deleted completely: {problem}. Already deleted: {gone}. Run `tenawa uninstall --purge` again when that is fixed: it deletes the rest."
            ),
            Lang::Ko => format!(
                "tenawa 의 폴더를 끝까지 지우지 못했습니다: {problem}. 이미 지운 것: {gone}. 그 문제를 고친 뒤 `tenawa uninstall --purge` 를 다시 실행하면 나머지를 지웁니다."
            ),
        });
    }

    failed
}

/// Everything `uninstall` does once it starts. `stop` stops the service started without a window (asked on
/// Windows only).
fn take_away(
    app: &App<'_>,
    place: &Place<'_>,
    purging: bool,
    out: &mut Out<'_>,
    stop: impl FnOnce() -> Stopped,
) -> u8 {
    let lang = app.lang;
    // What setup made is remembered in the setup record. A record that is there and cannot be
    // read is not an empty one: what setup turned on is not known, so nothing is taken away
    // (not even leaving the main computer), and the command fails and says how to go on.
    if let Err(unreadable) = made::check(place) {
        out.complain(&record_unreadable_sentence(lang, place, &unreadable));
        return EXIT_FAILED;
    }
    // Whether lingering was seen turned on while setup ran: read now, before
    // `--purge` deletes the record, and said in the last line.
    let linger_note = made::linger_turned_on(place);
    // What setup created of the engine, for the same reason read now.
    let engine_placed = made::engine_placed(place);
    // What setup made that is still in effect after this run, each in a few
    // words: with any of it left, the command fails and nothing is purged.
    let mut still: Vec<String> = Vec::new();
    let mut complain = |out: &mut Out<'_>, text: &str, left: &str| {
        still.push(left.to_string());
        out.complain(text);
    };

    // A joined computer leaves its main computer first.
    if is_joined(app) {
        match leave_main(app) {
            Ok(true) => out.say(lang.pick("Left the main computer.", "대표 컴퓨터에서 떼어 냈습니다.")),
            Ok(false) => {
                out.say(lang.pick(
                    "Left the main computer (it could not be told).",
                    "대표 컴퓨터에서 떼어 냈습니다 (대표 컴퓨터에는 알리지 못했습니다).",
                ));
                out.complain(not_told(lang));
            }
            Err(problem) => complain(
                out,
                &format!("{problem} ({})", not_told(lang)),
                lang.pick(
                    "this computer is still joined to its main computer",
                    "이 컴퓨터가 아직 대표 컴퓨터에 합류해 있습니다",
                ),
            ),
        }
    }

    // (Windows has no capture: no start-up file is looked at.)
    let on_windows = place.platform.os == Os::Windows;
    if !on_windows {
        // The capture line: the setting first, so that capture is off whatever
        // happens to the files; then every start-up file on its own. (Nothing is
        // written where the setting is not on.)
        if tenawa_store::load_settings(&app.dirs.config)
            .is_ok_and(|settings| settings.capture.enabled == Some(true))
            && let Err(error) = update_settings(app, |settings| settings.capture.enabled = Some(false))
        {
            complain(
                out,
                &setting_not_off_sentence(lang, &error.to_string()),
                lang.pick(
                    "the setting `[capture] enabled` is still on",
                    "설정 `[capture] enabled` 가 아직 켜져 있습니다",
                ),
            );
        }
        let off = capture_off(place);
        if off.files.is_empty() && off.left.is_empty() {
            out.say(lang.pick(
                "Capture line: no start-up file held it.",
                "붙잡기 줄: 들어 있는 시작 파일이 없었습니다.",
            ));
        } else if !off.files.is_empty() {
            out.write(&format!(
                "{}\n{}",
                lang.pick("Capture line: taken out of", "붙잡기 줄: 다음에서 뺐습니다"),
                files_text(lang, place, &off.files)
            ));
        }
        for problem in &off.left {
            let file = problem.file().map(|file| place.shown(file)).unwrap_or_default();
            let left = match (problem, lang) {
                // No file is named: the record that names them cannot be read.
                (ShellFileError::RecordUnreadable(_), Lang::En) => {
                    "the capture line may still be in a start-up file (the setup record that names them cannot be read)".to_string()
                }
                (ShellFileError::RecordUnreadable(_), Lang::Ko) => {
                    "붙잡기 줄이 시작 파일에 아직 있을 수 있습니다 (그 파일을 적어 둔 준비 기록을 읽을 수 없습니다)".to_string()
                }
                (_, Lang::En) => format!("the capture line may still be in {file}"),
                (_, Lang::Ko) => format!("붙잡기 줄이 아직 {file} 에 있을 수 있습니다"),
            };
            complain(out, &still_there_sentence(lang, place, problem), &left);
        }
    }

    // The auto-start entry: unloaded first, and its file deleted only then. (Windows has a
    // value of the account's `Run` key and no entry: ask, stop the service, delete.)
    let mut unloaded = false;
    if on_windows {
        let taken = windows::take_auto_start(place, lang, stop);
        for line in &taken.said {
            out.say(line);
        }
        if let Some((problem, left)) = &taken.left {
            complain(out, problem, left);
        }
    } else {
        match unregister(place, EntryKind::Service) {
            Ok(entry) => {
                unloaded = entry.unloaded;
                let what = lang.pick("Auto-start entry", "자동 시작 등록");
                match entry_gone_sentence(lang, place.platform.os, what, &place.shown(&entry.file), &entry) {
                    Some(said) => out.say(&said),
                    None => {
                        out.say(lang.pick("Auto-start entry: there was none.", "자동 시작 등록: 없었습니다."))
                    }
                }
            }
            Err(error) => complain(
                out,
                &entry_left_sentence(lang, &error, &undo_commands(place, EntryKind::Service)),
                lang.pick("the auto-start entry is still there", "자동 시작 등록이 아직 남아 있습니다"),
            ),
        }
    }

    // The outside address, and the settings setup wrote for what is gone.
    // (Read again: leaving the main computer changed them. Nothing is
    // written unless there is something to take out.)
    let mut tunnel_tried = false;
    match tenawa_store::load_settings(&app.dirs.config) {
        Ok(settings) => match forget_address(app, lang, place, &settings) {
            Ok(remarks) => {
                match &settings.outside {
                    Some(outside) => out.say(&format!(
                        "{} {}",
                        lang.pick(
                            "Outside address: taken out of the settings:",
                            "바깥 주소: 설정에서 뺐습니다:"
                        ),
                        shown_outside_address(lang, &outside.address)
                    )),
                    None if remarks.is_empty() => {
                        out.say(lang.pick("Outside address: there was none.", "바깥 주소: 없었습니다."));
                    }
                    // Turned on by a run whose address never reached the settings.
                    None => out.say(lang.pick(
                        "Outside address: the settings held none; the setup record named what an earlier run had turned on:",
                        "바깥 주소: 설정에는 없었습니다. 준비 기록에 이전 실행이 켠 것이 적혀 있었습니다:",
                    )),
                }
                for remark in remarks {
                    out.say(&format!("  {remark}"));
                }
            }
            Err(problem) => {
                // What could not be turned off was said; the tunnel's entry
                // is not asked a second time in this run. (Why is not known
                // here, so only what holds in every case is claimed: it was
                // not taken away completely. It may be on, or be off with
                // only its entry's file left.)
                tunnel_tried = true;
                complain(
                    out,
                    &problem,
                    lang.pick(
                        "a tunnel setup turned on was not taken away completely",
                        "준비 명령이 켠 터널을 끝까지 걷어 내지 못했습니다",
                    ),
                );
            }
        },
        Err(error) => complain(
            out,
            &match lang {
                Lang::En => format!(
                    "the settings cannot be used, so the outside address was not looked at: {error}. Correct that file and run this again."
                ),
                Lang::Ko => format!(
                    "설정을 쓸 수 없어 바깥 주소를 확인하지 못했습니다: {error}. 그 파일을 고친 뒤 다시 실행하세요."
                ),
            },
            lang.pick(
                "the settings cannot be read, so the outside address was not looked at",
                "설정을 읽지 못해 바깥 주소를 확인하지 못했습니다",
            ),
        ),
    }
    // The tunnel's entry is setup's own, whatever the settings still say.
    if !tunnel_tried {
        match unregister(place, EntryKind::Tunnel) {
            Ok(entry) => {
                let what = lang.pick("Tunnel entry", "터널 자동 시작 등록");
                let file = place.shown(&entry.file);
                if let Some(said) = entry_gone_sentence(lang, place.platform.os, what, &file, &entry) {
                    out.say(&said);
                }
            }
            Err(error) => complain(
                out,
                &entry_left_sentence(lang, &error, &undo_commands(place, EntryKind::Tunnel)),
                lang.pick(
                    "the tunnel's auto-start entry is still there",
                    "터널 자동 시작 등록이 아직 남아 있습니다",
                ),
            ),
        }
    }

    // The service the entry ran ends with the entry: it gets a moment for
    // that. One that somebody started by hand goes on running.
    let client = app.client();
    // (On Windows the service was asked to stop above, and what came of it was said there.)
    let waited = match on_windows {
        true => Ok((None, Instant::now())),
        false => app.block_on(wait_for_the_service(&client, unloaded)),
    };
    let (running, ends) = match waited {
        Ok(waited) => waited,
        Err(_) => (None, Instant::now()),
    };
    if let Some(running) = &running {
        out.say(&still_running_sentence(lang, running));
    }

    let mut failed = !still.is_empty();
    if purging && failed {
        // The settings and the setup record are what a later run needs to
        // take away what is still in effect: nothing of them is deleted.
        out.complain(&purge_skipped_sentence(lang, &still));
    } else if purging && running.is_some() {
        // Its files are not pulled away from under a running service.
        failed = true;
        out.complain(lang.pick(
            "tenawa's folders were not deleted: the service is still running. Stop it and run `tenawa uninstall --purge` again",
            "서비스가 아직 켜져 있어 tenawa 의 폴더를 지우지 않았습니다. 서비스를 끄고 `tenawa uninstall --purge` 를 다시 실행하세요",
        ));
    } else if purging {
        // The service lock is taken before anything is deleted and held
        // until the purge has returned: a service that is starting has taken
        // it already, well before its socket is there.
        match app.block_on(purge_under_the_lock(lang, place, ends, out)) {
            Ok(purge_failed) => failed |= purge_failed,
            Err(problem) => {
                failed = true;
                out.complain(&problem);
            }
        }
    }

    // What stays is said from what is there now: true whatever happened above.
    let program = place.shown(&place.program);
    let folders: Vec<String> = [&app.dirs.config, &app.dirs.data]
        .into_iter()
        .filter(|folder| std::fs::symlink_metadata(folder).is_ok())
        .map(|folder| place.shown(folder))
        .collect();
    let mut stays =
        stays_sentence(lang, &program, &folders, super::here::in_a_package_folder(&place.program));
    if linger_note {
        stays.push_str(lang.pick(
            " Lingering for your account was turned on while tenawa setup ran (the engine's own guide says that it turns lingering on when it starts), and tenawa does not turn it off: if it is still on and you want it off, run `loginctl disable-linger`.",
            " 계정의 lingering 은 tenawa 준비 명령이 도는 사이에 켜졌고 (엔진의 안내서에 엔진이 켜질 때 lingering 을 켠다고 적혀 있습니다), tenawa 는 그것을 끄지 않습니다. 아직 켜져 있는데 끄고 싶으면 `loginctl disable-linger` 를 실행하세요.",
        ));
    }
    out.say(&stays);
    // Whose engine stays: only what setup created and is still just as it was, and only with the program.
    if let Some(said) = placed_said(lang, place, &engine_placed) {
        out.say(&said);
    }
    if failed { EXIT_FAILED } else { EXIT_OK }
}

/// What is said of the engine setup put on this computer, from the entries of the setup record. `None`
/// when nothing of it is to be said.
fn placed_said(lang: Lang, place: &Place<'_>, recorded: &[PlacedEntry]) -> Option<String> {
    let still = still_placed(recorded, place.platform.os);
    if still.is_empty() {
        return None;
    }
    let (mut folders, files): (Vec<_>, Vec<_>) =
        still.into_iter().partition(|entry| entry.was == PlacedAs::Folder);
    // The inner folder first: it has to go before the one around it is empty.
    folders.sort_by_key(|entry| std::cmp::Reverse(entry.path.components().count()));
    let shown =
        |entries: &[PlacedEntry]| entries.iter().map(|entry| place.shown(&entry.path)).collect::<Vec<_>>();
    let app = match look_for_herdr_app(place) {
        HerdrApp::Found(app) => Some(place.shown(&app)),
        HerdrApp::NotFound | HerdrApp::NotLookedFor => None,
    };
    Some(placed_sentence(lang, place.platform.os, &shown(&files), &shown(&folders), app.as_deref()))
}

/// The words for [`placed_said`]: the files and links one by one, the folders only as "if empty then",
/// and what else may use the engine (`herdr_app`: the app, where it was seen).
fn placed_sentence(
    lang: Lang,
    os: Os,
    files: &[String],
    folders: &[String],
    herdr_app: Option<&str>,
) -> String {
    let mut said = lang
        .pick(
            "tenawa setup put the engine on this computer. What it created and is still just as it was put there:",
            "tenawa 준비 명령이 이 컴퓨터에 엔진을 놓았습니다. 그때 만든 것 가운데 놓은 그대로인 것:",
        )
        .to_string();
    for file in files {
        said.push_str("\n  ");
        said.push_str(file);
    }
    let listed = folders.join(", ");
    match (folders.len(), lang) {
        (0, _) => {}
        (1, Lang::En) => said.push_str(&format!("\nand this folder, if it is empty then: {listed}.")),
        (_, Lang::En) => said.push_str(&format!("\nand these folders, if they are empty then: {listed}.")),
        (_, Lang::Ko) => said.push_str(&format!("\n그리고 그 뒤에 비어 있으면 이 폴더: {listed}.")),
    }
    said.push('\n');
    said.push_str(&match (herdr_app, lang) {
        (Some(app), Lang::En) => format!(
            "The Herdr app is on this computer ({app}) and may use this engine. Another program may too; delete these only when you know of none."
        ),
        (Some(app), Lang::Ko) => format!(
            "이 컴퓨터에 Herdr 앱({app})이 있고 이 엔진을 쓸 수 있습니다. 다른 프로그램도 쓸 수 있습니다. 쓰는 것이 없다고 알 때만 지우세요."
        ),
        (None, Lang::En) => {
            "Another program on this computer may use this engine; delete these only when you know of none."
                .to_string()
        }
        (None, Lang::Ko) => {
            "이 컴퓨터의 다른 프로그램이 이 엔진을 쓸 수 있습니다. 쓰는 것이 없다고 알 때만 지우세요.".to_string()
        }
    });
    match os {
        Os::Windows => said.push_str(lang.pick(
            " Restart the computer first: a running engine holds its files.",
            " 먼저 컴퓨터를 다시 시작하세요: 켜져 있는 엔진은 자기 파일을 쥐고 있습니다.",
        )),
        Os::MacOs => said.push_str(lang.pick(
            " Where the engine was installed as the app bundle Herdr Core.app, tenawa does not know where that bundle is: the engine's own documentation says how to remove it.",
            " 엔진을 앱 번들 Herdr Core.app 으로 설치한 경우, 그 번들이 어디 있는지는 tenawa 가 알지 못합니다. 지우는 법은 엔진의 문서를 따르세요.",
        )),
        Os::Linux => {}
    }
    said
}

/// What stays after `uninstall`, from what is there now: the engine, tenawa's folders that are
/// still there (`folders`), and the program itself. A program inside a `node_modules` folder gets
/// one more sentence that names the package manager only as an example: the path shows that one
/// put it there, not which one.
fn stays_sentence(lang: Lang, program: &str, folders: &[String], in_a_package_folder: bool) -> String {
    let mut stays = match (folders.is_empty(), lang) {
        (false, Lang::En) => format!(
            "What stays: the engine (tenawa never removes it), tenawa's own files ({}; `tenawa uninstall --purge` deletes them), and the program itself ({program}; remove it the way it was installed).",
            folders.join(" and ")
        ),
        (false, Lang::Ko) => format!(
            "남는 것: 엔진 (tenawa 는 엔진을 지우지 않습니다), tenawa 의 자료 ({}; `tenawa uninstall --purge` 로 지웁니다), 그리고 프로그램 자체 ({program}; 설치한 방법대로 지우세요).",
            folders.join(", ")
        ),
        (true, Lang::En) => format!(
            "What stays: the engine (tenawa never removes it) and the program itself ({program}; remove it the way it was installed)."
        ),
        (true, Lang::Ko) => format!(
            "남는 것: 엔진 (tenawa 는 엔진을 지우지 않습니다) 과 프로그램 자체 ({program}; 설치한 방법대로 지우세요)."
        ),
    };
    if in_a_package_folder {
        stays.push_str(lang.pick(
            " The program is inside a `node_modules` folder, where a package manager puts what it installs: now remove it with the package manager that installed it (with npm: `npm uninstall -g tenawa`).",
            " 프로그램이 `node_modules` 폴더 안에 있고, 패키지 관리자는 설치한 것을 그 폴더에 둡니다. 이제 프로그램을 설치한 패키지 관리자로 지우세요 (npm 이면 `npm uninstall -g tenawa`).",
        ));
    }
    stays
}

#[cfg(test)]
#[cfg(unix)]
mod stays_tests {
    use super::*;

    #[test]
    fn what_stays_is_said_in_both_languages_and_a_package_folder_adds_one_sentence_that_names_npm_only_as_an_example()
     {
        let folders = ["~/c".to_string(), "~/d".to_string()];
        let program = "/h/node_modules/tenawa-x/bin/tenawa";
        let said = |lang, folders: &[String], package| stays_sentence(lang, program, folders, package);
        assert_eq!(
            said(Lang::En, &folders, false),
            "What stays: the engine (tenawa never removes it), tenawa's own files (~/c and ~/d; `tenawa uninstall --purge` deletes them), and the program itself (/h/node_modules/tenawa-x/bin/tenawa; remove it the way it was installed)."
        );
        assert_eq!(
            said(Lang::Ko, &folders, false),
            "남는 것: 엔진 (tenawa 는 엔진을 지우지 않습니다), tenawa 의 자료 (~/c, ~/d; `tenawa uninstall --purge` 로 지웁니다), 그리고 프로그램 자체 (/h/node_modules/tenawa-x/bin/tenawa; 설치한 방법대로 지우세요)."
        );
        assert_eq!(
            said(Lang::En, &[], false),
            "What stays: the engine (tenawa never removes it) and the program itself (/h/node_modules/tenawa-x/bin/tenawa; remove it the way it was installed)."
        );
        assert_eq!(
            said(Lang::Ko, &[], false),
            "남는 것: 엔진 (tenawa 는 엔진을 지우지 않습니다) 과 프로그램 자체 (/h/node_modules/tenawa-x/bin/tenawa; 설치한 방법대로 지우세요)."
        );
        for (lang, extra) in [
            (
                Lang::En,
                " The program is inside a `node_modules` folder, where a package manager puts what it installs: now remove it with the package manager that installed it (with npm: `npm uninstall -g tenawa`).",
            ),
            (
                Lang::Ko,
                " 프로그램이 `node_modules` 폴더 안에 있고, 패키지 관리자는 설치한 것을 그 폴더에 둡니다. 이제 프로그램을 설치한 패키지 관리자로 지우세요 (npm 이면 `npm uninstall -g tenawa`).",
            ),
        ] {
            assert_eq!(said(lang, &folders, true), format!("{}{extra}", said(lang, &folders, false)));
            assert_eq!(said(lang, &[], true), format!("{}{extra}", said(lang, &[], false)));
        }
    }
}

#[cfg(test)]
mod placed_tests {
    use super::*;

    #[test]
    fn what_is_said_of_an_engine_setup_placed_is_what_is_true_of_each_system() {
        let files = ["~/a".to_string(), "~/b".to_string()];
        let folders = ["~/c".to_string()];
        let said = |lang, os, folders: &[String], app| placed_sentence(lang, os, &files, folders, app);
        assert_eq!(
            said(Lang::En, Os::Linux, &[], None),
            "tenawa setup put the engine on this computer. What it created and is still just as it was put there:\n  ~/a\n  ~/b\nAnother program on this computer may use this engine; delete these only when you know of none."
        );
        assert_eq!(
            said(Lang::Ko, Os::Linux, &[], None),
            "tenawa 준비 명령이 이 컴퓨터에 엔진을 놓았습니다. 그때 만든 것 가운데 놓은 그대로인 것:\n  ~/a\n  ~/b\n이 컴퓨터의 다른 프로그램이 이 엔진을 쓸 수 있습니다. 쓰는 것이 없다고 알 때만 지우세요."
        );
        assert_eq!(
            said(Lang::En, Os::Windows, &folders, None),
            "tenawa setup put the engine on this computer. What it created and is still just as it was put there:\n  ~/a\n  ~/b\nand this folder, if it is empty then: ~/c.\nAnother program on this computer may use this engine; delete these only when you know of none. Restart the computer first: a running engine holds its files."
        );
        assert_eq!(
            said(Lang::Ko, Os::Windows, &folders, None),
            "tenawa 준비 명령이 이 컴퓨터에 엔진을 놓았습니다. 그때 만든 것 가운데 놓은 그대로인 것:\n  ~/a\n  ~/b\n그리고 그 뒤에 비어 있으면 이 폴더: ~/c.\n이 컴퓨터의 다른 프로그램이 이 엔진을 쓸 수 있습니다. 쓰는 것이 없다고 알 때만 지우세요. 먼저 컴퓨터를 다시 시작하세요: 켜져 있는 엔진은 자기 파일을 쥐고 있습니다."
        );
        let two = ["~/c".to_string(), "~/d".to_string()];
        assert!(
            said(Lang::En, Os::Linux, &two, None)
                .contains("\nand these folders, if they are empty then: ~/c, ~/d.\n")
        );
        assert_eq!(
            said(Lang::En, Os::MacOs, &[], Some("/Applications/Herdr.app")),
            "tenawa setup put the engine on this computer. What it created and is still just as it was put there:\n  ~/a\n  ~/b\nThe Herdr app is on this computer (/Applications/Herdr.app) and may use this engine. Another program may too; delete these only when you know of none. Where the engine was installed as the app bundle Herdr Core.app, tenawa does not know where that bundle is: the engine's own documentation says how to remove it."
        );
        assert_eq!(
            said(Lang::Ko, Os::MacOs, &[], Some("/Applications/Herdr.app")),
            "tenawa 준비 명령이 이 컴퓨터에 엔진을 놓았습니다. 그때 만든 것 가운데 놓은 그대로인 것:\n  ~/a\n  ~/b\n이 컴퓨터에 Herdr 앱(/Applications/Herdr.app)이 있고 이 엔진을 쓸 수 있습니다. 다른 프로그램도 쓸 수 있습니다. 쓰는 것이 없다고 알 때만 지우세요. 엔진을 앱 번들 Herdr Core.app 으로 설치한 경우, 그 번들이 어디 있는지는 tenawa 가 알지 못합니다. 지우는 법은 엔진의 문서를 따르세요."
        );
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::EXIT_USAGE;
    use super::super::testing::{Scratch, process, run_line};
    use super::*;
    use crate::channel::{Ending, answer_line, refusal};
    use std::sync::atomic::Ordering;
    use tenawa_core::names::Dirs;
    use tenawa_setup::{Platform, System};

    fn refusal_line(ending: Ending) -> Option<String> {
        Some(answer_line(Err(refusal(ending))))
    }

    // The tests that ask a stand-in over a real socket run on a paused clock that ONLY [`by_hand`] moves.
    // Left to itself a paused clock jumps to the next timer whenever the runtime waits, also when it
    // waits for a socket that is about to be ready: then a question whose answer is on its way ends at
    // its limit and the service counts as silent. So the clock is held, and the stand-in says when the
    // product is waiting for time and for how long; what a test measures is then the same however
    // soon a socket is ready.

    /// How long the clock stays held at most, in real time: a test whose stand-in never says its step
    /// then fails on the timers of its own instead of hanging.
    const HELD_AT_MOST: Duration = Duration::from_secs(30);

    /// What the stand-in of a test says: the product now waits this long for time to pass.
    type Waits = tokio::sync::mpsc::UnboundedSender<Duration>;

    /// Run `asked`, moving the clock only by what the stand-in says on `waits`.
    async fn by_hand<T>(
        waits: &mut tokio::sync::mpsc::UnboundedReceiver<Duration>,
        asked: impl std::future::Future<Output = T>,
    ) -> T {
        // A blocking task that runs keeps a paused clock of tokio from moving by itself.
        let (release, held) = std::sync::mpsc::channel::<()>();
        let holding = tokio::task::spawn_blocking(move || {
            let _ = held.recv_timeout(HELD_AT_MOST);
        });
        let mut asked = std::pin::pin!(asked);
        let answer = loop {
            tokio::select! {
                biased;
                answer = &mut asked => break answer,
                // (One millisecond more: a timer fires at the next whole millisecond.)
                Some(wait) = waits.recv() => tokio::time::advance(wait + Duration::from_millis(1)).await,
            }
        };
        drop(release);
        holding.await.unwrap();
        answer
    }

    /// The stand-in of `testing::async_stand_in` (the lines of `script` in turn, then the last one
    /// again or no listener), which also says on `waits` that the product waits [`GONE_POLL`]: it
    /// does once it has let go of a connection that was answered, because its wait starts in the
    /// same step as it takes the answer.
    fn stepping_stand_in(
        socket: &Path,
        script: Vec<Option<String>>,
        repeat_last: bool,
        waits: Waits,
    ) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = seen.clone();
        tokio::spawn(async move {
            loop {
                let index = counted.load(Ordering::SeqCst);
                if index >= script.len() && !repeat_last {
                    return;
                }
                let Ok((stream, _)) = listener.accept().await else { return };
                counted.fetch_add(1, Ordering::SeqCst);
                let (read, mut write) = stream.into_split();
                let mut read = tokio::io::BufReader::new(read);
                let mut line = String::new();
                let _ = read.read_line(&mut line).await;
                if let Some(answer) = &script[index.min(script.len() - 1)] {
                    let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
                    // Until the other side has closed: it has then taken the answer.
                    let _ = read.read_to_end(&mut Vec::new()).await;
                    let _ = waits.send(GONE_POLL);
                }
            }
        });
        seen
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_says_it_is_stopping_is_waited_for_and_is_gone_when_it_stops_answering() {
        let scratch = Scratch::new("gone-after-stopping");
        let socket = scratch.0.join("s.sock");
        let (waits, mut waited) = tokio::sync::mpsc::unbounded_channel();
        // It refuses twice, then the listener is gone.
        let seen = stepping_stand_in(
            &socket,
            vec![refusal_line(Ending::Stopping), refusal_line(Ending::StartingOver)],
            false,
            waits,
        );
        let asked = tokio::time::Instant::now();
        let running = by_hand(&mut waited, still_running(&Client::at(&socket), GONE_LIMIT)).await;
        assert_eq!(running, None, "the service stopped answering");
        assert_eq!(seen.load(Ordering::SeqCst), 2, "a refusal was taken for a service that is gone");
        assert!(asked.elapsed() < GONE_LIMIT, "{:?}", asked.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_keeps_saying_it_is_stopping_is_still_running_at_the_limit() {
        let scratch = Scratch::new("refusing");
        let socket = scratch.0.join("s.sock");
        let (waits, mut waited) = tokio::sync::mpsc::unbounded_channel();
        let seen = stepping_stand_in(&socket, vec![refusal_line(Ending::Stopping)], true, waits);
        let asked = tokio::time::Instant::now();
        let running = by_hand(&mut waited, still_running(&Client::at(&socket), GONE_LIMIT)).await;
        assert_eq!(running, Some(Running { pid: None }));
        assert!(asked.elapsed() >= GONE_LIMIT, "{:?}", asked.elapsed());
        assert!(seen.load(Ordering::SeqCst) > 2, "it was not asked again and again until the limit");
        // Without a moment to wait it is one question.
        let before = seen.load(Ordering::SeqCst);
        let once = by_hand(&mut waited, still_running(&Client::at(&socket), Duration::ZERO)).await;
        assert_eq!(once, Some(Running { pid: None }));
        assert_eq!(seen.load(Ordering::SeqCst), before + 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_takes_the_question_and_never_answers_is_there_and_the_question_ends_at_its_limit()
    {
        let scratch = Scratch::new("silent");
        let socket = scratch.0.join("s.sock");
        // It accepts every connection and keeps it open, and says nothing: once it has the question,
        // what the product waits for is the limit of that question.
        let (waits, mut waited) = tokio::sync::mpsc::unbounded_channel();
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let holding = tokio::spawn(async move {
            use tokio::io::AsyncBufReadExt;
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                let mut stream = tokio::io::BufReader::new(stream);
                let _ = stream.read_line(&mut String::new()).await;
                let _ = waits.send(STATUS_LIMIT);
                held.push(stream);
            }
        });
        let asked = tokio::time::Instant::now();
        // (An outer limit, so that a question that never ends fails this test and does not hang it.)
        let client = Client::at(&socket);
        let question = tokio::time::timeout(STATUS_LIMIT * 3, still_running(&client, Duration::ZERO));
        let running = by_hand(&mut waited, question).await;
        assert_eq!(running.ok(), Some(Some(Running { pid: None })), "the question did not end by itself");
        assert!(
            asked.elapsed() >= STATUS_LIMIT && asked.elapsed() < STATUS_LIMIT * 2,
            "{:?}",
            asked.elapsed()
        );
        // It is not asked again until the moment the caller gave: silence is an answer of its own kind.
        let asked = tokio::time::Instant::now();
        let question = tokio::time::timeout(STATUS_LIMIT * 3, still_running(&client, GONE_LIMIT));
        let running = by_hand(&mut waited, question).await;
        assert_eq!(running.ok(), Some(Some(Running { pid: None })));
        assert!(asked.elapsed() < STATUS_LIMIT * 2, "{:?}", asked.elapsed());
        holding.abort();
    }

    /// tenawa's two folders in `scratch`, as a service leaves them behind: the store's files and the lock file.
    fn left_folders(scratch: &Scratch) -> Dirs {
        let dirs = Dirs { config: scratch.0.join("c"), data: scratch.0.join("d") };
        let store = tenawa_store::Store::open(&dirs).unwrap();
        store.update_settings(|_| {}).unwrap();
        std::fs::write(dirs.data.join(SERVICE_LOCK_FILE), "").unwrap();
        dirs
    }

    /// The service lock as another process holds it, until the file is dropped.
    fn held_lock(dirs: &Dirs) -> File {
        let file = OpenOptions::new().write(true).open(dirs.data.join(SERVICE_LOCK_FILE)).unwrap();
        file.try_lock().unwrap();
        file
    }

    /// The deleting step of `--purge` in `scratch`, waited for until `ends`: whether it failed, and what it said.
    async fn purge_step(scratch: &Scratch, dirs: &Dirs, ends: Instant) -> (bool, String, String) {
        let env = |_: &str| None;
        let place = Place {
            home: scratch.0.join("home"),
            env: &env,
            dirs: dirs.clone(),
            program: scratch.0.join("tenawa"),
            platform: Platform::of(std::env::consts::OS, std::env::consts::ARCH).unwrap(),
            uid: 501,
            apps_root: PathBuf::from("/"),
            boundary: &System,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let failed =
            purge_under_the_lock(Lang::En, &place, ends, &mut Out { out: &mut out, err: &mut err }).await;
        (failed, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_lock_that_is_let_go_late_but_inside_the_window_is_waited_for_and_the_folders_go() {
        let scratch = Scratch::new("lock-late");
        let dirs = left_folders(&scratch);
        let holder = held_lock(&dirs);
        let asked = Instant::now();
        let late = Duration::from_secs(3);
        let release = tokio::spawn(async move {
            tokio::time::sleep(late).await;
            drop(holder);
        });
        let (failed, out, err) = purge_step(&scratch, &dirs, asked + GONE_LIMIT).await;
        assert!(!failed && err.is_empty(), "{out}{err}");
        assert!(!dirs.data.exists() && !dirs.config.exists(), "{out}");
        assert!(asked.elapsed() >= late && asked.elapsed() < GONE_LIMIT, "{:?}", asked.elapsed());
        release.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_lock_that_stays_held_refuses_at_the_end_of_the_window_and_nothing_is_deleted() {
        let scratch = Scratch::new("lock-held");
        let dirs = left_folders(&scratch);
        let _holder = held_lock(&dirs);
        let before = (names_in(&dirs.config), names_in(&dirs.data));
        let refused = "tenawa: tenawa's folders were not deleted: a tenawa service holds the service lock of the data folder (it is running, or it is starting). Stop it and run `tenawa uninstall --purge` again.\n";
        // With nothing to wait for, one try: no time passes.
        let asked = Instant::now();
        let (failed, out, err) = purge_step(&scratch, &dirs, asked).await;
        assert_eq!((failed, out.as_str(), err.as_str()), (true, "", refused));
        assert_eq!(asked.elapsed(), Duration::ZERO);
        // With a window: the same refusal, and no later than its end.
        let (failed, out, err) = purge_step(&scratch, &dirs, asked + GONE_LIMIT).await;
        assert_eq!((failed, out.as_str(), err.as_str()), (true, "", refused));
        assert!(asked.elapsed() <= GONE_LIMIT + GONE_POLL, "{:?}", asked.elapsed());
        assert_eq!((names_in(&dirs.config), names_in(&dirs.data)), before);
    }

    #[tokio::test(start_paused = true)]
    async fn the_lock_has_the_window_of_the_service_and_no_window_where_nothing_was_unloaded() {
        let scratch = Scratch::new("one-window");
        let socket = scratch.0.join("s.sock");
        // It is stopping for thirty questions, and then it is gone: three seconds of the window.
        let (waits, mut waited) = tokio::sync::mpsc::unbounded_channel();
        let seen = stepping_stand_in(&socket, vec![refusal_line(Ending::Stopping); 30], false, waits);
        let asked = Instant::now();
        let (running, ends) = by_hand(&mut waited, wait_for_the_service(&Client::at(&socket), true)).await;
        assert_eq!(running, None);
        assert_eq!(seen.load(Ordering::SeqCst), 30);
        assert!(asked.elapsed() >= GONE_POLL * 30, "{:?}", asked.elapsed());
        assert_eq!(ends, asked + GONE_LIMIT, "the window of the lock does not start again after the wait");
        // Nothing was unloaded: one question, and nothing is left of a window.
        let socket = scratch.0.join("t.sock");
        let (waits, mut waited) = tokio::sync::mpsc::unbounded_channel();
        let seen = stepping_stand_in(&socket, vec![refusal_line(Ending::Stopping)], true, waits);
        let asked = Instant::now();
        let (running, ends) = by_hand(&mut waited, wait_for_the_service(&Client::at(&socket), false)).await;
        assert_eq!((running, ends), (Some(Running { pid: None }), asked));
        assert_eq!(seen.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn what_is_said_of_a_service_that_only_said_it_is_ending_has_no_pid_and_says_what_to_do() {
        let ending = Running { pid: None };
        let (en, ko) = (still_running_sentence(Lang::En, &ending), still_running_sentence(Lang::Ko, &ending));
        assert!(en.contains("stopping or starting over") && en.contains("Run this again"), "{en}");
        assert!(ko.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)), "{ko}");
        let there = Running { pid: Some("4242".to_string()) };
        assert!(still_running_sentence(Lang::En, &there).contains("kill 4242"));
    }

    #[test]
    fn what_is_said_about_an_entry_that_went_is_what_happened_to_it() {
        let gone = |existed: bool, unloaded: bool, never_loaded: bool| Unregistered {
            file: "/h/entry".into(),
            existed,
            unloaded,
            never_loaded,
        };
        let said = |os: Os, existed: bool, unloaded: bool, never_loaded: bool| {
            let entry = gone(existed, unloaded, never_loaded);
            entry_gone_sentence(Lang::En, os, "Auto-start entry", "~/entry", &entry)
        };
        for os in [Os::MacOs, Os::Linux] {
            assert_eq!(said(os, false, false, false), None);
        }
        // The file was gone already. macOS: launchd said that the entry was loaded, and
        // unloaded it. Linux: systemd said that the unit was active, and stopped it; nothing
        // was disabled or unloaded there.
        assert_eq!(
            said(Os::MacOs, false, true, false).as_deref(),
            Some("Auto-start entry: its file was gone already; the entry was still loaded and was unloaded.")
        );
        assert_eq!(
            said(Os::Linux, false, true, false).as_deref(),
            Some("Auto-start entry: its file was gone already; the unit was still running and was stopped.")
        );
        // macOS: launchd was asked, and said whether the entry was loaded.
        assert_eq!(
            said(Os::MacOs, true, true, false).as_deref(),
            Some("Auto-start entry: unloaded and deleted ~/entry")
        );
        // Not "unloaded" where nothing was unloaded.
        assert_eq!(
            said(Os::MacOs, true, false, false).as_deref(),
            Some("Auto-start entry: deleted ~/entry (it was not loaded)")
        );
        // Linux: `systemctl --user disable --now` ended well. Nobody asked whether the unit
        // was loaded, so it is not said to have been unloaded.
        assert_eq!(
            said(Os::Linux, true, true, false).as_deref(),
            Some("Auto-start entry: disabled and deleted ~/entry")
        );
        // Linux, systemd could not be told: what tenawa knows, and what it saw. (Not "never
        // enabled": the record says "not since the entry was last taken away".)
        assert_eq!(
            said(Os::Linux, true, false, true).as_deref(),
            Some(
                "Auto-start entry: deleted ~/entry (setup did not enable it, nothing enables it now, and systemd could not be asked)"
            )
        );
        // The same in Korean, for the tunnel's entry.
        let korean = |os: Os, existed: bool, unloaded: bool, never_loaded: bool| {
            let entry = gone(existed, unloaded, never_loaded);
            entry_gone_sentence(Lang::Ko, os, "터널 자동 시작 등록", "~/entry", &entry)
        };
        assert_eq!(
            korean(Os::MacOs, true, false, false).as_deref(),
            Some("터널 자동 시작 등록: 지웠습니다 ~/entry (올라가 있지 않았습니다)")
        );
        assert_eq!(
            korean(Os::MacOs, true, true, false).as_deref(),
            Some("터널 자동 시작 등록: 내리고 지웠습니다 ~/entry")
        );
        assert_eq!(
            korean(Os::Linux, true, true, false).as_deref(),
            Some("터널 자동 시작 등록: 켜지도록 한 등록을 풀고 지웠습니다 ~/entry")
        );
        assert_eq!(
            korean(Os::Linux, true, false, true).as_deref(),
            Some(
                "터널 자동 시작 등록: 지웠습니다 ~/entry (준비 명령이 켜지도록 등록하지 않았고, 지금 그렇게 등록해 둔 것도 없습니다. systemd 에는 물어볼 수 없었습니다)"
            )
        );
        assert_eq!(
            korean(Os::MacOs, false, true, false).as_deref(),
            Some("터널 자동 시작 등록: 파일은 이미 없었습니다. 아직 올라가 있던 등록을 내렸습니다.")
        );
        assert_eq!(
            korean(Os::Linux, false, true, false).as_deref(),
            Some("터널 자동 시작 등록: 파일은 이미 없었습니다. 아직 돌고 있던 유닛을 멈췄습니다.")
        );
    }

    #[test]
    fn commands_to_run_by_hand_can_each_be_run_alone() {
        let commands = ["launchctl bootout gui/501/tenawa.service".to_string(), "rm ~/x.plist".to_string()];
        let text = by_hand_text(Lang::En, &commands);
        assert_eq!(
            text,
            "run each command on its own:\n  launchctl bootout gui/501/tenawa.service\n  rm ~/x.plist\nWhere the first cannot be run on this computer, the last alone removes the entry: it is then gone at the next login."
        );
        assert!(!text.contains("&&"), "{text}");
        // One command stands in the sentence.
        assert_eq!(by_hand_text(Lang::En, &commands[..1]), "`launchctl bootout gui/501/tenawa.service`.");
        assert!(by_hand_text(Lang::Ko, &commands).contains("명령을 하나씩 따로 실행하세요:\n  launchctl"));
    }

    #[test]
    fn the_help_says_what_purge_deletes_and_what_it_never_does() {
        let (code, out, _) = run_line(&process(&["uninstall", "--help"]));
        assert_eq!(code, EXIT_OK);
        assert!(out.contains("--purge"), "{out}");
        assert!(out.contains("agent definition files"), "{out}");
        assert!(out.contains("engine is never removed"), "{out}");
        assert_eq!(run_line(&process(&["uninstall", "--everything"])).0, EXIT_USAGE);
    }
}

/// `uninstall --purge` on a computer of Windows: a made-up one, on every operating system.
#[cfg(test)]
mod purge_on_windows {
    use super::*;
    use crate::cli::fake_windows::Computer;
    use crate::process::Process;
    use std::fs;
    use tenawa_setup::run_value;
    use tenawa_store::Settings;

    /// A computer on which setup registered the service, with what tenawa keeps in its two folders.
    fn filled(name: &str) -> Computer {
        let mut computer = Computer::new(name);
        computer.engine_in_its_own_folder();
        computer.with(|place| {
            run_value::register(place).unwrap();
            fs::create_dir_all(&place.dirs.config).unwrap();
            fs::write(place.dirs.config.join("settings.toml"), "language = \"en\"\n").unwrap();
            for name in ["history.jsonl", "service.log", "service.lock", "connections.json"] {
                fs::write(place.dirs.data.join(name), "").unwrap();
            }
        });
        computer
    }

    /// `uninstall --purge` with a service that answers the stop with `stopped`: the exit code, what was said,
    /// what was complained of.
    fn purge(computer: &Computer, stopped: Stopped) -> (u8, String, String) {
        let process = Process::default();
        computer.with(|place| {
            let app = App {
                process: &process,
                dirs: place.dirs.clone(),
                settings: Ok(Settings::default()),
                lang: Lang::En,
                tools: crate::assemble::tool_set().unwrap(),
            };
            let (mut said, mut complained) = (Vec::new(), Vec::new());
            let mut out = Out { out: &mut said, err: &mut complained };
            let code = take_away(&app, place, true, &mut out, move || stopped);
            (code, String::from_utf8(said).unwrap(), String::from_utf8(complained).unwrap())
        })
    }

    fn gone() -> Stopped {
        Stopped::Gone("The tenawa service was told to stop.".to_string())
    }

    fn folders_are_there(computer: &Computer) -> (bool, bool) {
        computer.with(|place| {
            (
                place.dirs.data.join("history.jsonl").is_file(),
                place.dirs.config.join("settings.toml").is_file(),
            )
        })
    }

    /// An address that setup turned on and that is not seen to be off keeps tenawa's folders: the
    /// record is what lets a later run turn it off. From `setup` to `--purge` as the commands run.
    #[test]
    fn a_funnel_that_is_not_seen_to_be_off_stops_the_purge_and_goes_with_the_next_one() {
        for signed_out in [false, true] {
            let mut computer = Computer::new(if signed_out { "purge-signed-out" } else { "purge-kept" });
            computer.engine_in_its_own_folder();
            computer.with_tailscale();
            let words = ["setup", "--start-mode", "ask", "--address", "tailscale", "--language", "en"];
            let (_, said, complained) = computer.line(&words);
            assert!(computer.funnel.get() && computer.value().is_some(), "{said}{complained}");

            // The whole of `uninstall --purge`, but for the stop of a service, which is Windows' own.
            let uninstall = || {
                let process = computer.process(&["uninstall", "--purge"]);
                let dirs = process.dirs().unwrap();
                let settings = tenawa_store::load_settings(&dirs.config).map_err(|error| error.to_string());
                let tools = crate::assemble::tool_set().unwrap();
                let app = App { process: &process, dirs, settings, lang: Lang::En, tools };
                let (mut said, mut complained) = (Vec::new(), Vec::new());
                let mut out = Out { out: &mut said, err: &mut complained };
                let here = Here::of(&app).unwrap();
                let code = here.with(&app, |place| take_away(&app, place, true, &mut out, gone));
                let record = std::fs::read_to_string(app.dirs.data.join("setup-made")).ok();
                (code, String::from_utf8(said).unwrap(), String::from_utf8(complained).unwrap(), record)
            };
            if signed_out {
                computer.signed_out.set(true);
            } else {
                computer.keeps_the_funnel.set(true);
            }
            let (code, said, complained, record) = uninstall();
            assert_eq!(code, EXIT_FAILED, "{said}{complained}");
            assert!(complained.contains("were not deleted"), "{said}{complained}");
            let on = if signed_out { "may still be on" } else { "is still on" };
            assert!(complained.contains(on), "{said}{complained}");
            assert!(record.is_some_and(|record| record.contains("funnel\t443\t/")), "{complained}");
            assert!(computer.funnel.get());

            computer.signed_out.set(false);
            computer.keeps_the_funnel.set(false);
            let (code, said, complained, record) = uninstall();
            assert_eq!(code, EXIT_OK, "{said}{complained}");
            assert!(!computer.funnel.get() && record.is_none(), "{said}{complained}");
            assert!(said.contains("tenawa's folders: deleted"), "{said}{complained}");
        }
    }

    /// `uninstall`, with `--purge` or without, in a language: what was said.
    fn uninstall_saying(computer: &Computer, purging: bool, lang: Lang) -> String {
        let process = Process::default();
        computer.with(|place| {
            let app = App {
                process: &process,
                dirs: place.dirs.clone(),
                settings: Ok(Settings::default()),
                lang,
                tools: crate::assemble::tool_set().unwrap(),
            };
            let (mut said, mut complained) = (Vec::new(), Vec::new());
            let mut out = Out { out: &mut said, err: &mut complained };
            take_away(&app, place, purging, &mut out, gone);
            String::from_utf8(said).unwrap()
        })
    }

    /// What setup writes when it put the engine of this computer there; the files as a person is shown them.
    fn placed_by_setup(computer: &Computer) -> (String, String) {
        let folder = computer.engine_folder();
        let program = folder.join("herdr-core.exe");
        let entries = [
            PlacedEntry {
                path: program.clone(),
                was: PlacedAs::File {
                    sha256: tenawa_setup::engine::sha256_hex(&fs::read(&program).unwrap()),
                },
            },
            PlacedEntry { path: folder.clone(), was: PlacedAs::Folder },
        ];
        computer.with(|place| {
            made::remember_engine_placed(place, &entries).unwrap();
            (place.shown(&program), place.shown(&folder))
        })
    }

    const PLACED_WORDS: [(Lang, &str); 2] = [
        (Lang::En, "tenawa setup put the engine on this computer"),
        (Lang::Ko, "tenawa 준비 명령이 이 컴퓨터에 엔진을 놓았습니다"),
    ];

    #[test]
    fn an_engine_that_setup_placed_is_said_with_and_without_purge() {
        for purging in [false, true] {
            for (lang, words) in PLACED_WORDS {
                let computer = filled(&format!("placed-said-{purging}-{lang:?}"));
                let (program, folder) = placed_by_setup(&computer);
                // The engine's folder of records is not offered, whether it is there or not.
                let records = computer.engine_folder().parent().unwrap().parent().unwrap().join("herdr-core");
                fs::create_dir_all(&records).unwrap();
                let said = uninstall_saying(&computer, purging, lang);
                assert!(said.contains(words) && said.contains(&program) && said.contains(&folder), "{said}");
                let records = computer.with(|place| place.shown(&records));
                assert!(!said.lines().any(|line| line.trim() == records), "{purging} {lang:?}: {said}");
                let record = computer.with(|place| place.dirs.data.join("setup-made").is_file());
                assert_eq!(record, !purging, "{said}");
            }
        }
    }

    /// Nothing is claimed of an engine that setup did not place, or of one that is not as it was.
    #[test]
    fn nothing_is_said_of_who_placed_an_engine_without_the_lines_or_without_that_engine() {
        for (lang, words) in PLACED_WORDS {
            let without_line = filled(&format!("placed-no-line-{lang:?}"));
            let said = uninstall_saying(&without_line, false, lang);
            assert!(!said.contains(words), "{said}");

            let other_engine = filled(&format!("placed-other-{lang:?}"));
            let _ = placed_by_setup(&other_engine);
            fs::write(other_engine.engine_folder().join("herdr-core.exe"), "another").unwrap();
            let said = uninstall_saying(&other_engine, false, lang);
            assert!(!said.contains(words) && !said.contains("herdr-core.exe"), "{said}");
        }
    }

    #[test]
    fn with_the_service_stopped_and_the_value_gone_both_folders_go() {
        let computer = filled("purge-all");
        let (code, said, complained) = purge(&computer, gone());
        assert_eq!(code, EXIT_OK, "{said}{complained}");
        assert_eq!(computer.value(), None);
        computer.with(|place| {
            assert!(!place.dirs.data.exists() && !place.dirs.config.exists(), "{said}{complained}");
            assert!(tenawa_setup::engine_there(place).is_some(), "the engine went");
        });
        assert!(said.contains("tenawa's folders: deleted"), "{said}");
        assert!(!said.contains("--purge"), "{said}");
    }

    #[test]
    fn nothing_is_deleted_when_what_the_value_holds_is_not_known() {
        let computer = filled("purge-no-answer");
        computer.no_answer.set(true);
        let (code, said, complained) = purge(&computer, gone());
        assert_eq!(code, EXIT_FAILED, "{said}{complained}");
        assert_eq!(folders_are_there(&computer), (true, true), "{complained}");
        assert!(complained.contains("were not deleted"), "{complained}");
    }

    #[test]
    fn nothing_is_deleted_while_a_value_that_is_not_setups_stands_under_the_name() {
        let computer = filled("purge-foreign");
        computer.set("somebody's");
        let (code, _, complained) = purge(&computer, gone());
        assert_eq!(code, EXIT_FAILED, "{complained}");
        assert_eq!(folders_are_there(&computer), (true, true), "{complained}");
        assert_eq!(computer.value().as_deref(), Some("somebody's"));
    }

    #[test]
    fn nothing_is_deleted_when_the_service_could_not_be_stopped() {
        let computer = filled("purge-not-stopped");
        let (code, _, complained) = purge(&computer, Stopped::Not("It still holds the data folder.".into()));
        assert_eq!(code, EXIT_FAILED, "{complained}");
        assert_eq!(folders_are_there(&computer), (true, true), "{complained}");
        assert_eq!(computer.value(), Some(computer.command()));
    }

    #[test]
    fn nothing_is_deleted_while_a_service_of_a_window_holds_the_lock() {
        let computer = filled("purge-window");
        let lock = computer.with(|place| {
            fs::OpenOptions::new().write(true).open(place.dirs.data.join("service.lock")).unwrap()
        });
        lock.try_lock().unwrap();
        let (code, said, complained) = purge(&computer, Stopped::TakesNone);
        assert_eq!(code, EXIT_FAILED, "{said}{complained}");
        assert_eq!(folders_are_there(&computer), (true, true), "{complained}");
        assert!(
            said.contains("Ctrl+C") && complained.contains("holds the service lock"),
            "{said}{complained}"
        );
    }

    /// Also when the settings hold no address and only the setup record names the funnel.
    #[test]
    fn nothing_is_deleted_while_a_funnel_line_is_recorded_and_not_known_to_be_off() {
        for settings_name_it in [true, false] {
            let computer = filled(&format!("purge-funnel-{settings_name_it}"));
            computer.with(|place| {
                if settings_name_it {
                    let settings = "language = \"en\"\n\n[outside]\naddress = \"https://box.example.ts.net\"\nmade_by = \"tailscale\"\n";
                    fs::write(place.dirs.config.join("settings.toml"), settings).unwrap();
                }
                let record = place.dirs.data.join(tenawa_setup::made::RECORD_FILE);
                let mut text = fs::read_to_string(&record).unwrap();
                text.push_str("funnel\t443\t/\nfunnel-to\t443\t/\t8362\n");
                fs::write(record, text).unwrap();
            });
            // (There is no `tailscale` on this computer's `PATH`, so the funnel cannot be turned off.)
            let (code, said, complained) = purge(&computer, gone());
            assert_eq!(code, EXIT_FAILED, "{said}{complained}");
            assert_eq!(folders_are_there(&computer), (true, true), "{complained}");
            assert!(complained.contains("were not deleted"), "{said}{complained}");
        }
    }

    /// A record with a line nobody can understand says nothing about what setup made: nothing is taken away
    /// and nothing deleted, and the file and the line are named.
    #[test]
    fn nothing_is_deleted_when_a_line_of_the_record_cannot_be_understood() {
        let computer = filled("purge-broken-line");
        let lines = computer.with(|place| {
            let record = place.dirs.data.join(tenawa_setup::made::RECORD_FILE);
            let mut text = fs::read_to_string(&record).unwrap();
            let lines = text.lines().count() + 1;
            // (The tab of a `funnel` line is lost.)
            text.push_str("funnel 443 /\n");
            fs::write(record, text).unwrap();
            lines
        });
        let (code, said, complained) = purge(&computer, gone());
        assert_eq!(code, EXIT_FAILED, "{said}{complained}");
        assert_eq!(folders_are_there(&computer), (true, true), "{complained}");
        assert_eq!(computer.value(), Some(computer.command()), "{said}{complained}");
        assert!(complained.contains(tenawa_setup::made::RECORD_FILE), "{complained}");
        assert!(complained.contains(&format!("line {lines} of it cannot be understood")), "{complained}");
    }
}
