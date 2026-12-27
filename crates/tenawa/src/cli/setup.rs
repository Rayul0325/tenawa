//! `tenawa setup`: everything that prepares this computer, in one run.
//!
//! # The order
//!
//! At a terminal, before the first question, setup prints two short blocks
//! made from looks that run no program and change nothing: what it found
//! on this computer (an engine program, `tailscale`, `cloudflared`) and
//! what it will do whatever is answered. Then it asks, in plain words: the
//! role (is this the first computer tenawa is used on?) → the main
//! computer's address (a computer that joins) → the outside address →
//! the Cloudflare host name (when needed) → capture → the start mode. All
//! questions come before anything is changed. Then it carries things out
//! in this order: the engine (use the one that is there, or install the
//! tested version) → who starts the engine (`engine_start`) → the
//! auto-start entry of the service → the role → capture → the start mode →
//! the outside address, and ends with the report of what was done, how to
//! undo each thing, and one `Next:` line.
//!
//! # Questions and options
//!
//! Every question has an option with the same meaning, so an agent can run
//! setup with nobody there:
//!
//! | Question | Option |
//! |---|---|
//! | who starts the engine (not asked: picked from whether the Herdr app is there, once) | `--engine-start self\|external` |
//! | is this the first computer (main), or does it join one | `--role main\|member` (`--main-address`, `--host`, `--ca-file` for the join) |
//! | capture | `--capture on\|off` (`--shell`) |
//! | start mode | `--start-mode ask\|bypass` |
//! | outside address | `--address auto\|tailscale\|cloudflare\|none\|https://...` (`--cloudflare-hostname`) |
//! | language (not asked: see below) | `--language en\|ko` |
//! | the default agent (not asked) | `--default-agent <name>` |
//!
//! A question is asked only when standard input is a terminal. Otherwise
//! an answer that is missing is taken from what the settings already hold;
//! when they hold none, setup stops before it changes anything and names
//! the missing options. Without a terminal the two blocks are not printed.
//! The start mode is never required: without an answer it stays as it is
//! (it has no built-in default, and setup says when none is chosen). The
//! role, the outside address and capture are required: an empty answer
//! opens nothing.
//!
//! One look runs a program before a question: `tailscale funnel status
//! --json`, read-only, right before the outside-address question, and only
//! when that question is about to be asked of a main computer at a terminal
//! and `tailscale` is there. It tells the person that Tailscale's port 443
//! serves something else already. Nothing else is run, installed or
//! downloaded before the questions.
//!
//! # The language
//!
//! The language is not asked. It is decided once, at the top of `run`: the
//! language of `--language`; else the one the settings hold when they can
//! be read; else the one the environment setup was started in names (the
//! first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set and not empty:
//! `ko` is Korean, anything else English; settings that cannot be read
//! hold none, so it is the locale then too). In the run that carries
//! things out the decided language is also written into the settings.
//! Only setup looks at the environment; every other command reads the
//! settings.
//!
//! One rule for the whole run: every sentence setup itself writes is in
//! the decided language, also what a helper shared with another command
//! builds for it (the refusal for a shell it cannot tell, the failures
//! about `HOME`, the program file and the kind of computer) and the
//! refusal of settings that cannot be read. The one thing setup does not
//! translate, as no command does, is the text of an error that is passed
//! through: after its code (`tenawa: invalid_input: <message>` for an
//! unusable `--main-address` or `--host`), or after the colon of a
//! sentence that carries one (`the settings cannot be used: <the store's
//! error>`). A run in which EITHER of the two folders of tenawa (settings,
//! data) cannot be named (for example `HOME`, `TENAWA_DATA_DIR` and
//! `XDG_DATA_HOME` unset while the settings folder is named) never reaches
//! setup: the program refuses every command in English before any command
//! starts, whatever `--language` and the settings say.
//!
//! The default agent (the agent definition that starts when a call names
//! none) is never asked: it is set with `--default-agent`, to the name of
//! an agent definition tenawa knows (built in, or a valid file of the
//! person's own), and otherwise stays as it is. A name tenawa does not
//! know is a usage error that changes nothing.
//!
//! # Running it again
//!
//! Every step looks at what is there first: one capture line, one
//! auto-start entry, the same settings, however often setup runs. An
//! answer given before is kept and not asked again.
//!
//! # Joining
//!
//! Setup does not wait for a person at the main computer. For `--role
//! member` it does everything else and ends with the exact `tenawa join`
//! command to run; a computer that is joined already is left joined.
//!
//! # Where things are
//!
//! Here: the command, `run`, and `carry_out` with its steps in order.
//! `options.rs`, `language.rs` and `questions.rs`: what is known before
//! anything is changed. `service.rs`: the auto-start step. `outside.rs`: the
//! outside address. `report.rs`: the report, and what the other steps say.

use super::address::{forget_address, keep_address, turn_off_old};
use super::capture::{
    line_and_setting_on, on_text, setting_not_off_sentence, shell_arg, shell_for, still_there_sentence,
};
use super::here::{
    Here, address_not_taken_out, address_not_written, by_hand_text, left_in_account, left_on_sentence,
    level_refusal, maker_word, record_not_written, record_unreadable_sentence, settings_not_written,
    settings_unusable, update_settings,
};
use super::status::{EngineState, engine_now, role_label, shown_main_address, shown_outside_address};
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, EXIT_USAGE, Out, said};
use crate::lang::{Lang, Words};
use crate::ops::OP_STATUS;
use crate::upkeep::UPGRADE_HINT;
use clap::{Arg, ArgMatches};
use serde_json::json;
use std::future::Future;
use std::io::BufRead;
use std::time::Duration;
use tenawa_agents::{AgentSet, USER_DIR_NAME};
use tenawa_capture::Shell;
use tenawa_core::engine::TESTED_VERSION;
use tenawa_core::names::PROGRAM;
use tenawa_core::{EngineStart, StartMode};
use tenawa_link::{host_name, main_address};
use tenawa_setup::address::{
    cloudflare_offered, cloudflare_on, hand_made_off_by_hand, has_cloudflared, has_tailscale, off_by_hand,
    port_443_taken, shared_443, tailscale_on_telling, turn_off_again,
};
use tenawa_setup::autostart::{enable_commands, entry_name, linger, register, service_entry, undo_commands};
use tenawa_setup::engine::{RELEASES_URL, install_dir};
use tenawa_setup::made::{
    create_own_folders, engine_start_picked, forget_no_address, no_address_chosen, remember_engine_placed,
    remember_engine_start, remember_linger_turned_on, remember_no_address,
};
use tenawa_setup::{
    AddressError, AutoStartError, EngineError, EngineThere, EntryKind, Linger, Load, Made, NoAddress,
    OffFailure, Os, Place, Registered, Signature, TurnedOff, capture_off, command_folder, drop_stale_placed,
    engine_cannot_be_placed, engine_there, ensure_engine, look_for_herdr_app, npm_folder_off_path,
    outside_address, pick_engine_start,
};
use tenawa_store::{AddressSource, Language, OutsideAddress, Role, Settings, load_settings};

mod language;
mod options;
mod outside;
mod questions;
mod report;
mod service;
mod windows;

pub(super) use outside::how_to;
pub use service::ENV_SERVICE_WAIT_MS;

// What the modules above share among themselves (each begins with `use super::*`).
use language::*;
use options::*;
use outside::*;
use questions::*;
use report::*;
use service::*;

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "setup",
        about: Words::new(
            "Prepare this computer: engine, auto-start, role, capture, start mode, outside address, language",
            "이 컴퓨터를 준비합니다: 엔진, 자동 시작, 역할, 붙잡기, 시작 모드, 바깥 주소, 언어",
        ),
        hidden: false,
        args,
        run,
    }
}

/// What setup knows about this computer before it asks anything. (Only looked at: nothing is
/// run or changed for it.)
fn known_of(place: &Place<'_>) -> Known {
    Known {
        no_address_chosen: no_address_chosen(place),
        tailscale: has_tailscale(place),
        cloudflared: has_cloudflared(place),
        no_cloudflare: !cloudflare_offered(place.platform.os),
        engine_to_install: place.platform.os == Os::Windows && engine_there(place).is_none(),
    }
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    // The language of this run is decided first, so that the first line is
    // already in it. Only setup looks at the environment, and only through
    // `Process::var`.
    let var = |name: &str| app.process.var(name);
    let asked_for = matches.get_one::<String>("language").and_then(|word| language_named(word));
    let spoken = language_of_run(app.process.os() == "windows", app.lang, asked_for, &app.settings, &var);
    let lang = spoken.lang;
    // Before anything is changed or run: an elevated window (Windows).
    if let Some(refusal) = level_refusal(app.process, "setup", lang) {
        out.complain(&refusal);
        return EXIT_FAILED;
    }
    let cloudflare = app.process.os() != "windows";
    let mut options = match Options::read(matches, lang, cloudflare) {
        Ok(options) => options,
        Err(refusal) => {
            out.complain(&refusal);
            return EXIT_FAILED;
        }
    };
    // What is written into the settings when this run carries things out.
    options.language = spoken.write;
    // A default agent tenawa does not know is refused before anything is done.
    if let Some(name) = &options.default_agent
        && let Err(refusal) = known_agent(app, lang, name)
    {
        out.complain(&refusal);
        return EXIT_USAGE;
    }
    // A settings file with a mistake is never written over: it is fixed first.
    let settings = match &app.settings {
        Ok(settings) => settings,
        Err(problem) => {
            out.complain(&settings_unusable(lang, problem));
            return EXIT_FAILED;
        }
    };
    let here = match Here::of_in(app, lang) {
        Ok(here) => here,
        Err(problem) => {
            out.complain(&problem);
            return EXIT_FAILED;
        }
    };
    // What setup made is remembered in the setup record: when that file is there and cannot
    // be read, nothing is known of what setup turned on, and setup stops before it changes anything.
    if let Err(problem) = here.with(app, |place| {
        tenawa_setup::made::check(place)
            .map_err(|unreadable| record_unreadable_sentence(lang, place, &unreadable))
    }) {
        out.complain(&problem);
        return EXIT_FAILED;
    }
    let on_windows = here.platform.os == Os::Windows;
    // What Windows does not have yet, and variables a service started at sign-in would not see.
    if on_windows
        && let Some(refusal) = here.with(app, |place| windows::refusal(place, &options, settings, lang))
    {
        out.complain(&refusal);
        return EXIT_FAILED;
    }
    let known = here.with(app, known_of);
    if on_windows {
        windows::prefill(&mut options);
    }
    // What can be told already is refused before the download is named or asked about.
    if known.engine_to_install
        && let Some(error) = here.with(app, engine_cannot_be_placed)
    {
        out.complain(&format!(
            "{} {} {}",
            said::engine(lang, &error),
            windows::by_hand(lang),
            lang.pick("Nothing was changed.", "아무것도 바꾸지 않았습니다.")
        ));
        return EXIT_FAILED;
    }
    // What setup found is looked at (nothing is run for it); `ask` shows it
    // right before the first question it puts to a person, so a run with
    // nobody there does not show it, but for the download of an engine that
    // it is about to make (Windows).
    let intro = here.with(app, |place| {
        let engine = engine_there(place).map(|program| place.shown(&program));
        if on_windows {
            let asked = app.process.stdin_terminal;
            let from = windows::download_from(place, lang);
            windows::intro(lang, engine.as_deref(), &from, asked, known.tailscale)
        } else {
            intro_text(lang, engine.as_deref(), &place.shown(&install_dir(place)), known)
        }
    });
    let looks =
        Looks { intro: Some(intro), port_443: &|port| here.with(app, |place| port_443_taken(place, port)) };
    let answers = if app.process.stdin_terminal {
        let mut keyboard = std::io::stdin().lock();
        resolve(options, settings, known, lang, Some(&mut keyboard), out, looks)
    } else {
        resolve(options, settings, known, lang, None, out, looks)
    };
    let answers = match answers {
        Ok(answers) => answers,
        Err(Stop::Refused(refusal)) => {
            out.complain(&refusal);
            return EXIT_FAILED;
        }
        Err(Stop::NoEngine) => {
            out.complain(&windows::engine_missing_words(lang));
            return EXIT_FAILED;
        }
        Err(Stop::Missing(options)) => {
            out.complain(&missing_sentence(lang, &options));
            return EXIT_USAGE;
        }
    };
    here.with(app, |place| carry_out(app, place, &answers, settings, spoken, ensure_engine, out))
}

/// The engine line of the report, as far as the engine itself says it (where it is, whether this run
/// installed it and what was checked), and the way back when this run did. `at` is the program and `folder`
/// its folder, as a person is shown them.
fn engine_told(
    lang: Lang,
    engine: &EngineThere,
    at: &str,
    folder: &str,
    on_windows: bool,
) -> (String, Option<String>) {
    let mut engine_did = match (engine.installed, lang) {
        (false, Lang::En) => {
            format!("version {} is here ({at}); nothing was installed.", engine.version)
        }
        (false, Lang::Ko) => {
            format!("버전 {} 이 있습니다 ({at}). 설치하지 않았습니다.", engine.version)
        }
        (true, Lang::En) => format!(
            "version {} was installed ({at}); the download was checked against its SHA-256 first.",
            engine.version
        ),
        (true, Lang::Ko) => format!(
            "버전 {} 을 설치했습니다 ({at}). 받은 파일은 먼저 SHA-256 으로 확인했습니다.",
            engine.version
        ),
    };
    engine_did.push_str(signature_said(lang, engine.signature));
    if on_windows && engine.installed {
        engine_did.push_str(windows::checked_said(lang));
    }
    if engine.app_bundle {
        engine_did.push_str(lang.pick(
            " It was installed as the app bundle Herdr Core.app, by the build's own program (`herdr-core --hc-install-bundle`), as the engine's installer does.",
            " 빌드에 들어 있는 프로그램으로 (`herdr-core --hc-install-bundle`) 앱 번들 Herdr Core.app 으로 설치했습니다. 엔진의 설치 프로그램이 하는 것과 같습니다.",
        ));
    }
    let undo = engine.installed.then(|| {
        if on_windows {
            windows::engine_undo(lang, folder)
        } else {
            engine_undo(lang, folder, engine.app_bundle)
        }
    });
    (engine_did, undo)
}

/// What was done up to an end before the report: the engine line, when this run installed the engine.
fn say_installed(out: &mut Out<'_>, installed: Option<&str>) {
    if let Some(text) = installed {
        out.write(text);
    }
}

/// Carry out the answers, step by step, and say what was done.
fn carry_out(
    app: &App<'_>,
    place: &Place<'_>,
    answers: &Answers,
    before: &Settings,
    spoken: Spoken,
    // The engine step: [`ensure_engine`], or what a test does in its place.
    engine_step: impl FnOnce(&Place<'_>) -> Result<EngineThere, EngineError>,
    out: &mut Out<'_>,
) -> u8 {
    let lang = spoken.lang;
    // The shell is known before anything is changed.
    let shell = match answers.capture.then(|| shell_for(lang, place, answers.shell)).transpose() {
        Ok(shell) => shell,
        Err(problem) => {
            out.complain(&format!(
                "{problem}. {}",
                lang.pick("Nothing was changed.", "아무것도 바꾸지 않았습니다.")
            ));
            return EXIT_USAGE;
        }
    };
    let mut report = Report {
        lang,
        done: Vec::new(),
        failed: false,
        in_a_package_folder: super::here::in_a_package_folder(&place.program),
    };

    let on_windows = place.platform.os == Os::Windows;
    // 1. The engine. Without one that works, setup stops here.
    // (An engine that was there when it was looked for and is gone now is not downloaded unasked.)
    if on_windows
        && !answers.install_engine
        && let Some(missing) = windows::engine_missing(place, lang)
    {
        out.complain(&missing);
        return EXIT_FAILED;
    }
    // The download takes a while and nothing else is printed until the report, so it is said before it
    // begins (flushed). What becomes of it is not known yet.
    if on_windows && engine_there(place).is_none() {
        out.write(&format!("{}\n", windows::downloading_said(lang)));
    }
    let engine = match engine_step(place) {
        Ok(engine) => engine,
        Err(error @ EngineError::TooOld { .. }) => {
            let hint = if on_windows {
                lang.pick(
                    "A newer Windows build of the engine has to be put in place by hand.",
                    "새 윈도우용 엔진 빌드를 직접 놓아야 합니다.",
                )
            } else {
                lang.pick(UPGRADE_HINT, "엔진을 `hc update` 로 올리세요.")
            };
            out.complain(&format!("engine_too_old: {} {hint}", said::engine(lang, &error)));
            return EXIT_FAILED;
        }
        // Something is there: installing would put another engine next to
        // it or over it, which is not tenawa's to do.
        Err(error) if error.found().is_some() => {
            let program = error.found().map(|program| program.display().to_string()).unwrap_or_default();
            let error = said::engine(lang, &error);
            out.complain(&match lang {
                Lang::En => format!(
                    "{error} tenawa does not install an engine over a program that is there. Look at it (`{program} --version`); if it is not the engine, put the engine's folder before it on PATH. Then run `tenawa setup` again."
                ),
                Lang::Ko => format!(
                    "{error} tenawa 는 이미 있는 프로그램 위에 엔진을 설치하지 않습니다. 그 프로그램을 확인하세요 (`{program} --version`). 엔진이 아니면 PATH 에서 엔진 폴더를 그 앞에 두세요. 그다음 `tenawa setup` 을 다시 실행하세요."
                ),
            });
            return EXIT_FAILED;
        }
        // The build that was downloaded did not pass a check: it is not
        // installed, and no other way to install it is suggested.
        Err(error) if error.failed_check() => {
            out.complain(&format!(
                "{} {}",
                said::engine(lang, &error),
                lang.pick(
                    "The build did not pass this check, so setup stopped before anything of it was run.",
                    "받은 빌드가 이 확인을 통과하지 못해, 빌드의 어떤 것도 실행하지 않고 준비를 멈췄습니다."
                )
            ));
            return EXIT_FAILED;
        }
        // The engine is there: its own sentence says what to do, and no other way is advised.
        Err(error @ EngineError::Placed { .. }) => {
            // What this run put there is setup's all the same: remembered where the record can be written
            // now. (Without the lines, uninstall claims nothing.)
            if let EngineError::Placed { placed, .. } = &error {
                drop_stale_placed(place);
                let _ = create_own_folders(place).and_then(|()| remember_engine_placed(place, placed));
            }
            out.complain(&said::engine(lang, &error));
            return EXIT_FAILED;
        }
        // (The engine's installer for macOS and Linux is no way out on Windows.)
        Err(error) if on_windows => {
            out.complain(&format!("{} {}", said::engine(lang, &error), windows::by_hand(lang)));
            return EXIT_FAILED;
        }
        // No engine was found: installing it by hand is the way out.
        Err(error) => {
            out.complain(&format!(
                "{} {} `curl -fsSL {RELEASES_URL}/core/install.sh | sh`, {}",
                said::engine(lang, &error),
                lang.pick("To install the engine yourself:", "엔진을 직접 설치하려면:"),
                lang.pick("then run `tenawa setup` again.", "그다음 `tenawa setup` 을 다시 실행하세요.")
            ));
            return EXIT_FAILED;
        }
    };
    let folder = place.shown(engine.folder());
    let (mut engine_did, engine_undo) =
        engine_told(lang, &engine, &place.shown(&engine.program), &folder, on_windows);
    // Who starts the engine. An option decides, and is remembered as chosen; a
    // choice made before stays; what setup picked before (from whether the
    // Herdr app is here) is picked again. See `decide_engine_start`. It is
    // known before the engine line is written: what that line says about the
    // folder off the PATH depends on it.
    let (picked_now, herdr) = pick_engine_start(place);
    let decided = decide_engine_start(
        answers.engine_start,
        before.engine_start,
        engine_start_picked(place),
        picked_now,
    );
    let engine_start = decided.start;
    if !engine.on_path && on_windows {
        engine_did.push(' ');
        engine_did.push_str(&windows::off_path_said(lang, &place.shown(engine.folder())));
    } else if !engine.on_path {
        let folder = place.shown(engine.folder());
        // Off the PATH, the engine is in the folder setup installs into (it is
        // found on the PATH or there, nowhere else). Only when the service
        // starts the engine (`self`) does it look in that folder itself.
        engine_did.push_str(&match (engine_start, lang) {
            (EngineStart::Own, Lang::En) => format!(
                " {folder} is not on PATH. That does not stop the tenawa service from starting the engine (it looks there itself); it matters only for typing `hc` yourself: add {folder} to the PATH of your login shell for that."
            ),
            (EngineStart::Own, Lang::Ko) => format!(
                " {folder} 가 PATH 에 없습니다. 그래도 tenawa 서비스는 엔진을 켤 수 있습니다(그 폴더를 스스로 찾습니다). PATH 에 넣는 것은 `hc` 를 직접 입력하려는 경우에만 필요합니다: 그러려면 로그인 셸의 PATH 에 {folder} 를 넣으세요."
            ),
            (EngineStart::External, Lang::En) => format!(
                " {folder} is not on PATH. That matters only for typing `hc` yourself: add {folder} to the PATH of your login shell for that."
            ),
            (EngineStart::External, Lang::Ko) => format!(
                " {folder} 가 PATH 에 없습니다. `hc` 를 직접 입력하려는 경우에만 필요합니다: 그러려면 로그인 셸의 PATH 에 {folder} 를 넣으세요."
            ),
        });
    }
    report.add("Engine", "엔진", engine_did, engine_undo);
    // Should setup end before its report from here on, an engine that this run installed is still said.
    let installed_said = engine.installed.then(|| report.so_far());

    // tenawa's own folders, and what is missing above them, are made before
    // anything is written into them, and remembered as setup's: `uninstall
    // --purge` takes away exactly those again.
    if let Err(error) = create_own_folders(place) {
        say_installed(out, installed_said.as_deref());
        out.complain(&match lang {
            Lang::En => format!("tenawa's folders could not be made: {error}"),
            Lang::Ko => format!("tenawa 의 폴더를 만들지 못했습니다: {error}"),
        });
        return EXIT_FAILED;
    }

    // What setup created of the engine, for uninstall: written at once, so that a later step that fails
    // loses nothing. Lines of earlier runs that no longer hold go first.
    drop_stale_placed(place);
    if let Err(error) = remember_engine_placed(place, &engine.placed) {
        say_installed(out, installed_said.as_deref());
        out.complain(&record_not_written(lang, &error));
        return EXIT_FAILED;
    }

    // 2. Who starts the engine, and the other choices kept in the settings
    // (decided above, before the engine line, which says what it means).
    let found = windows::herdr_said(lang, &look_for_herdr_app(place));
    let why = match (decided.picked, decided.changed_from, answers.engine_start, lang) {
        (true, Some(was), _, Lang::En) => format!("picked again, it was `{}` before: {found}", was.as_str()),
        (true, Some(was), _, Lang::Ko) => {
            format!("다시 골랐습니다. 전에는 `{}` 였습니다: {found}", was.as_str())
        }
        (true, None, _, _) => found,
        (false, _, Some(_), _) => lang.pick("as asked", "옵션대로").to_string(),
        (false, _, None, _) => lang.pick("as chosen before", "전에 고른 대로").to_string(),
    };
    let written = update_settings(app, |settings| {
        settings.engine_start = Some(engine_start);
        if answers.role == Role::Main {
            settings.role = Some(Role::Main);
        }
        if let Some(mode) = answers.start_mode {
            settings.start_mode = Some(mode);
        }
        if let Some(agent) = &answers.default_agent {
            settings.default_agent = Some(agent.clone());
        }
        if let Some(language) = answers.language {
            settings.language = Some(language);
        }
    });
    let settings = match written {
        Ok(settings) => settings,
        Err(error) => {
            say_installed(out, installed_said.as_deref());
            out.complain(&settings_not_written(lang, &error));
            return EXIT_FAILED;
        }
    };
    // How it came about, so that a later run knows whether to pick again.
    if let Err(error) = remember_engine_start(place, decided.picked.then_some(engine_start)) {
        say_installed(out, installed_said.as_deref());
        out.complain(&record_not_written(lang, &error));
        return EXIT_FAILED;
    }
    let meaning = match (engine_start, lang) {
        _ if on_windows => windows::engine_start_meaning(lang, engine_start),
        (EngineStart::Own, Lang::En) => {
            "The tenawa service starts the engine when it is not running, through your login shell. It uses the `hc` that your login shell finds on its PATH; when the login shell finds none, it uses the `hc` or `herdr-core` in ~/.local/bin, where the engine is installed."
        }
        (EngineStart::Own, Lang::Ko) => {
            "엔진이 꺼져 있으면 tenawa 서비스가 로그인 셸을 통해 켭니다. 로그인 셸이 PATH 에서 찾은 `hc` 를 쓰고, 로그인 셸이 찾지 못하면 엔진을 설치하는 폴더 ~/.local/bin 의 `hc` 나 `herdr-core` 를 씁니다."
        }
        (EngineStart::External, Lang::En) => {
            "tenawa never starts the engine; until something else (the Herdr app) starts it, tenawa answers `engine_down`."
        }
        (EngineStart::External, Lang::Ko) => {
            "tenawa 는 엔진을 켜지 않습니다. 다른 것(Herdr 앱)이 켤 때까지 tenawa 는 `engine_down` 으로 답합니다."
        }
    };
    let other = match engine_start {
        EngineStart::Own => EngineStart::External,
        EngineStart::External => EngineStart::Own,
    };
    let mut engine_start_did = format!("{} ({why}). {meaning}", engine_start.as_str());
    // A choice of `self` on a computer with the Herdr app, which starts the
    // engine itself: said plainly, every run.
    if let (EngineStart::Own, false, Some(app)) = (engine_start, decided.picked, &herdr) {
        engine_start_did.push_str(&match lang {
            Lang::En => format!(
                " WARNING: the Herdr app is on this computer ({}) and starts the engine itself, yet `self` was chosen: tenawa will start the engine too, on a computer with the Herdr app. To leave it to the Herdr app: `{PROGRAM} setup --engine-start external`.",
                app.display()
            ),
            Lang::Ko => format!(
                " 주의: 이 컴퓨터에는 엔진을 스스로 켜는 Herdr 앱이 있는데 ({}) `self` 를 골랐습니다. Herdr 앱이 있는 컴퓨터에서 tenawa 도 엔진을 켭니다. Herdr 앱에 맡기려면: `{PROGRAM} setup --engine-start external`.",
                app.display()
            ),
        });
    }
    report.add(
        "Engine start",
        "엔진 켜기",
        engine_start_did,
        Some(format!("{PROGRAM} setup --engine-start {}", other.as_str())),
    );

    // 3. The auto-start entry. Lingering is read before the entry is
    // registered and again after the wait for the service (read only: setup
    // never turns it on or off; the engine's own guide says that the
    // engine turns it on when it starts).
    if on_windows {
        let step = windows::auto_start(place, lang, || super::background::start_now(app, lang));
        report.failed |= step.failed;
        report.add("Auto-start", "자동 시작", step.did, step.undo);
    } else {
        let (registration, linger_seen) = linger_around(place, || {
            let registered = register(place, &service_entry(place))?;
            // Whether it runs is said only when it is known: a service answers.
            let watched = watch_service(app, &registered, engine_start == EngineStart::Own);
            Ok::<_, AutoStartError>((registered, watched))
        });
        match registration {
            Ok((registered, watched)) => {
                autostart_step(
                    &mut report,
                    place.platform.os,
                    &place.shown(&registered.file),
                    // (Each can be run alone: where the first cannot be, the second still removes the file.)
                    undo_commands(place, EntryKind::Service).join("; "),
                    &registered,
                    watched,
                    linger_seen,
                );
            }
            Err(error) => {
                report.failed = true;
                let did = format!("{} {}", lang.pick("FAILED:", "실패:"), said::auto_start(lang, &error));
                report.add("Auto-start", "자동 시작", did, None);
            }
        }
    }

    // 4. The role.
    let joined = settings.role == Some(Role::Member);
    let (role_did, role_undo) = match (answers.role, joined) {
        (Role::Main, _) if on_windows => (windows::role_said(lang).to_string(), None),
        (Role::Main, _) => (
            lang.pick(
                "main: this is the main computer. Other computers join it with `tenawa join <its outside address>`.",
                "main: 이 컴퓨터가 대표 컴퓨터입니다. 다른 컴퓨터는 `tenawa join <이 컴퓨터의 바깥 주소>` 로 합류합니다.",
            )
            .to_string(),
            None,
        ),
        (Role::Member, true) => {
            let main = settings.main_address.as_deref().and_then(shown_main_address);
            (
                match lang {
                    Lang::En => format!(
                        "member: already joined to {}; it was not joined again.",
                        main.unwrap_or("a main computer")
                    ),
                    Lang::Ko => format!(
                        "member: 이미 {} 합류해 있습니다. 다시 합류하지 않았습니다.",
                        main.map_or_else(|| "대표 컴퓨터에".to_string(), |address| format!("{address} 에"))
                    ),
                },
                Some(format!("{PROGRAM} leave")),
            )
        }
        (Role::Member, false) => {
            // Nothing was joined, so there is nothing to undo yet.
            (not_joined_said(lang, &join_command(answers)), None)
        }
    };
    report.add("Role", "역할", role_did, role_undo);

    // 5. Capture. (On Windows no start-up file is looked at and no setting changed.)
    let captured = match shell {
        _ if on_windows => Ok((windows::capture_said(lang).to_string(), None)),
        // The line and the setting: both, or neither.
        Some(shell) => line_and_setting_on(app, place, shell, lang).map(|done| {
            // (The way back is the report's own line.)
            let did = on_text(lang, place, &done, false).trim_end().replace('\n', "\n   ");
            (did, Some(format!("{PROGRAM} capture off")))
        }),
        None => {
            // The setting first: whatever happens to the files, capture is off.
            let written = update_settings(app, |settings| settings.capture.enabled = Some(false));
            let off = capture_off(place);
            let did = capture_off_did(lang, off.files.len(), !off.left.is_empty());
            let mut left: Vec<String> =
                off.left.iter().map(|problem| still_there_sentence(lang, place, problem)).collect();
            if let Err(error) = written {
                left.insert(0, format!("{}.", setting_not_off_sentence(lang, &error.to_string())));
            }
            if left.is_empty() {
                Ok((did, Some(format!("{PROGRAM} capture on"))))
            } else {
                Err(format!("{did} {}", left.join(" ")))
            }
        }
    };
    match captured {
        Ok((did, undo)) => report.add("Capture", "붙잡기", did, undo),
        Err(problem) => {
            report.failed = true;
            report.add("Capture", "붙잡기", format!("{} {problem}", lang.pick("FAILED:", "실패:")), None);
        }
    }

    // 6. The start mode.
    let (mode_did, mode_undo) = match settings.start_mode {
        Some(mode) => (mode.as_str().to_string(), None),
        None => (
            lang.pick(
                "not chosen. There is no built-in start mode: until one is chosen, `start_session` has to say `bypass` itself in each call, and `new_project` and `new_branch`, which have no such input, are refused.",
                "고르지 않았습니다. 박혀 있는 시작 모드는 없습니다. 고를 때까지 `start_session` 은 호출마다 `bypass` 를 직접 적어야 하고, 그런 입력이 없는 `new_project` 와 `new_branch` 는 거절됩니다.",
            )
            .to_string(),
            Some(format!("{PROGRAM} setup --start-mode ask|bypass")),
        ),
    };
    report.add("Start mode", "시작 모드", mode_did, mode_undo);

    // The default agent (never asked).
    let choose_agent = Some(format!("{PROGRAM} setup --default-agent <name>"));
    let (agent_did, agent_undo) = match &settings.default_agent {
        Some(name) if AgentSet::load(&app.dirs.config.join(USER_DIR_NAME)).get(name).is_some() => {
            (name.clone(), None)
        }
        // Chosen before, but its definition is gone (a file deleted or broken).
        Some(name) => (
            match lang {
                Lang::En => format!(
                    "{name}, but tenawa knows no agent definition of that name now (`tenawa agents` says why): a call that names no agent fails until it is there again or another default is chosen."
                ),
                Lang::Ko => format!(
                    "{name}. 하지만 지금 tenawa 는 그런 이름의 에이전트 정의를 모릅니다 (`tenawa agents` 가 이유를 보여 줍니다). 다시 생기거나 다른 기본 에이전트를 고를 때까지 에이전트를 정하지 않은 호출은 실패합니다."
                ),
            },
            choose_agent,
        ),
        None => (
            lang.pick(
                "not chosen. Until one is chosen, every call that starts an agent has to name it (`agent`).",
                "고르지 않았습니다. 고를 때까지는 에이전트를 시작하는 호출마다 `agent` 를 직접 적어야 합니다.",
            )
            .to_string(),
            choose_agent,
        ),
    };
    report.add("Default agent", "기본 에이전트", agent_did, agent_undo);

    // 7. The outside address.
    let (address_did, address_undo, address_failed) = address_step(app, place, answers, &settings, lang);
    report.failed |= address_failed;
    // Said only where there is an address (read from the settings the step wrote) and the step did
    // not fail: it is the one to give a chat app.
    let address_did = if !address_failed && has_usable_address(app) {
        format!("{address_did}{}", mcp_address_clause(lang))
    } else {
        address_did
    };
    report.add("Outside address", "바깥 주소", address_did, address_undo);

    // 8. The language (not asked: see `decide_language`).
    report.add("Language", "언어", language_said(lang, spoken.from), None);
    // 9. Windows, installed with npm: whether a new window will find the command at all.
    let variable = |name: &str| app.process.var_of_any_case(name);
    if let Some(folder) = npm_folder_off_path(place, &variable) {
        let (what, how) =
            super::here::command_off_path_words(lang, &command_folder(place, &variable, &folder));
        report.add("Command", "명령 찾기", format!("{what} {how}"), None);
    }

    out.write(&report.text());
    // Where to go from here: said with and without a terminal, last on
    // standard output. A run that ended early said what to do already.
    let next = next_step(
        report.failed,
        answers.role,
        settings.role == Some(Role::Member),
        &join_command(answers),
        has_usable_address(app),
    );
    out.write(&next.text(lang));
    if report.failed {
        out.complain(lang.pick(
            "a step failed (marked FAILED above); the others were carried out. Run `tenawa setup` again when it is fixed",
            "실패한 단계가 있습니다 (위에 실패로 표시). 나머지는 마쳤습니다. 고친 뒤 `tenawa setup` 을 다시 실행하세요",
        ));
        return EXIT_FAILED;
    }
    EXIT_OK
}

/// Who starts the engine, and how that came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EngineStartDecision {
    start: EngineStart,
    /// Picked by setup from whether the Herdr app is here (`picked_now`),
    /// not chosen by the person.
    picked: bool,
    /// What it was before, when picking again changed it.
    changed_from: Option<EngineStart>,
}

/// Decide who starts the engine. `option` is `--engine-start` of this run,
/// `before` the value in the settings, `picked_before` the value setup
/// picked itself last time (from the setup record), `picked_now` what
/// setup picks today.
///
/// - An option decides, and is chosen.
/// - A value setup picked itself, and still in the settings as it was, is
///   picked again: the Herdr app may have come or gone since.
/// - Any other value stays: one given as an option before, one written
///   into the settings file by hand, one the record knows nothing about.
///   Setup never overrides what it does not know it picked itself.
/// - A computer with no value yet gets one picked.
fn decide_engine_start(
    option: Option<EngineStart>,
    before: Option<EngineStart>,
    picked_before: Option<EngineStart>,
    picked_now: EngineStart,
) -> EngineStartDecision {
    let pick = |changed_from| EngineStartDecision { start: picked_now, picked: true, changed_from };
    match (option, before) {
        (Some(chosen), _) => EngineStartDecision { start: chosen, picked: false, changed_from: None },
        (None, None) => pick(None),
        (None, Some(was)) if picked_before == Some(was) => pick((was != picked_now).then_some(was)),
        (None, Some(kept)) => EngineStartDecision { start: kept, picked: false, changed_from: None },
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests;
