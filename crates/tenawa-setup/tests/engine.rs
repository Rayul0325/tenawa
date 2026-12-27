#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The engine step: use what is there, refuse what is too old, install the
//! tested version only after checking what was downloaded, and put it in
//! place the way the engine's own installer lays it out. Every "engine"
//! here is a stand-in inside a scratch folder; no real engine is asked,
//! started or installed, and no script is run.

mod support;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use support::{Fake, Scratch, failed, mode_of, said, write_program};
use tenawa_core::EngineStart;
use tenawa_core::engine::TESTED_VERSION;
use tenawa_setup::EngineThere;
use tenawa_setup::boundary::{file_url, is_program};
use tenawa_setup::engine::{
    RELEASES_ENV, RELEASES_URL, herdr_app, install_dir, installs_app_bundle, sha256_hex,
};
use tenawa_setup::made::{PlacedAs, PlacedEntry, engine_placed, remember_engine_placed};
use tenawa_setup::{
    Call, EngineError, Os, Ran, RunError, Signature, System, drop_stale_placed, engine_there, ensure_engine,
    pick_engine_start, still_placed,
};

const BUILD: &[u8] = b"\x1f\x8bthe engine build, as the release server has it";

/// What the build's program says when it is asked for its version.
const ENGINE: &str = "#!/bin/sh\necho 'hc 0.1.21'\n";

/// The code requirement the engine's installer gives `codesign` for a
/// build from its own releases address (`releases.herdr.dev/core/install.sh`).
const SIGNED_BY_HERDR: &str = "=identifier \"dev.herdr.core\" and anchor apple generic and certificate leaf[subject.OU] = \"2W9652Q7QR\"";

fn manifest(version: &str, target: &str, url: &str, sha256: &str) -> String {
    format!(
        "{{\n  \"version\": \"{version}\",\n  \"{target}\": {{ \"url\": \"{url}\", \"sha256\": \"{sha256}\" }}\n}}\n"
    )
}

/// Put the release list and the build where the fake's "release server"
/// has them (for a Mac with Apple silicon).
fn publish(fake: &Fake<'_>, releases: &str, sha256: &str) {
    publish_for(fake, releases, sha256, "macos-aarch64");
}

/// The same for the build of `target`.
fn publish_for(fake: &Fake<'_>, releases: &str, sha256: &str, target: &str) {
    let build_url = format!("{releases}/core/{TESTED_VERSION}/hc-{target}.tar.gz");
    fake.serve(
        &format!("{releases}/core/{TESTED_VERSION}/manifest.json"),
        manifest(TESTED_VERSION, target, &build_url, sha256).as_bytes(),
    );
    fake.serve(&build_url, BUILD);
}

/// The programs an install reaches through the scratch `PATH`: what unpacks
/// the build and, on macOS, what checks its signature.
fn install_programs(scratch: &Scratch) {
    for name in ["tar", "codesign"] {
        scratch.stand_in(name);
    }
}

/// What `tar -xzf <build> -C <folder>` leaves in the folder, as far as
/// setup sees it: the engine program and, `with_app_bundle`, the app bundle
/// with the engine program in it.
fn unpacked(call: &Call, with_app_bundle: bool) -> Ran {
    let folder = PathBuf::from(&call.args[3]);
    write_program(&folder.join("herdr-core"), ENGINE);
    if with_app_bundle {
        write_program(&folder.join("Herdr Core.app/Contents/MacOS/herdr-core"), ENGINE);
    }
    said("")
}

/// What the build's own `--hc-install-bundle <program> <target>` does, as
/// far as setup can see it: the engine program is at `<target>` afterwards.
fn bundle_installed(call: &Call) -> Ran {
    fs::copy(&call.args[1], &call.args[2]).unwrap();
    said("")
}

/// A whole install as it goes when every step is well: `tar` unpacks a
/// build (`with_app_bundle` or not), `codesign` finds the bundle signed,
/// the build's program answers its version, its `--hc-install-bundle`
/// installs, and the installed engine answers its version.
fn all_well(with_app_bundle: bool) -> impl Fn(&str, &Call) -> Result<Ran, RunError> {
    move |line, call| match line {
        line if line.starts_with("tar ") => Ok(unpacked(call, with_app_bundle)),
        line if line.starts_with("codesign ") => Ok(said("")),
        line if line.starts_with("herdr-core --hc-install-bundle ") => Ok(bundle_installed(call)),
        "herdr-core --version" | "hc --version" => Ok(said("hc 0.1.21\n")),
        other => panic!("unexpected: {other}"),
    }
}

/// The user id of a person who is not root (the app bundle is installed
/// for such a person only), whoever runs the tests.
const NOT_ROOT: u32 = 501;

/// tenawa's folder where a build is checked and unpacked.
fn stage(scratch: &Scratch) -> PathBuf {
    scratch.dirs().data.join("engine-install")
}

#[test]
fn an_engine_that_is_there_is_used_as_it_is() {
    let scratch = Scratch::new();
    let engine = scratch.stand_in("hc");
    let fake = Fake::new(|line, _| match line {
        "hc --version" => Ok(said("hc 0.1.21\n")),
        other => panic!("unexpected: {other}"),
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let there = ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap();
    assert_eq!((there.program.clone(), there.version.as_str()), (engine, "0.1.21"));
    assert!(!there.installed && there.on_path);
    assert_eq!(there.folder(), scratch.bin());
    // It was asked for its version, the one question that starts no engine, and nothing else.
    assert_eq!(fake.runs(), ["hc --version"]);
    assert_eq!(fake.calls.borrow()[0].program, scratch.bin().join("hc"), "found through the scratch PATH");
    assert!(fake.fetched.borrow().is_empty(), "nothing is downloaded when an engine is there");
    assert!(!install_dir(&scratch.place(&lookup, &fake, Os::MacOs)).exists());
}

#[test]
fn a_program_named_hc_that_is_not_the_engine_is_said_to_be_that() {
    let scratch = Scratch::new();
    scratch.stand_in("hc");
    let answers = [said("herbstclient 0.9.5\n"), said(""), said("hc\n")];
    for answer in answers {
        let fake = Fake::new(|_, _| Ok(answer.clone()));
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let stopped = ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap_err();
        assert!(matches!(stopped, EngineError::NotTheEngine { .. }), "{stopped:?}");
        assert!(fake.fetched.borrow().is_empty());
    }
    // One that cannot be asked at all.
    let fake = Fake::new(|_, _| Ok(failed(126, "permission denied\n")));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let stopped = ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap_err();
    assert!(
        matches!(&stopped, EngineError::NoAnswer { problem, .. } if problem == "permission denied"),
        "{stopped:?}"
    );
}

#[test]
fn an_engine_that_is_installed_but_not_on_path_is_not_installed_over() {
    for name in ["hc", "herdr-core"] {
        let scratch = Scratch::new();
        let installed = scratch.home().join(".local").join("bin").join(name);
        write_program(&installed, "#!/bin/sh\n");
        install_programs(&scratch);
        let fake = Fake::new(|line, _| match line {
            "hc --version" | "herdr-core --version" => Ok(said("hc 0.1.22\n")),
            other => panic!("unexpected: {other}"),
        });
        publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let there = ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap();
        assert_eq!((there.program.clone(), there.version.as_str()), (installed, "0.1.22"));
        assert!(!there.installed && !there.on_path);
        // Installing would put another one over it: nothing was even downloaded.
        assert_eq!(fake.runs(), [format!("{name} --version")]);
        assert!(fake.fetched.borrow().is_empty());
    }
}

#[test]
fn with_no_engine_the_checked_build_is_put_in_place_as_the_installer_lays_it_out() {
    // Linux: the plain program.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let unpacked_from = RefCell::new(Vec::new());
    let fake = Fake::new(|line, call| {
        if line.starts_with("tar ") {
            *unpacked_from.borrow_mut() = fs::read(&call.args[1]).unwrap();
        }
        all_well(false)(line, call)
    });
    publish_for(&fake, RELEASES_URL, &sha256_hex(BUILD), "linux-aarch64");
    let env = scratch.env(&[("TMPDIR", "/scratch/tmp")]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);

    let there = ensure_engine(&place).unwrap();
    let folder = scratch.home().join(".local").join("bin");
    assert_eq!((there.program.clone(), there.version.as_str()), (folder.join("hc"), "0.1.21"));
    assert_eq!((there.installed, there.app_bundle), (true, false));
    assert!(!there.on_path, "the install folder is not on the scratch PATH");

    // What was fetched: the release list of the tested version and the build it names. No script.
    assert_eq!(
        *fake.fetched.borrow(),
        [
            format!("{RELEASES_URL}/core/{TESTED_VERSION}/manifest.json"),
            format!("{RELEASES_URL}/core/{TESTED_VERSION}/hc-linux-aarch64.tar.gz"),
        ]
    );
    // What ran: `tar` of the scratch PATH, with the scratch home, on exactly the checked build;
    // the build's own program, asked for its version; then the engine that was put in place.
    let stage = stage(&scratch);
    let unpacked = stage.join("unpacked");
    assert_eq!(
        fake.runs(),
        [
            format!("tar -xzf {} -C {}", stage.join("hc.tar.gz").display(), unpacked.display()),
            "herdr-core --version".to_string(),
            "hc --version".to_string(),
        ]
    );
    assert_eq!(*unpacked_from.borrow(), BUILD, "what was unpacked is, byte for byte, what was checked");
    let calls = fake.calls.borrow();
    assert_eq!(calls[0].program, scratch.bin().join("tar"));
    assert_eq!(calls[0].env["HOME"], scratch.home().display().to_string());
    assert_eq!(calls[0].env["PATH"], scratch.bin().display().to_string());
    assert_eq!(calls[0].env["TMPDIR"], "/scratch/tmp");
    assert_eq!(calls[1].program, unpacked.join("herdr-core"));
    assert!(calls.iter().all(|call| call.dir.is_none() && !call.own_group));
    // In place: `herdr-core`, mode 0755, and `hc` beside it as a link; nothing else.
    assert_eq!(fs::read_to_string(folder.join("herdr-core")).unwrap(), ENGINE);
    assert_eq!(mode_of(&folder.join("herdr-core")), 0o755);
    assert_eq!(fs::read_link(folder.join("hc")).unwrap(), Path::new("herdr-core"));
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2, "no herdr-core.new is left");
    // Nothing of the download is left behind.
    assert!(!stage.exists());
}

#[test]
fn on_macos_the_app_bundle_is_installed_by_the_builds_own_program_once_both_checks_passed() {
    let scratch = Scratch::new();
    install_programs(&scratch);
    let work_was_empty = RefCell::new(None);
    let fake = Fake::new(|line, call| {
        if line.starts_with("herdr-core --hc-install-bundle ") {
            let work = call.dir.as_ref().unwrap();
            *work_was_empty.borrow_mut() = Some(fs::read_dir(work).unwrap().count() == 0);
        }
        all_well(true)(line, call)
    });
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let mut place = scratch.place(&lookup, &fake, Os::MacOs);
    place.uid = NOT_ROOT;

    let there = ensure_engine(&place).unwrap();
    let folder = scratch.home().join(".local").join("bin");
    assert_eq!((there.installed, there.signature, there.app_bundle), (true, Signature::Verified, true));
    let stage = stage(&scratch);
    let bundle = stage.join("unpacked").join("Herdr Core.app");
    let bundled = bundle.join("Contents").join("MacOS").join("herdr-core");
    // The command of the engine's installer ran last, after the SHA-256 (nothing ran before
    // it), the signature check of the very bundle whose program it is, and the version question.
    // What was asked for its version is the bundle's own program, the one the signature covers,
    // and it was asked after the signature check: the plain program beside the bundle, which
    // only the SHA-256 speaks for, never ran.
    let runs = fake.runs();
    assert_eq!(fake.calls.borrow()[2].program, bundled, "the version is asked of the bundled program");
    let plain = stage.join("unpacked").join("herdr-core");
    assert!(fake.calls.borrow().iter().all(|call| call.program != plain), "{runs:?}");
    assert_eq!(runs.len(), 5, "{runs:?}");
    assert!(runs[0].starts_with("tar -xzf "), "{runs:?}");
    assert!(
        runs[1].starts_with("codesign ") && runs[1].ends_with(&format!(" {}", bundle.display())),
        "{runs:?}"
    );
    assert_eq!(runs[2], "herdr-core --version");
    assert_eq!(
        runs[3],
        format!(
            "herdr-core --hc-install-bundle {} {}",
            bundled.display(),
            folder.join("herdr-core").display()
        )
    );
    assert_eq!(runs[4], "hc --version");
    let calls = fake.calls.borrow();
    let command = &calls[3];
    assert_eq!(command.program, bundled, "the build's own program, the one that was checked");
    // From a new, empty working folder of tenawa's own, as a process group of its own, with
    // the environment every program setup starts gets.
    assert_eq!(command.dir.as_deref(), Some(stage.join("work").as_path()));
    assert_eq!(*work_was_empty.borrow(), Some(true));
    assert!(command.own_group);
    assert_eq!(command.env, calls[0].env);
    assert_eq!(command.limit, Duration::from_secs(600));
    // `hc` beside what the command put in place, and nothing of the download is left.
    assert_eq!(fs::read_link(folder.join("hc")).unwrap(), Path::new("herdr-core"));
    assert!(!stage.exists());
}

#[test]
fn the_app_bundle_is_installed_only_where_the_engines_installer_installs_it() {
    let home = Path::new("/Users/me");
    let folder = home.join(".local").join("bin");
    assert!(installs_app_bundle(Os::MacOs, NOT_ROOT, &folder, home, true));
    // Not on Linux, not for root, and not outside the home (nor into the home itself). (A
    // build without the bundle's program: see the test of such a build.)
    assert!(!installs_app_bundle(Os::Linux, NOT_ROOT, &folder, home, true));
    assert!(!installs_app_bundle(Os::MacOs, 0, &folder, home, true));
    assert!(!installs_app_bundle(Os::MacOs, NOT_ROOT, Path::new("/usr/local/bin"), home, true));
    assert!(!installs_app_bundle(Os::MacOs, NOT_ROOT, Path::new("/Users/meme/bin"), home, true));
    assert!(!installs_app_bundle(Os::MacOs, NOT_ROOT, home, home, true));
}

#[test]
fn an_app_bundle_command_that_fails_or_does_not_finish_stops_setup() {
    let outcomes: [(Result<Ran, RunError>, &[&str]); 2] = [
        (
            Ok(failed(1, "hc: installing Herdr Core.app failed\n")),
            &["failed: hc: installing Herdr Core.app failed"],
        ),
        (
            Err(RunError::TimedOut {
                program: "herdr-core".into(),
                limit: Duration::from_secs(600),
                said: None,
            }),
            &["did not finish within 600 s", "ended together with every program it had started"],
        ),
    ];
    for (outcome, expected) in outcomes {
        let scratch = Scratch::new();
        install_programs(&scratch);
        let fake = Fake::new(|line, call| {
            if line.starts_with("herdr-core --hc-install-bundle ") {
                return outcome.clone();
            }
            all_well(true)(line, call)
        });
        publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let mut place = scratch.place(&lookup, &fake, Os::MacOs);
        place.uid = NOT_ROOT;

        let stopped = ensure_engine(&place).unwrap_err();
        assert!(matches!(stopped, EngineError::Bundle(_)), "{stopped:?}");
        let said = stopped.to_string();
        for words in expected.iter().chain(&["--hc-install-bundle", "Setup stopped"]) {
            assert!(said.contains(words), "`{words}` missing from: {said}");
        }
        // Nothing more was done: no `hc`, no question to an engine.
        assert!(!fake.runs().contains(&"hc --version".to_string()), "{:?}", fake.runs());
        assert!(!install_dir(&place).join("hc").exists());
        assert!(!stage(&scratch).exists());
    }
}

#[test]
fn a_build_whose_app_bundle_fails_the_signature_check_is_not_installed() {
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(|line, call| match line {
        line if line.starts_with("tar ") => Ok(unpacked(call, true)),
        line if line.starts_with("codesign ") => {
            Ok(failed(1, &format!("{}: code object is not signed at all\n", call.args.last().unwrap())))
        }
        other => panic!("nothing else may run, the build's own program least of all: {other}"),
    });
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let stopped = ensure_engine(&place).unwrap_err();
    assert!(
        matches!(&stopped, EngineError::NotSigned(said) if said.ends_with("code object is not signed at all")),
        "{stopped:?}"
    );
    let said = stopped.to_string();
    assert!(said.contains("signature check") && said.contains("Nothing was installed"), "{said}");
    assert!(stopped.failed_check(), "a build that failed a check is not to be installed another way");
    // What was checked is the build that was downloaded, unpacked in tenawa's own folder...
    let stage = stage(&scratch);
    let calls = fake.calls.borrow();
    assert_eq!(calls.len(), 2, "{:?}", fake.runs());
    assert_eq!(calls[0].program, scratch.bin().join("tar"), "found through the scratch PATH");
    assert_eq!(
        calls[0].args,
        [
            "-xzf",
            &stage.join("hc.tar.gz").display().to_string(),
            "-C",
            &stage.join("unpacked").display().to_string()
        ]
    );
    assert_eq!(calls[1].program, scratch.bin().join("codesign"), "found through the scratch PATH");
    // ...and nothing of the engine was installed, nor is anything of the check left.
    assert!(!install_dir(&place).exists());
    assert!(!stage.exists());
}

#[test]
fn where_the_plain_program_is_installed_the_bundle_still_has_to_pass_and_the_install_rests_on_the_sha256() {
    // As root the engine's installer installs the plain program, also from a build that
    // carries the app bundle. No signature covers that program.
    let root_place = |scratch: &Scratch, fake: &Fake<'_>, work: &dyn Fn(&tenawa_setup::Place<'_>)| {
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let mut place = scratch.place(&lookup, fake, Os::MacOs);
        place.uid = 0;
        work(&place);
    };
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(all_well(true));
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    root_place(&scratch, &fake, &|place| {
        let there = ensure_engine(place).unwrap();
        // Said as what it is: the bundle passed, the install rests on the SHA-256 alone.
        assert_eq!((there.signature, there.app_bundle), (Signature::BundleOnly, false));
    });
    // The bundle was checked first; only then was the plain program asked for its version.
    let unpacked = stage(&scratch).join("unpacked");
    let calls = fake.calls.borrow();
    let runs = fake.runs();
    assert!(runs[0].starts_with("tar ") && runs[1].starts_with("codesign "), "{runs:?}");
    assert_eq!((runs[2].as_str(), &calls[2].program), ("herdr-core --version", &unpacked.join("herdr-core")));
    assert!(!runs.iter().any(|run| run.contains("--hc-install-bundle")), "{runs:?}");
    drop(calls);

    // A bundle that does not pass stops the install before anything of the build runs,
    // the plain program included.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(|line, call| match line {
        line if line.starts_with("tar ") => Ok(unpacked_build(call)),
        line if line.starts_with("codesign ") => Ok(failed(1, "code object is not signed at all\n")),
        other => panic!("nothing of the build may run: {other}"),
    });
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    root_place(&scratch, &fake, &|place| {
        let stopped = ensure_engine(place).unwrap_err();
        assert!(matches!(stopped, EngineError::NotSigned(_)), "{stopped:?}");
        assert!(stopped.failed_check());
        assert!(!install_dir(place).exists());
    });
}

/// `tar` unpacking a build that carries the app bundle.
fn unpacked_build(call: &Call) -> Ran {
    unpacked(call, true)
}

#[test]
fn what_an_earlier_attempt_left_behind_is_never_used_again() {
    use std::os::unix::fs::PermissionsExt;
    // An earlier install was cut off, and what it left cannot be removed (a folder in it takes
    // no changes): the build of this run is not unpacked on top of it.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let stale = stage(&scratch).join("unpacked").join("Herdr Core.app");
    write_program(&stale.join("Contents").join("MacOS").join("herdr-core"), "#!/bin/sh\necho stale\n");
    fs::set_permissions(&stale, fs::Permissions::from_mode(0o500)).unwrap();
    let writable = fs::write(stale.join("probe"), "").is_ok();
    let fake = Fake::new(|line, _| panic!("nothing may run on top of what was left: {line}"));
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    if writable {
        fs::set_permissions(&stale, fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"SKIPPED: a folder that takes no changes (the tests run as root)\n",
        );
        return;
    }
    let stopped = ensure_engine(&place);
    fs::set_permissions(&stale, fs::Permissions::from_mode(0o700)).unwrap();
    let stopped = stopped.unwrap_err();
    assert!(
        matches!(&stopped, EngineError::StaleStage { folder, .. } if *folder == stage(&scratch)),
        "{stopped:?}"
    );
    let said = stopped.to_string();
    assert!(said.contains("is not used again") && said.contains("Nothing was installed"), "{said}");
    assert!(fake.runs().is_empty() && !install_dir(&place).exists());
}

#[test]
fn a_build_that_does_not_run_here_is_not_put_in_place() {
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(|line, call| match line {
        "herdr-core --version" => Ok(failed(126, "cannot execute binary file: Exec format error\n")),
        other => all_well(true)(other, call),
    });
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let stopped = ensure_engine(&place).unwrap_err();
    assert!(
        matches!(&stopped, EngineError::DoesNotRun(said) if said.contains("Exec format error")),
        "{stopped:?}"
    );
    assert!(stopped.to_string().contains("Nothing was installed"), "{stopped}");
    assert!(!fake.runs().iter().any(|run| run.contains("--hc-install-bundle")), "{:?}", fake.runs());
    assert!(!install_dir(&place).exists() && !stage(&scratch).exists());
}

#[test]
fn hc_is_put_beside_the_engine_only_where_nothing_is() {
    // Something is at `~/.local/bin/hc` already, a link that leads nowhere: it stays as it is.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let folder = scratch.home().join(".local").join("bin");
    fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink("nowhere", folder.join("hc")).unwrap();
    let fake = Fake::new(|line, call| match line {
        "herdr-core --version" => Ok(said("hc 0.1.21\n")),
        other => all_well(false)(other, call),
    });
    publish_for(&fake, RELEASES_URL, &sha256_hex(BUILD), "linux-aarch64");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let there = ensure_engine(&scratch.place(&lookup, &fake, Os::Linux)).unwrap();
    assert_eq!(there.program, folder.join("herdr-core"));
    assert_eq!(fs::read_link(folder.join("hc")).unwrap(), Path::new("nowhere"));

    // An `hc` is on PATH once the app bundle is installed (its command may put one there):
    // none is put beside the engine.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(|line, call| {
        if line.starts_with("herdr-core --hc-install-bundle ") {
            write_program(&scratch.bin().join("hc"), ENGINE);
        }
        all_well(true)(line, call)
    });
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let mut place = scratch.place(&lookup, &fake, Os::MacOs);
    place.uid = NOT_ROOT;
    assert!(ensure_engine(&place).unwrap().app_bundle);
    assert!(fs::symlink_metadata(install_dir(&place).join("hc")).is_err());
}

#[test]
fn a_herdr_core_new_that_is_there_is_replaced_and_never_written_through() {
    let scratch = Scratch::new();
    install_programs(&scratch);
    let folder = scratch.home().join(".local").join("bin");
    fs::create_dir_all(&folder).unwrap();
    let elsewhere = scratch.root().join("elsewhere.txt");
    fs::write(&elsewhere, "not the engine's\n").unwrap();
    std::os::unix::fs::symlink(&elsewhere, folder.join("herdr-core.new")).unwrap();
    let fake = Fake::new(all_well(false));
    publish_for(&fake, RELEASES_URL, &sha256_hex(BUILD), "linux-aarch64");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    ensure_engine(&scratch.place(&lookup, &fake, Os::Linux)).unwrap();
    assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "not the engine's\n");
    assert_eq!(fs::read_to_string(folder.join("herdr-core")).unwrap(), ENGINE);
    assert!(fs::symlink_metadata(folder.join("herdr-core.new")).is_err());
}

#[test]
fn the_sha256_is_the_real_one_and_its_case_does_not_matter() {
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(all_well(true));
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD).to_uppercase());
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    assert!(ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap().installed);
}

#[test]
fn a_build_that_is_not_the_one_its_release_list_describes_is_not_even_unpacked() {
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(|line, _| panic!("nothing may run: {line}"));
    publish(&fake, RELEASES_URL, &sha256_hex(b"another build"));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let stopped = ensure_engine(&place).unwrap_err();
    assert_eq!(
        stopped,
        EngineError::Integrity { expected: sha256_hex(b"another build"), found: sha256_hex(BUILD) }
    );
    assert!(stopped.failed_check(), "a build that failed a check is not to be installed another way");
    assert!(stopped.to_string().contains("Nothing was installed"), "{stopped}");
    // Nothing was written anywhere: not into the home, not into tenawa's folders.
    assert!(!install_dir(&place).exists() && !scratch.dirs().data.exists());
    // What cannot be fetched, or does not run here, is no failed check.
    assert!(
        !EngineError::NoUnpacker.failed_check() && !EngineError::DoesNotRun(String::new()).failed_check()
    );
}

#[test]
fn the_build_is_found_wherever_the_release_list_names_it() {
    // The engine's installer looks for the key of this computer's build at any depth.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(all_well(true));
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let build_url = format!("{RELEASES_URL}/core/{TESTED_VERSION}/hc-macos-aarch64.tar.gz");
    let nested = format!(
        "{{\"version\":\"{TESTED_VERSION}\",\"notes\":[\"x\"],\"builds\":{{\"linux-x86_64\":{{}},\"macos-aarch64\":{{\"url\":\"{build_url}\",\"sha256\":\"{}\"}}}}}}",
        sha256_hex(BUILD)
    );
    fake.serve(&format!("{RELEASES_URL}/core/{TESTED_VERSION}/manifest.json"), nested.as_bytes());
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    assert!(ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap().installed);
    assert_eq!(fake.fetched.borrow()[1], build_url);
}

#[test]
fn a_release_list_that_cannot_be_used_stops_the_install() {
    let good = sha256_hex(BUILD);
    let cases: [(String, &str); 5] = [
        ("not json".to_string(), "not JSON"),
        (manifest("0.1.99", "macos-aarch64", "https://x.example/b", &good), "version 0.1.99"),
        (
            manifest(TESTED_VERSION, "linux-x86_64", "https://x.example/b", &good),
            "no build for this computer",
        ),
        (manifest(TESTED_VERSION, "macos-aarch64", "https://x.example/b", "abc123"), "SHA-256"),
        ("{\"macos-aarch64\": {}}".to_string(), "no version"),
    ];
    for (list, expected) in cases {
        let scratch = Scratch::new();
        install_programs(&scratch);
        let fake = Fake::new(|line, _| panic!("unexpected: {line}"));
        publish(&fake, RELEASES_URL, &good);
        fake.serve(&format!("{RELEASES_URL}/core/{TESTED_VERSION}/manifest.json"), list.as_bytes());
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let stopped = ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap_err();
        assert!(
            matches!(&stopped, EngineError::Manifest { problem, .. } if problem.contains(expected)),
            "{stopped:?}"
        );
        assert!(fake.runs().is_empty());
    }
}

#[test]
fn what_cannot_be_fetched_or_put_in_place_is_said() {
    // The release server is not reached.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(|line, _| panic!("unexpected: {line}"));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let stopped = ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap_err();
    assert!(
        matches!(&stopped, EngineError::Fetch { url, .. } if url.ends_with("/manifest.json")),
        "{stopped:?}"
    );

    // No `tar` on PATH: nothing is even fetched, on Linux too.
    for os in [Os::Linux, Os::MacOs] {
        let bare = Scratch::new();
        bare.stand_in("codesign");
        let fake = Fake::new(|line, _| panic!("unexpected: {line}"));
        publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
        let env = bare.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = bare.place(&lookup, &fake, os);
        let stopped = ensure_engine(&place).unwrap_err();
        assert_eq!(stopped, EngineError::NoUnpacker);
        assert!(
            stopped.to_string().contains("`tar`") && stopped.to_string().contains("Nothing was installed")
        );
        assert!(fake.fetched.borrow().is_empty());
        assert!(!install_dir(&place).exists() && !bare.dirs().data.exists());
    }

    // The engine that was put in place does not answer: said, and not taken for somebody's.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(|line, call| match line {
        "hc --version" => Ok(failed(1, "it broke\n")),
        other => all_well(false)(other, call),
    });
    publish_for(&fake, RELEASES_URL, &sha256_hex(BUILD), "linux-aarch64");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let stopped = ensure_engine(&scratch.place(&lookup, &fake, Os::Linux)).unwrap_err();
    assert!(matches!(&stopped, EngineError::Placed { placed, .. } if !placed.is_empty()), "{stopped:?}");
    let said = stopped.to_string();
    assert!(said.contains("it broke") && said.contains("it was put there"), "{said}");
    assert!(said.ends_with("it looks at that engine and downloads nothing."), "{said}");
    assert_eq!(stopped.found(), None, "it is not a program somebody had");
}

#[test]
fn the_releases_address_of_the_environment_is_the_one_asked() {
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(all_well(true));
    publish(&fake, "http://127.0.0.1:9", &sha256_hex(BUILD));
    let env = scratch.env(&[(RELEASES_ENV, "http://127.0.0.1:9/")]);
    let lookup = |key: &str| env.get(key).cloned();
    assert!(
        ensure_engine(&scratch.place(&lookup, &fake, Os::Linux)).is_err(),
        "no build for linux in this list"
    );
    assert_eq!(fake.fetched.borrow()[0], format!("http://127.0.0.1:9/core/{TESTED_VERSION}/manifest.json"));
}

/// A build as the release server has it: a gzipped tar archive holding the
/// engine program `herdr-core` and, `with_app_bundle`, the app bundle
/// `Herdr Core.app` with the same program in it.
fn packed(scratch: &Scratch, engine: &str, with_app_bundle: bool) -> Vec<u8> {
    let source = scratch.root().join("build-source");
    write_program(&source.join("herdr-core"), engine);
    let mut members = vec!["herdr-core"];
    if with_app_bundle {
        write_program(&source.join("Herdr Core.app/Contents/MacOS/herdr-core"), engine);
        members.push("Herdr Core.app");
    }
    let archive = scratch.root().join("build.tar.gz");
    let made = Command::new("/usr/bin/tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .args(&members)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("COPYFILE_DISABLE", "1")
        .status()
        .unwrap();
    assert!(made.success());
    fs::remove_dir_all(&source).unwrap();
    fs::read(&archive).unwrap()
}

/// The whole install through the real boundary, as on a Mac: a release
/// folder on this computer (`file://`), the build unpacked by a real `tar`,
/// its signature checked by a stand-in `codesign`, and the app bundle
/// installed by the build's own (stand-in) program, into the scratch home.
#[test]
fn the_real_boundary_installs_from_a_release_folder_into_the_scratch_home() {
    let scratch = Scratch::new();
    // The scratch PATH holds stand-ins that note how they were called. `tar` then does the
    // real work; `codesign` writes down each of its arguments and finds the bundle signed
    // when the bundle's program is there.
    let log = scratch.root().join("calls.log");
    let note = |name: &str| format!("echo \"{name} $*\" >> '{}'\n", log.display());
    scratch.script("tar", &format!("{}PATH=/usr/bin:/bin exec /usr/bin/tar \"$@\"\n", note("tar")));
    let arguments = scratch.root().join("codesign-arguments");
    scratch.script(
        "codesign",
        &format!(
            "{}for word in \"$@\"; do printf '%s\\n' \"$word\"; done > '{}'\n[ -x \"$5/Contents/MacOS/herdr-core\" ]\n",
            note("codesign"),
            arguments.display()
        ),
    );
    // The build's program answers its version; asked to install its app bundle, it puts
    // itself where it is told.
    let engine = format!(
        "#!/bin/sh\n{}if [ \"$1\" = --hc-install-bundle ]; then exec /bin/cp \"$2\" \"$3\"; fi\necho 'hc 0.1.21'\n",
        note("engine")
    );
    let releases = scratch.root().join("releases");
    let version_folder = releases.join("core").join(TESTED_VERSION);
    fs::create_dir_all(&version_folder).unwrap();
    let build = packed(&scratch, &engine, true);
    fs::write(version_folder.join("hc.tar.gz"), &build).unwrap();
    fs::write(
        version_folder.join("manifest.json"),
        manifest(
            TESTED_VERSION,
            "macos-aarch64",
            &file_url(&version_folder.join("hc.tar.gz")),
            &sha256_hex(&build),
        ),
    )
    .unwrap();
    let env = scratch.env(&[(RELEASES_ENV, &file_url(&releases))]);
    let lookup = |key: &str| env.get(key).cloned();
    let mut place = scratch.place(&lookup, &System, Os::MacOs);
    place.uid = NOT_ROOT;

    let there = ensure_engine(&place).unwrap();
    let folder = scratch.home().join(".local").join("bin");
    assert_eq!(
        (there.program.clone(), there.version.as_str(), there.installed, there.signature, there.app_bundle),
        (folder.join("hc"), "0.1.21", true, Signature::Verified, true)
    );
    assert_eq!(
        fs::read_to_string(folder.join("herdr-core")).unwrap(),
        engine,
        "the engine of the checked build is what was installed"
    );
    assert!(is_program(&folder.join("hc")));
    // `codesign` was given the command line the engine's installer runs for a build from its
    // own address, each word one argument, for the app bundle of the build unpacked in
    // tenawa's own folder.
    let stage = stage(&scratch);
    let bundle = stage.join("unpacked").join("Herdr Core.app");
    assert_eq!(
        fs::read_to_string(&arguments).unwrap(),
        format!("--verify\n--strict\n-R\n{SIGNED_BY_HERDR}\n{}\n", bundle.display())
    );
    // The bundle's own program ran with the installer's arguments.
    let calls = fs::read_to_string(&log).unwrap();
    let bundled = bundle.join("Contents").join("MacOS").join("herdr-core");
    assert!(
        calls.contains(&format!(
            "engine --hc-install-bundle {} {}\n",
            bundled.display(),
            folder.join("herdr-core").display()
        )),
        "{calls}"
    );
    // Each program ran once, and nothing of the download is left behind.
    for line in ["tar ", "codesign ", "engine --hc-install-bundle "] {
        assert_eq!(calls.lines().filter(|call| call.starts_with(line)).count(), 1, "{calls}");
    }
    assert!(!stage.exists());
}

#[test]
fn on_macos_setup_does_not_go_on_without_codesign() {
    let scratch = Scratch::new();
    scratch.stand_in("tar");
    let fake = Fake::new(|line, _| panic!("nothing may run: {line}"));
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let stopped = ensure_engine(&place).unwrap_err();
    assert_eq!(stopped, EngineError::NoChecker("codesign"));
    let said = stopped.to_string();
    assert!(said.contains("`codesign`, which was not found on PATH"), "{said}");
    // Said before anything is downloaded; nothing was installed.
    assert!(fake.fetched.borrow().is_empty());
    assert!(!install_dir(&place).exists() && !scratch.dirs().data.exists());
}

#[test]
fn a_build_without_an_app_bundle_is_installed_as_the_plain_program_with_no_signature_to_check() {
    // The engine's installer installs such a build as a plain program and
    // checks no signature for it, from its own releases address either.
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(all_well(false));
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();

    let there = ensure_engine(&scratch.place(&lookup, &fake, Os::MacOs)).unwrap();
    assert_eq!((there.installed, there.signature, there.app_bundle), (true, Signature::NoAppBundle, false));
    assert!(!fake.runs().iter().any(|run| run.starts_with("codesign ")), "{:?}", fake.runs());
    let folder = scratch.home().join(".local").join("bin");
    assert_eq!(fs::read_to_string(folder.join("herdr-core")).unwrap(), ENGINE);
}

#[test]
fn on_linux_no_signature_is_checked() {
    // Only `tar` on PATH: on Linux nothing more is needed.
    let scratch = Scratch::new();
    scratch.stand_in("tar");
    let fake = Fake::new(all_well(true));
    publish_for(&fake, RELEASES_URL, &sha256_hex(BUILD), "linux-aarch64");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();

    let there = ensure_engine(&scratch.place(&lookup, &fake, Os::Linux)).unwrap();
    // A Linux build with an app bundle in it all the same: nothing is checked,
    // and the install is said to be what it is, one that rests on the SHA-256 alone.
    assert_eq!((there.installed, there.signature), (true, Signature::NoneOnLinux));
    assert!(!fake.runs().iter().any(|run| run.starts_with("codesign ")), "{:?}", fake.runs());
}

#[test]
fn a_build_that_cannot_be_unpacked_is_not_installed() {
    let scratch = Scratch::new();
    install_programs(&scratch);
    let fake = Fake::new(|line, _| match line {
        line if line.starts_with("tar ") => {
            Ok(failed(1, "tar: Error opening archive: Unrecognized archive format\n"))
        }
        other => panic!("nothing else may run: {other}"),
    });
    publish(&fake, RELEASES_URL, &sha256_hex(BUILD));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let stopped = ensure_engine(&place).unwrap_err();
    assert!(
        matches!(&stopped, EngineError::Unpack(said) if said.contains("Unrecognized archive format")),
        "{stopped:?}"
    );
    assert!(stopped.to_string().contains("Nothing was installed"), "{stopped}");
    assert!(!install_dir(&place).exists() && !stage(&scratch).exists());
}

fn herdr_at(folder: &Path) {
    fs::create_dir_all(folder).unwrap();
}

#[test]
fn engine_start_is_picked_from_whether_the_herdr_app_is_there() {
    let fake = Fake::untouched();
    let pick = |scratch: &Scratch, os: Os| {
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        pick_engine_start(&scratch.place(&lookup, &fake, os))
    };
    // Nothing there: tenawa starts the engine itself.
    let scratch = Scratch::new();
    assert_eq!(pick(&scratch, Os::MacOs), (EngineStart::Own, None));
    assert_eq!(pick(&scratch, Os::Linux), (EngineStart::Own, None));
    // The engine's own bundle is not the Herdr app.
    herdr_at(&scratch.apps().join("Applications").join("Herdr Core.app"));
    assert_eq!(pick(&scratch, Os::MacOs).0, EngineStart::Own);

    // The app for everybody, or in the person's own folder.
    let app = scratch.apps().join("Applications").join("Herdr.app");
    herdr_at(&app);
    assert_eq!(pick(&scratch, Os::MacOs), (EngineStart::External, Some(app)));
    let own = Scratch::new();
    let app = own.home().join("Applications").join("Herdr.app");
    herdr_at(&app);
    assert_eq!(pick(&own, Os::MacOs), (EngineStart::External, Some(app)));
    // A macOS app means nothing on Linux, where the app has a desktop entry.
    assert_eq!(pick(&own, Os::Linux), (EngineStart::Own, None));
    for folder in [
        own.apps().join("usr").join("share").join("applications"),
        own.apps().join("usr").join("local").join("share").join("applications"),
        own.home().join(".local").join("share").join("applications"),
    ] {
        let linux = Scratch::new();
        let folder = linux.root().join(folder.strip_prefix(own.root()).unwrap());
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("herdr.desktop"), "[Desktop Entry]\n").unwrap();
        let env = linux.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = linux.place(&lookup, &fake, Os::Linux);
        assert_eq!(herdr_app(&place), Some(folder.join("herdr.desktop")));
        assert_eq!(pick_engine_start(&place).0, EngineStart::External);
    }
}

#[test]
fn the_engine_that_is_there_is_found_without_running_anything() {
    let scratch = Scratch::new();
    let untouched = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &untouched, Os::MacOs);
    // None anywhere: nothing is found, and nothing is made.
    assert_eq!(engine_there(&place), None);
    assert!(!install_dir(&place).exists());
    // One on the PATH, and one in the folder the installer installs into: the PATH one.
    let installed = install_dir(&place).join("hc");
    write_program(&installed, "#!/bin/sh\n");
    assert_eq!(engine_there(&place), Some(installed.clone()));
    let on_path = scratch.stand_in("hc");
    assert_eq!(engine_there(&place), Some(on_path));
    assert_eq!(untouched.runs(), Vec::<String>::new());
}

#[test]
fn an_engine_that_is_not_on_path_is_found_in_the_installers_folder_hc_before_herdr_core() {
    let scratch = Scratch::new();
    let untouched = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &untouched, Os::MacOs);
    let folder = install_dir(&place);
    let core = folder.join("herdr-core");
    write_program(&core, "#!/bin/sh\n");
    assert_eq!(engine_there(&place), Some(core));
    let hc = folder.join("hc");
    write_program(&hc, "#!/bin/sh\n");
    assert_eq!(engine_there(&place), Some(hc.clone()));
    // A file that cannot be run is no program: it is not "found".
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hc, fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert_eq!(engine_there(&place), Some(folder.join("herdr-core")));
    assert_eq!(untouched.runs(), Vec::<String>::new());
}

/// The entries of a list as (path below the home, kind), sorted.
fn below_home(scratch: &Scratch, entries: &[PlacedEntry]) -> Vec<(String, &'static str)> {
    let mut listed: Vec<(String, &str)> = entries
        .iter()
        .map(|entry| {
            let kind = match &entry.was {
                PlacedAs::File { sha256 } => {
                    assert_eq!(*sha256, sha256_hex(&fs::read(&entry.path).unwrap()));
                    "file"
                }
                PlacedAs::Link { to, sha256 } => {
                    assert_eq!(Path::new(to), fs::read_link(&entry.path).unwrap());
                    assert_eq!(*sha256, sha256_hex(&fs::read(&entry.path).unwrap()));
                    "link"
                }
                PlacedAs::Folder => "folder",
            };
            (entry.path.strip_prefix(scratch.home()).unwrap().display().to_string(), kind)
        })
        .collect();
    listed.sort();
    listed
}

fn installed_on_linux(scratch: &Scratch) -> EngineThere {
    install_programs(scratch);
    let fake = Fake::new(all_well(false));
    publish_for(&fake, RELEASES_URL, &sha256_hex(BUILD), "linux-aarch64");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    ensure_engine(&scratch.place(&lookup, &fake, Os::Linux)).unwrap()
}

#[test]
fn what_an_install_created_is_listed_and_what_was_there_is_not() {
    // A home without the folders: they, the program and the link are all this run's.
    let scratch = Scratch::new();
    let there = installed_on_linux(&scratch);
    assert_eq!(
        below_home(&scratch, &there.placed),
        [
            (".local".to_string(), "folder"),
            (".local/bin".to_string(), "folder"),
            (".local/bin/hc".to_string(), "link"),
            (".local/bin/herdr-core".to_string(), "file"),
        ]
    );
    // The folder was there with something in it, and a `herdr-core` that is no program: none of them is
    // this run's, though the last was written over.
    let scratch = Scratch::new();
    let folder = scratch.home().join(".local").join("bin");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("other"), "theirs").unwrap();
    fs::write(folder.join("herdr-core"), "a note of the person's").unwrap();
    let there = installed_on_linux(&scratch);
    assert_eq!(below_home(&scratch, &there.placed), [(".local/bin/hc".to_string(), "link")]);
}

#[test]
fn only_what_is_still_as_it_was_placed_counts_and_nothing_without_the_program() {
    let scratch = Scratch::new();
    let placed = installed_on_linux(&scratch).placed;
    let folder = scratch.home().join(".local").join("bin");
    let names = |entries: &[PlacedEntry]| below_home(&scratch, entries).len();
    assert_eq!(names(&still_placed(&placed, Os::Linux)), 4);
    // The link leads elsewhere now: it is not named, the rest is.
    fs::write(folder.join("elsewhere"), ENGINE).unwrap();
    fs::remove_file(folder.join("hc")).unwrap();
    std::os::unix::fs::symlink("elsewhere", folder.join("hc")).unwrap();
    assert_eq!(names(&still_placed(&placed, Os::Linux)), 3);
    // The program was replaced by another: nothing at all.
    fs::write(folder.join("herdr-core"), "another engine").unwrap();
    assert!(still_placed(&placed, Os::Linux).is_empty());
    // Or it is a folder or a link where the file was, or gone, or cannot be read.
    fs::remove_file(folder.join("herdr-core")).unwrap();
    assert!(still_placed(&placed, Os::Linux).is_empty());
    std::os::unix::fs::symlink("elsewhere", folder.join("herdr-core")).unwrap();
    assert!(still_placed(&placed, Os::Linux).is_empty(), "a link with the same bytes is not the file");
    fs::remove_file(folder.join("herdr-core")).unwrap();
    write_program(&folder.join("herdr-core"), ENGINE);
    assert_eq!(names(&still_placed(&placed, Os::Linux)), 3);
    fs::set_permissions(folder.join("herdr-core"), std::os::unix::fs::PermissionsExt::from_mode(0o000))
        .unwrap();
    assert!(still_placed(&placed, Os::Linux).is_empty(), "what cannot be read does not count");
}

#[test]
fn a_link_that_stands_for_the_program_is_gone_when_what_it_leads_to_changes() {
    let scratch = Scratch::new();
    let folder = scratch.home().join(".local").join("bin");
    let bundle = scratch.home().join("bundle");
    fs::create_dir_all(&folder).unwrap();
    fs::write(&bundle, ENGINE).unwrap();
    std::os::unix::fs::symlink(&bundle, folder.join("herdr-core")).unwrap();
    let placed = [PlacedEntry {
        path: folder.join("herdr-core"),
        was: PlacedAs::Link { to: bundle.display().to_string(), sha256: sha256_hex(ENGINE.as_bytes()) },
    }];
    assert_eq!(still_placed(&placed, Os::MacOs), placed);
    // `hc update` puts another program where the link leads.
    fs::write(&bundle, "a newer engine").unwrap();
    assert!(still_placed(&placed, Os::MacOs).is_empty());
}

#[test]
fn lines_of_what_is_gone_or_changed_are_dropped_from_the_record() {
    let scratch = Scratch::new();
    let placed = installed_on_linux(&scratch).placed;
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let fake = Fake::new(all_well(false));
    let place = scratch.place(&lookup, &fake, Os::Linux);
    remember_engine_placed(&place, &placed).unwrap();
    drop_stale_placed(&place);
    assert_eq!(engine_placed(&place), placed);
    fs::write(scratch.home().join(".local/bin/herdr-core"), "another engine").unwrap();
    drop_stale_placed(&place);
    let mut left: Vec<PathBuf> = engine_placed(&place).into_iter().map(|entry| entry.path).collect();
    left.sort();
    // The program's line went, and so did the link's: it leads to other bytes now.
    assert_eq!(left, [scratch.home().join(".local"), scratch.home().join(".local/bin")]);
}

/// A link that leads to a pipe is not as it was placed, and the pipe is never opened: opening one waits for
/// somebody to write into it.
#[test]
fn what_is_behind_a_link_is_read_only_when_it_is_a_file() {
    let scratch = Scratch::new();
    let placed = installed_on_linux(&scratch).placed;
    let folder = scratch.home().join(".local").join("bin");
    let pipe = scratch.root().join("pipe");
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    fs::remove_file(folder.join("hc")).unwrap();
    std::os::unix::fs::symlink(&pipe, folder.join("hc")).unwrap();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(still_placed(&placed, Os::Linux).len()));
    let named = waited.recv_timeout(Duration::from_secs(20)).expect("the pipe was opened");
    assert_eq!(named, 3);
}

/// A folder of the program's name is not the program.
#[test]
fn a_folder_does_not_count_as_the_engines_program() {
    let scratch = Scratch::new();
    let folder = scratch.root().join("placed");
    fs::create_dir_all(folder.join("herdr-core")).unwrap();
    write_program(&folder.join("hc"), ENGINE);
    let recorded = [
        PlacedEntry { path: folder.join("herdr-core"), was: PlacedAs::Folder },
        PlacedEntry {
            path: folder.join("hc"),
            was: PlacedAs::File { sha256: sha256_hex(ENGINE.as_bytes()) },
        },
    ];
    assert!(still_placed(&recorded, Os::Linux).is_empty());
}
