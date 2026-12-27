//! Tests of what the report says: each step in both languages, how to undo it, and the next step.

use super::*;

#[test]
fn the_pointer_to_the_guide_is_for_the_busy_reason_alone_every_other_reason_gets_none() {
    use tenawa_setup::OffAgain;
    // Every reason the tunnels can give but the busy one (a new reason has to be named
    // in this match, which has no wildcard, and so in the list below).
    let others = [
        NoAddress::NotInstalled("tailscale"),
        NoAddress::PortNotFixed,
        NoAddress::TailscaleNotReady("stopped".to_string()),
        NoAddress::TailscaleNotRunning("Stopped".to_string()),
        NoAddress::MayBeOn { command: None, status: "no".to_string(), by_hand: "tailscale".to_string() },
        NoAddress::TailscaleRefused("no".to_string()),
        NoAddress::CloudflareNeedsHostname,
        NoAddress::NotAHostName("x".to_string()),
        NoAddress::CloudflareNotReady("not logged in".to_string()),
        NoAddress::CloudflareRefused("no".to_string()),
        NoAddress::CloudflareNotOnWindows,
        NoAddress::CloudflareElsewhere("id".to_string()),
        NoAddress::Files("no".to_string()),
        NoAddress::Unusable("x".to_string()),
        NoAddress::AfterTurnedOn { reason: Box::new(NoAddress::TailscaleBusy), funnel: OffAgain::Off },
        NoAddress::RecordUnreadable(tenawa_setup::Unreadable::because("Permission denied")),
        NoAddress::OldFunnel {
            problem: tenawa_setup::OffFailure::NotTurnedOff("no".to_string()),
            by_hand: "tailscale funnel --https=443 off".to_string(),
        },
    ];
    for reason in &others {
        match reason {
            NoAddress::TailscaleBusy => unreachable!("the busy reason is not in the list"),
            NoAddress::NotInstalled(_)
            | NoAddress::PortNotFixed
            | NoAddress::TailscaleNotReady(_)
            | NoAddress::TailscaleNotRunning(_)
            | NoAddress::MayBeOn { .. }
            | NoAddress::TailscaleRefused(_)
            | NoAddress::CloudflareNeedsHostname
            | NoAddress::NotAHostName(_)
            | NoAddress::CloudflareNotReady(_)
            | NoAddress::CloudflareRefused(_)
            | NoAddress::CloudflareNotOnWindows
            | NoAddress::CloudflareElsewhere(_)
            | NoAddress::Files(_)
            | NoAddress::Unusable(_)
            | NoAddress::RecordUnreadable(_)
            | NoAddress::OldFunnel { .. }
            | NoAddress::AfterTurnedOn { .. } => {}
        }
        for lang in [Lang::En, Lang::Ko] {
            assert_eq!(busy_pointer(lang, reason), "", "{reason:?}");
        }
    }
}

/// The sentence setup says when it cannot tell where the tenawa program is, in the
/// language it decided for its run (a process that says no program file stands in).
fn program_sentence(locale: &str, settings_language: Option<&str>) -> String {
    let root = std::env::temp_dir().join(format!("tenawa-setup-words-{}-{locale}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    if let Some(language) = settings_language {
        std::fs::write(config.join(tenawa_store::SETTINGS_FILE), format!("language = \"{language}\"\n"))
            .unwrap();
    }
    let mut process = process(&[
        "setup",
        "--role",
        "main",
        "--capture",
        "off",
        "--address",
        "none",
        "--engine-start",
        "external",
        "--start-mode",
        "ask",
    ]);
    // No program file, said here and not left to a default: setup stops at that sentence,
    // before any step that runs or downloads anything could be reached.
    process.program = None;
    process.env = vec![
        ("HOME".to_string(), root.display().to_string()),
        ("TENAWA_CONFIG_DIR".to_string(), config.display().to_string()),
        ("TENAWA_DATA_DIR".to_string(), root.join("data").display().to_string()),
        ("LANG".to_string(), locale.to_string()),
    ];
    let (_, out, err) = run_line(&process);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(out, "");
    err
}

#[test]
fn a_program_file_that_cannot_be_told_is_said_in_the_language_setup_decided_and_in_that_one_alone() {
    assert_eq!(program_sentence("ko", None), "tenawa: tenawa 프로그램 파일의 위치를 알 수 없습니다\n");
    assert_eq!(
        program_sentence("en_US.UTF-8", None),
        "tenawa: cannot tell where the tenawa program file is\n"
    );
    // The language of the settings wins over the locale, for this sentence too.
    assert_eq!(
        program_sentence("en_US.UTF-8", Some("ko")),
        "tenawa: tenawa 프로그램 파일의 위치를 알 수 없습니다\n"
    );
}

#[test]
fn the_order_to_take_tenawa_away_in_is_said_only_for_a_program_in_a_package_folder_in_both_languages() {
    let report = |lang: Lang, in_a_package_folder: bool| Report {
        lang,
        done: Vec::new(),
        failed: false,
        in_a_package_folder,
    };
    for (lang, line) in [
        (
            Lang::En,
            "To take tenawa away later, run `tenawa uninstall` first, and only then remove the program with the package manager that installed it (with npm: `npm uninstall -g tenawa`): the program is inside a `node_modules` folder, where a package manager puts what it installs.",
        ),
        (
            Lang::Ko,
            "나중에 tenawa 를 지울 때는 `tenawa uninstall` 을 먼저 실행하고, 그다음에 프로그램을 설치한 패키지 관리자로 프로그램을 지우세요 (npm 이면 `npm uninstall -g tenawa`). 프로그램이 `node_modules` 폴더 안에 있고, 패키지 관리자는 설치한 것을 그 폴더에 둡니다.",
        ),
    ] {
        let with = report(lang, true).text();
        let without = report(lang, false).text();
        assert_eq!(with, format!("{without}{line}\n"), "{lang:?}");
        assert!(!without.contains("node_modules"), "{without}");
    }
}

/// (What the next step is, and its English line, are pinned by the tests of the command.)
#[test]
fn the_next_step_is_one_line_in_korean_too() {
    let join = "tenawa join https://main.example";
    for next in [Next::Doctor, Next::Connect, Next::JoinThenDoctor(join.to_string())] {
        let text = next.text(Lang::Ko);
        assert!(text.starts_with("다음: `tenawa ") && text.ends_with('\n'), "{text}");
        assert_eq!(text.matches('\n').count(), 1, "one line: {text}");
    }
    assert!(
        Next::JoinThenDoctor(join.to_string()).text(Lang::Ko).contains(&format!("`{join}` 을 실행하세요"))
    );
}

#[test]
fn the_address_line_says_that_it_is_the_address_to_give_a_chat_app() {
    assert_eq!(
        mcp_address_clause(Lang::En),
        " This is the address to give a chat app as its MCP server address."
    );
    assert_eq!(mcp_address_clause(Lang::Ko), " 챗 앱에 MCP 서버 주소로 주는 주소가 이것입니다.");
}

#[test]
fn a_mac_is_told_how_to_get_the_tailscale_command_on_path() {
    let mac_en = tailscale_app_hint(Lang::En, Os::MacOs, true);
    assert_eq!(
        mac_en,
        " If the Tailscale app is installed on this Mac: the app does not put the `tailscale` command on PATH by itself. Its settings have a CLI integration section that installs it (the Standalone variant); with the App Store variant the command is inside the app, and guide/connect.md shows the two-line file that puts it on PATH."
    );
    let mac_ko = tailscale_app_hint(Lang::Ko, Os::MacOs, true);
    assert_eq!(
        mac_ko,
        " 이 맥에 Tailscale 앱이 깔려 있다면: 앱은 `tailscale` 명령을 PATH 에 스스로 놓지 않습니다. 앱 설정의 CLI integration 에서 설치하거나(Standalone 판), App Store 판이면 명령이 앱 안에 있으니 guide/connect.ko.md 에 있는 두 줄짜리 파일을 PATH 에 두세요."
    );
    // Conditional: setup does not look whether the app is there.
    assert!(mac_en.contains("If the Tailscale app is installed") && mac_ko.contains("깔려 있다면"));
}

#[test]
fn another_system_and_another_missing_program_get_no_tailscale_app_sentence() {
    // Nothing for Linux, and nothing when the program that is missing is not `tailscale`.
    for lang in [Lang::En, Lang::Ko] {
        assert_eq!(tailscale_app_hint(lang, Os::Linux, true), "", "{lang:?}");
        assert_eq!(tailscale_app_hint(lang, Os::MacOs, false), "", "{lang:?}");
    }
}

#[test]
fn switching_capture_off_never_says_no_file_holds_the_line_when_one_may() {
    for lang in [Lang::En, Lang::Ko] {
        let none = capture_off_did(lang, 0, false);
        let left = capture_off_did(lang, 0, true);
        assert_ne!(none, left);
        assert!(!left.contains("No start-up file") && !left.contains("없습니다"), "{left}");
    }
    assert_eq!(capture_off_did(Lang::En, 0, false), "off. No start-up file holds the capture line.");
    assert_eq!(capture_off_did(Lang::En, 0, true), "off, as far as the setting goes.");
    assert_eq!(capture_off_did(Lang::En, 2, true), "off. The capture line was taken out of 2 file(s).");
}

#[test]
fn the_undo_line_of_an_engine_installed_as_the_app_bundle_says_where_tenawas_knowledge_ends() {
    let plain = engine_undo(Lang::En, "~/.local/bin", false);
    assert_eq!(
        plain,
        "tenawa never removes the engine; to remove it yourself, delete hc and herdr-core in ~/.local/bin"
    );
    for lang in [Lang::En, Lang::Ko] {
        let bundle = engine_undo(lang, "~/.local/bin", true);
        // Not "delete hc and herdr-core": the bundle was placed by the engine's own program.
        assert!(
            bundle.contains("herdr-core --hc-install-bundle") && bundle.contains("~/.local/bin"),
            "{bundle}"
        );
        assert!(bundle.contains("Herdr Core.app"), "{bundle}");
        assert!(
            !bundle.contains("delete hc and herdr-core")
                && !bundle.contains("의 hc 와 herdr-core 를 지우세요"),
            "{bundle}"
        );
    }
    let bundle = engine_undo(Lang::En, "~/.local/bin", true);
    assert!(
        bundle.contains(
            "Where that program put the bundle Herdr Core.app, and what else it placed, tenawa does not know"
        ),
        "{bundle}"
    );
}

#[test]
fn an_install_no_signature_covers_is_said_to_rest_on_the_sha256_alone() {
    for (lang, alone) in
        [(Lang::En, "this install rests on the SHA-256 alone"), (Lang::Ko, "SHA-256 확인에만")]
    {
        // A build without the app bundle, the plain program installed beside a
        // bundle that passed, and any install on Linux: no signature covers what
        // was installed.
        for signature in [Signature::NoAppBundle, Signature::BundleOnly, Signature::NoneOnLinux] {
            let said = signature_said(lang, signature);
            assert!(said.contains(alone), "{signature:?}: {said}");
        }
        // The bundle was installed and its signature covers it; or nothing was installed.
        for signature in [Signature::Verified, Signature::NotChecked] {
            let said = signature_said(lang, signature);
            assert!(!said.contains(alone), "{signature:?}: {said}");
        }
    }
    assert!(signature_said(Lang::En, Signature::Verified).contains("was checked too (codesign)"));
    assert!(signature_said(Lang::En, Signature::BundleOnly).contains("no signature covers that one"));
    assert!(
        signature_said(Lang::En, Signature::NoneOnLinux).starts_with(" On Linux no signature is checked")
    );
    assert!(
        signature_said(Lang::Ko, Signature::NoneOnLinux)
            .starts_with(" 리눅스에서는 서명을 확인하지 않습니다")
    );
    assert_eq!(signature_said(Lang::En, Signature::NotChecked), "");
}

/// The sentence names what `tenawa status` prints, in the language of
/// both: the label and the word come from where status takes them.
#[test]
fn a_computer_that_is_to_join_is_told_what_its_own_status_shows_until_then() {
    use crate::cli::status::Status;
    for lang in [Lang::En, Lang::Ko] {
        // The role line of a computer that has no role yet, as status prints it.
        let status = Status::default().as_text(lang, Default::default());
        let label = format!("{}:", role_label(lang));
        let line = status.lines().find(|line| line.starts_with(&label)).expect("status has a role line");
        let shown = format!("`{label} {}`", line[label.len()..].trim());
        let said = not_joined_said(lang, "tenawa join https://main.example --host mb");
        assert!(said.contains(&shown), "{lang:?}: `{said}` does not name {shown}");
        assert!(said.contains("tenawa join https://main.example --host mb"), "{said}");
    }
    let korean = not_joined_said(Lang::Ko, "tenawa join https://main.example");
    assert!(korean.contains("(`tenawa status` 에 `역할: 없음`)"), "{korean}");
    assert!(!korean.contains("Role") && !korean.contains("none"), "no English label in it: {korean}");
    let english = not_joined_said(Lang::En, "tenawa join https://main.example");
    assert!(english.contains("(`tenawa status` shows `Role: none`)"), "{english}");
}

#[test]
fn a_tunnel_that_is_made_but_cannot_run_is_a_failed_step_with_the_commands_to_run() {
    let made = |not_enabled: Option<&str>| Made {
        address: "https://t.example.com".to_string(),
        made_by: AddressSource::Cloudflare,
        turned_on: true,
        setups: true,
        not_started: None,
        not_enabled: not_enabled.map(|words| LoaderProblem::Said(words.to_string())),
        hand_made_set: false,
    };
    // Linux: systemd could not take the tunnel's unit. Not a remark on a step that went well.
    let (did, undo, failed) =
        made_said(Lang::En, 8362, &made(Some("Failed to connect to bus")), vec!["Before.".to_string()]);
    assert!(failed, "{did}");
    assert!(did.starts_with("FAILED: https://t.example.com is kept as the outside address"), "{did}");
    assert!(did.contains("(Failed to connect to bus), so the tunnel does not run"), "{did}");
    assert!(
        did.contains(
            "`systemctl --user daemon-reload && systemctl --user enable --now tenawa-tunnel.service`"
        ),
        "{did}"
    );
    assert!(did.contains("run `tenawa setup` again") && did.ends_with(" Before."), "{did}");
    // What was made is recorded: it can be taken away.
    assert_eq!(undo.as_deref(), Some("tenawa setup --address none"));
    assert!(made_said(Lang::Ko, 8362, &made(Some("x")), Vec::new()).2);

    let (did, undo, failed) = made_said(Lang::En, 8362, &made(None), Vec::new());
    assert!(!failed, "{did}");
    assert_eq!(
        did,
        "https://t.example.com (Cloudflare Tunnel turned on, forwarding to http://127.0.0.1:8362)."
    );
    assert_eq!(undo.as_deref(), Some("tenawa setup --address none"));
}

#[test]
fn what_became_of_the_tunnel_is_said_when_its_address_cannot_be_kept() {
    let said = |again: Option<&TurnedOff>| {
        let by_hand = by_hand_text(Lang::En, &["tailscale funnel --https=443 off".to_string()]);
        not_kept_sentence(Lang::En, "disk full", AddressSource::Tailscale, again, &by_hand)
    };
    let off = said(Some(&TurnedOff::Off { left: None }));
    assert_eq!(
        off,
        "the outside address could not be written to the settings: disk full. Tailscale Funnel, which this run had turned on, was turned off again."
    );
    let stopped = tenawa_setup::OffFailure::NotTurnedOff("Tailscale is stopped.".to_string());
    let still_on = said(Some(&TurnedOff::Failed(stopped)));
    for words in [
        "could not be turned off again (Tailscale did not turn Funnel off: Tailscale is stopped)",
        "stays in the setup record",
        "`tenawa setup --address none` or `tenawa uninstall` turns it off",
        "`tailscale funnel --https=443 off`",
    ] {
        assert!(still_on.contains(words), "`{words}` missing from: {still_on}");
    }
    // Tailscale said that the funnel is on and did not turn it off: it is on. Where the
    // tunnel's entry could not be taken away, that is not known: it may be.
    assert!(still_on.contains("): it is still on, and stays in the setup record, so that "), "{still_on}");
    let entry_left = TurnedOff::Failed(tenawa_setup::OffFailure::EntryNotUnloaded {
        entry: "tenawa.tunnel".to_string(),
        problem: LoaderProblem::NotFound("launchctl"),
    });
    let may_be_on =
        not_kept_sentence(Lang::En, "disk full", AddressSource::Cloudflare, Some(&entry_left), "x");
    assert!(
        may_be_on.contains("): it may still be on, and stays in the setup record, so that ")
            && !may_be_on.contains("is still on"),
        "{may_be_on}"
    );
    let stopped = TurnedOff::Failed(tenawa_setup::OffFailure::NotTurnedOff("stopped".to_string()));
    let korean = |again: &TurnedOff| {
        not_kept_sentence(Lang::Ko, "disk full", AddressSource::Cloudflare, Some(again), "x")
    };
    assert!(korean(&stopped).contains("). 아직 켜져 있고 준비 기록에 남아 있으므로"), "{}", korean(&stopped));
    assert!(
        korean(&entry_left).contains("). 아직 켜져 있을 수 있고 준비 기록에 남아 있으므로"),
        "{}",
        korean(&entry_left)
    );
    // The entry is unloaded and only its file could not be deleted: it is off.
    let file_left = TurnedOff::Failed(OffFailure::EntryFileLeft("/h/x.plist: Permission denied".to_string()));
    assert_eq!(
        not_kept_sentence(Lang::En, "disk full", AddressSource::Cloudflare, Some(&file_left), "x"),
        "the outside address could not be written to the settings: disk full. Cloudflare Tunnel, which this run had turned on, is off, but could not be taken away completely: the file of its auto-start entry could not be deleted (/h/x.plist: Permission denied). It stays in the setup record, so that `tenawa setup --address none` or `tenawa uninstall` takes it away. To take it away by hand: x"
    );
    assert!(
            korean(&file_left).ends_with(
                " 이번 실행이 켠 Cloudflare Tunnel 은 꺼져 있지만 끝까지 걷어 내지는 못했습니다. 자동 시작 등록의 파일을 지우지 못했습니다 (/h/x.plist: Permission denied). 준비 기록에 남아 있으므로 `tenawa setup --address none` 이나 `tenawa uninstall` 이 걷어 냅니다. 직접 걷어 내려면: x"
            ),
            "{}",
            korean(&file_left)
        );
    let not_ours = said(None);
    assert!(not_ours.contains("was not turned on by this run, so it was left as it is"), "{not_ours}");
    // What stays in the person's Cloudflare account is said as well.
    let left = TurnedOff::Off { left: Some("The tunnel `tenawa` stays in your account.".to_string()) };
    let cloudflare = not_kept_sentence(Lang::En, "disk full", AddressSource::Cloudflare, Some(&left), "x");
    assert!(
        cloudflare.ends_with("was turned off again. The tunnel `tenawa` stays in your account."),
        "{cloudflare}"
    );
}

#[test]
fn who_starts_the_engine_is_picked_again_only_when_setup_picked_it() {
    use EngineStart::{External, Own};
    let decided = |option, before, picked_before, now| {
        let decision = decide_engine_start(option, before, picked_before, now);
        (decision.start, decision.picked, decision.changed_from)
    };
    // An option decides, whatever was there.
    assert_eq!(decided(Some(Own), Some(External), Some(External), External), (Own, false, None));
    // Nothing yet: picked.
    assert_eq!(decided(None, None, None, External), (External, true, None));
    // Picked by setup, and still as picked: picked again. (That a change is said: the
    // command's test.)
    assert_eq!(decided(None, Some(External), Some(External), External), (External, true, None));
    // Chosen, of unknown origin, or changed by hand since setup picked it: it stays.
    assert_eq!(decided(None, Some(Own), None, External), (Own, false, None));
    assert_eq!(decided(None, Some(Own), Some(External), External), (Own, false, None));
}

#[test]
fn the_join_command_is_the_exact_one_to_run() {
    let answers = |main: Option<&str>, host: Option<&str>, ca: Option<&str>| Answers {
        install_engine: false,
        engine_start: None,
        role: Role::Member,
        capture: false,
        shell: None,
        start_mode: None,
        address: AddressPlan::Make(AddressChoice::None),
        cloudflare_hostname: None,
        language: None,
        default_agent: None,
        main_address: main.map(str::to_string),
        host: host.map(str::to_string),
        ca_file: ca.map(str::to_string),
    };
    assert_eq!(
        join_command(&answers(Some("https://main.example"), Some("mb"), Some("/etc/ca.pem"))),
        "tenawa join https://main.example --host mb --ca-file /etc/ca.pem"
    );
    assert_eq!(join_command(&answers(None, None, None)), "tenawa join <main computer's address>");
}

#[test]
fn a_funnel_that_could_not_be_looked_at_is_not_said_to_be_missing() {
    let reason = NoAddress::MayBeOn {
        command: None,
        status: "stopped".to_string(),
        by_hand: "tailscale x".to_string(),
    };
    for (lang, claim, unknown) in [
        (Lang::En, "did not make", "may or may not have made"),
        (Lang::Ko, "만들지 못했습니다", "만들었는지 알 수 없습니다"),
    ] {
        let said = not_made_sentence(lang, AddressSource::Tailscale, &reason, "");
        assert!(said.contains(unknown) && !said.contains(claim), "{said}");
        let seen = not_made_sentence(lang, AddressSource::Tailscale, &NoAddress::PortNotFixed, "");
        assert!(seen.contains(claim), "{seen}");
    }
}
