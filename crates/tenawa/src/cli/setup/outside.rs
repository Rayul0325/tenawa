//! The outside address: the step that makes or keeps it, and what is said of it.

use super::*;

/// Where the way to an address by hand, when port 443 is in use, is described.
pub(super) fn by_hand_pointer(lang: Lang) -> &'static str {
    lang.pick(
        "The way by hand is in guide/connect.md, \"An address under a path, when something else already uses port 443\".",
        "손으로 하는 방법은 guide/connect.ko.md 의 「443 을 다른 서비스가 이미 쓸 때, 경로 아래의 주소」에 있습니다.",
    )
}

/// What the failure sentence of the address step adds for `reason`: for
/// Tailscale's port 443 being in use, where the way by hand is described;
/// for every other reason nothing (the match names each one, so that a new
/// reason has to be placed here).
pub(super) fn busy_pointer(lang: Lang, reason: &NoAddress) -> String {
    match reason {
        NoAddress::TailscaleBusy => format!(" {}", by_hand_pointer(lang)),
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
        | NoAddress::AfterTurnedOn { .. } => String::new(),
    }
}

/// What the address line of the report adds where an address is in force:
/// it is the one a chat app is given as its MCP server address.
pub(super) fn mcp_address_clause(lang: Lang) -> &'static str {
    lang.pick(
        " This is the address to give a chat app as its MCP server address.",
        " 챗 앱에 MCP 서버 주소로 주는 주소가 이것입니다.",
    )
}

/// Whether the settings now hold an outside address `tenawa status` would
/// show (a plain address). Read again: the address step wrote it.
pub(super) fn has_usable_address(app: &App<'_>) -> bool {
    load_settings(&app.dirs.config)
        .ok()
        .and_then(|settings| settings.outside)
        .is_some_and(|outside| crate::remote::address::outside_parts(&outside.address).is_some())
}

/// What is added after "`tailscale` was not found on PATH" on a Mac and on Windows. Setup does not
/// look whether the Tailscale app is there (it finds programs through PATH only), so the sentence
/// is conditional. Nothing is added for another system or when the missing program is not
/// `tailscale`. Source of what it says about the Mac app's command:
/// https://tailscale.com/kb/1080/cli (read 2026-12-16). The Windows folder was seen on two test
/// computers on 2026-12-26.
pub(super) fn tailscale_app_hint(lang: Lang, os: Os, tailscale_missing: bool) -> &'static str {
    match (os, tailscale_missing, lang) {
        (Os::MacOs, true, Lang::En) => {
            " If the Tailscale app is installed on this Mac: the app does not put the `tailscale` command on PATH by itself. Its settings have a CLI integration section that installs it (the Standalone variant); with the App Store variant the command is inside the app, and guide/connect.md shows the two-line file that puts it on PATH."
        }
        (Os::MacOs, true, Lang::Ko) => {
            " 이 맥에 Tailscale 앱이 깔려 있다면: 앱은 `tailscale` 명령을 PATH 에 스스로 놓지 않습니다. 앱 설정의 CLI integration 에서 설치하거나(Standalone 판), App Store 판이면 명령이 앱 안에 있으니 guide/connect.ko.md 에 있는 두 줄짜리 파일을 PATH 에 두세요."
        }
        (Os::Windows, true, Lang::En) => {
            " tenawa looked in the folders of PATH only. If the Tailscale app is installed on this computer, its command is usually in C:\\Program Files\\Tailscale: add that folder to PATH, open a new window and run `tenawa setup` again."
        }
        (Os::Windows, true, Lang::Ko) => {
            " tenawa 는 PATH 의 폴더만 찾아봤습니다. 이 컴퓨터에 Tailscale 앱이 깔려 있다면 명령은 보통 C:\\Program Files\\Tailscale 에 있습니다. 그 폴더를 PATH 에 더하고 새 창을 연 뒤 `tenawa setup` 을 다시 실행하세요."
        }
        _ => "",
    }
}

/// What `none` and a missing tunnel say about getting an outside address. `cloudflare`: a
/// Cloudflare tunnel is set up on this kind of computer (not on Windows, decision 0122), so it is
/// offered.
pub(in crate::cli) fn how_to(lang: Lang, cloudflare: bool, port: u16) -> String {
    if !cloudflare {
        return match lang {
            Lang::En => format!(
                "To get one: install Tailscale and run `{PROGRAM} setup --address tailscale`; or make a tunnel of your own that forwards to http://127.0.0.1:{port} and run `{PROGRAM} address set https://<its address>`. Callers on this computer work without it."
            ),
            Lang::Ko => format!(
                "바깥 주소를 만들려면: Tailscale 을 설치하고 `{PROGRAM} setup --address tailscale` 을 실행하거나, http://127.0.0.1:{port} 로 넘겨 주는 터널을 직접 만들고 `{PROGRAM} address set https://<그 주소>` 를 실행하세요. 이 컴퓨터 안의 호출자는 바깥 주소 없이도 그대로 씁니다."
            ),
        };
    }
    match lang {
        Lang::En => format!(
            "To get one: install Tailscale and run `{PROGRAM} setup --address tailscale`; or install cloudflared, run `cloudflared tunnel login`, then `{PROGRAM} setup --address cloudflare --cloudflare-hostname <name>`; or make a tunnel of your own that forwards to http://127.0.0.1:{port} and run `{PROGRAM} address set https://<its address>`. Callers on this computer work without it."
        ),
        Lang::Ko => format!(
            "바깥 주소를 만들려면: Tailscale 을 설치하고 `{PROGRAM} setup --address tailscale` 을 실행하거나, cloudflared 를 설치하고 `cloudflared tunnel login` 뒤에 `{PROGRAM} setup --address cloudflare --cloudflare-hostname <이름>` 을 실행하거나, http://127.0.0.1:{port} 로 넘겨 주는 터널을 직접 만들고 `{PROGRAM} address set https://<그 주소>` 를 실행하세요. 이 컴퓨터 안의 호출자는 바깥 주소 없이도 그대로 씁니다."
        ),
    }
}

/// What is added where an address a Cloudflare tunnel was made for stays in the settings on a
/// computer that sets none up (Windows; only settings copied from another computer can hold
/// one). Nothing is started, stopped or looked for.
pub(super) fn tunnel_not_run(lang: Lang, os: Os, outside: &OutsideAddress) -> &'static str {
    if outside.made_by != AddressSource::Cloudflare || cloudflare_offered(os) {
        return "";
    }
    lang.pick(
        " tenawa on Windows neither starts nor stops a Cloudflare tunnel: this address works only if somebody runs that tunnel.",
        " 윈도우의 tenawa 는 Cloudflare 터널을 켜지도 끄지도 않습니다. 이 주소는 누군가 그 터널을 돌려야만 됩니다.",
    )
}

/// The outside address step: what was done, how to undo it, and whether
/// it failed. With `auto` and neither `tailscale` nor `cloudflared` there,
/// setup says how to get an address and ends well without one. A tool that
/// was asked for by name and is not there, a tool that is there but does
/// not make the address, a tunnel that is made but cannot run, and a
/// tunnel setup turned on that cannot be turned off, are a failed step.
pub(super) fn address_step(
    app: &App<'_>,
    place: &Place<'_>,
    answers: &Answers,
    settings: &Settings,
    lang: Lang,
) -> (String, Option<String>, bool) {
    let port = settings.remote.port;
    let undo = Some(format!("{PROGRAM} setup --address none"));
    let kept = |outside: &OutsideAddress| {
        let address = shown_outside_address(lang, &outside.address);
        let kept = match lang {
            Lang::En => format!("{address} ({}), as before.", maker_word(outside.made_by)),
            Lang::Ko => format!("{address} ({}), 전과 같습니다.", maker_word(outside.made_by)),
        };
        format!("{kept}{}", tunnel_not_run(lang, place.platform.os, outside))
    };
    let failed = |problem: String| (format!("{} {problem}", lang.pick("FAILED:", "실패:")), None, true);
    // No tool to make it with. `named`: the tool was asked for by name,
    // which makes this a failed step; with `auto` setup ends well without
    // an address.
    let not_installed = |names: &[&'static str], named: bool| {
        let reasons: Vec<String> =
            names.iter().map(|name| said::no_address(lang, &NoAddress::NotInstalled(name))).collect();
        let reasons = reasons.join("; ");
        let did = match (&settings.outside, lang) {
            // An address made earlier is not thrown away because a tool is
            // not on PATH right now: it stays as it is, and that is said.
            (Some(outside), Lang::En) => format!(
                "{reasons}, so nothing was made and nothing was changed: the outside address stays {} ({}), as it was.",
                shown_outside_address(lang, &outside.address),
                maker_word(outside.made_by)
            ),
            (Some(outside), Lang::Ko) => format!(
                "{reasons}. 아무것도 만들거나 바꾸지 않았습니다. 바깥 주소는 전과 같이 {} ({}) 그대로입니다.",
                shown_outside_address(lang, &outside.address),
                maker_word(outside.made_by)
            ),
            (None, Lang::En) => {
                format!(
                    "none was made ({reasons}). {}",
                    how_to(lang, cloudflare_offered(place.platform.os), port)
                )
            }
            (None, Lang::Ko) => {
                format!(
                    "만들지 못했습니다 ({reasons}). {}",
                    how_to(lang, cloudflare_offered(place.platform.os), port)
                )
            }
        };
        let kept_on = settings.outside.as_ref();
        let not_run = kept_on.map_or("", |outside| tunnel_not_run(lang, place.platform.os, outside));
        let did = format!("{did}{not_run}");
        // A Mac may have the Tailscale app and no `tailscale` command on PATH: said after the reason.
        let did =
            format!("{did}{}", tailscale_app_hint(lang, place.platform.os, names.contains(&"tailscale")));
        if named { failed(did) } else { (did, None, false) }
    };

    let choice = match &answers.address {
        AddressPlan::Keep => {
            return match &settings.outside {
                Some(outside) => (kept(outside), undo, false),
                // "None" was the answer given before.
                None => (
                    lang.pick("none, as chosen before.", "없음. 전에 고른 대로입니다.").to_string(),
                    None,
                    false,
                ),
            };
        }
        AddressPlan::Make(choice) => choice,
    };
    let tool = match choice {
        AddressChoice::None => {
            let was = settings.outside.clone();
            let remarks = match forget_address(app, lang, place, settings) {
                Ok(remarks) => remarks,
                Err(problem) => return failed(problem),
            };
            // The answer of a main computer is kept: a later run that is
            // given none does not ask again. (A computer that joins is
            // never asked.)
            if answers.role == Role::Main
                && let Err(error) = remember_no_address(place)
            {
                return failed(record_not_written(lang, &error));
            }
            let mut did = match (&was, answers.role, lang) {
                (Some(was), _, Lang::En) => {
                    format!("none: {} was taken out of the settings.", shown_outside_address(lang, &was.address))
                }
                (Some(was), _, Lang::Ko) => {
                    format!("없음: {} 를 설정에서 뺐습니다.", shown_outside_address(lang, &was.address))
                }
                // The outside address belongs to the main computer.
                (None, Role::Member, Lang::En) => {
                    "none: a computer that joins a main computer has no outside address of its own; the main computer has it.".to_string()
                }
                (None, Role::Member, Lang::Ko) => {
                    "없음: 대표 컴퓨터에 합류하는 컴퓨터는 자기 바깥 주소를 갖지 않습니다. 바깥 주소는 대표 컴퓨터에 있습니다.".to_string()
                }
                (None, Role::Main, _) => {
                    let how = how_to(lang, cloudflare_offered(place.platform.os), port);
                    format!("{}. {how}", lang.none())
                }
            };
            for remark in remarks {
                did.push_str(&format!(" {remark}"));
            }
            return (did, None, false);
        }
        AddressChoice::Manual(address) => {
            let new = OutsideAddress { address: address.clone(), made_by: AddressSource::Manual };
            return match keep_address(app, lang, place, settings, new) {
                Ok(remarks) => {
                    let mut did = match lang {
                        Lang::En => format!(
                            "{address} (written by hand). Your tunnel has to forward to http://127.0.0.1:{port}."
                        ),
                        Lang::Ko => format!(
                            "{address} (직접 적음). 터널이 http://127.0.0.1:{port} 로 넘겨 줘야 합니다."
                        ),
                    };
                    for remark in remarks {
                        did.push_str(&format!(" {remark}"));
                    }
                    (did, undo, false)
                }
                Err(problem) => failed(problem),
            };
        }
        AddressChoice::Tailscale if !has_tailscale(place) => return not_installed(&["tailscale"], true),
        AddressChoice::Tailscale => AddressSource::Tailscale,
        // Refused for what it is, not as a program that is missing (decision 0122).
        AddressChoice::Cloudflare if !cloudflare_offered(place.platform.os) => {
            return failed(format!("{}.", said::no_address(lang, &NoAddress::CloudflareNotOnWindows)));
        }
        AddressChoice::Cloudflare if !has_cloudflared(place) => {
            return not_installed(&["cloudflared"], true);
        }
        AddressChoice::Cloudflare => AddressSource::Cloudflare,
        AddressChoice::Auto => {
            // An address the person wrote by hand is theirs: it stays.
            if let Some(outside) = settings.outside.as_ref().filter(|o| o.made_by == AddressSource::Manual) {
                return (kept(outside), undo, false);
            }
            if has_tailscale(place) {
                AddressSource::Tailscale
            } else if has_cloudflared(place) {
                AddressSource::Cloudflare
            } else if cloudflare_offered(place.platform.os) {
                return not_installed(&["tailscale", "cloudflared"], false);
            } else {
                return not_installed(&["tailscale"], false);
            }
        }
    };

    // What setup turned on for an address of another kind goes first; when
    // it cannot be turned off, nothing changes.
    let mut old = match turn_off_old(lang, place, settings, Some(tool)) {
        Ok(old) => old,
        Err(problem) => return failed(problem),
    };
    if old.gone
        && let Err(error) = update_settings(app, |settings| settings.outside = None)
    {
        return failed(address_not_taken_out(lang, &error));
    }
    let made = match tool {
        AddressSource::Tailscale => {
            // (What it left on because nobody can tell whose it is is said whether the address came out or not.)
            let (made, left_on) = tailscale_on_telling(place, port);
            old.remarks.extend(left_on.map(|left| left_on_sentence(lang, &left)));
            made
        }
        _ => cloudflare_on(place, port, answers.cloudflare_hostname.as_deref(), settings.outside.as_ref()),
    };
    // The tool is there and did not make the address: a failed step.
    let made = match made {
        Ok(made) => made,
        Err(reason) => {
            let mut pointer = busy_pointer(lang, &reason);
            if matches!(reason, NoAddress::TailscaleBusy) {
                // The one more look at the status: which of the three lines
                // for a path are missing, and whether showing them is safe.
                // (Nothing is run but that read-only question; when it cannot
                // be answered, nothing more is said.)
                if let Ok(shared) = shared_443(place, port) {
                    pointer.push_str(&said::shared_lines(lang, &shared));
                }
            }
            let mut problem = not_made_sentence(lang, tool, &reason, &pointer);
            // What happened to the tunnel of before is said all the same.
            for remark in &old.remarks {
                problem.push_str(&format!(" {remark}"));
            }
            return failed(problem);
        }
    };
    // The tunnel is on and recorded as setup's. When its address cannot be
    // kept in the settings, what this run turned on is turned off again
    // right away; when that fails too, the setup record still names it.
    if let Err(error) = update_settings(app, |settings| settings.outside = Some(made.as_setting())) {
        let by_hand = by_hand_text(lang, &off_by_hand(place, &made.as_setting()));
        let again = turn_off_again(place, &made, port);
        return failed(not_kept_sentence(lang, &error.to_string(), made.made_by, again.as_ref(), &by_hand));
    }
    // There is an address now: "none" is no longer the answer that was given.
    forget_no_address(place);
    made_said(lang, port, &made, old.remarks)
}

/// The failed step: no address, and why (`pointer`: what else there is to say). That none was
/// made is claimed only where it is known: not when whether the funnel is on could not be seen.
pub(super) fn not_made_sentence(
    lang: Lang,
    tool: AddressSource,
    reason: &NoAddress,
    pointer: &str,
) -> String {
    let maker = maker_word(tool);
    let unknown = matches!(reason, NoAddress::MayBeOn { .. });
    let reason = said::no_address(lang, reason);
    match (lang, unknown) {
        (Lang::En, false) => format!(
            "{maker} did not make the outside address: {reason}.{pointer} Fix that and run setup again, or give `--address none` to go on without one."
        ),
        (Lang::Ko, false) => format!(
            "{maker} 가 바깥 주소를 만들지 못했습니다: {reason}.{pointer} 고친 뒤 setup 을 다시 실행하거나, 바깥 주소 없이 하려면 `--address none` 을 주세요."
        ),
        (Lang::En, true) => format!(
            "{maker} may or may not have made the outside address: {reason}. Run setup again once Tailscale answers."
        ),
        (Lang::Ko, true) => format!(
            "{maker} 가 바깥 주소를 만들었는지 알 수 없습니다: {reason}. Tailscale 이 답하게 된 뒤 setup 을 다시 실행하세요."
        ),
    }
}

/// What is said when the tunnel is on but its address could not be written
/// to the settings (`error`): what became of the tunnel. `again` is what
/// turning it off again came to (`None`: this run had not turned it on).
pub(super) fn not_kept_sentence(
    lang: Lang,
    error: &str,
    made_by: AddressSource,
    again: Option<&TurnedOff>,
    by_hand: &str,
) -> String {
    let maker = maker_word(made_by);
    let mut text = format!("{}.", address_not_written(lang, &error));
    text.push_str(&match (again, lang) {
        (None, Lang::En) => format!(" {maker} was not turned on by this run, so it was left as it is."),
        (None, Lang::Ko) => format!(" {maker} 은 이번 실행이 켠 것이 아니어서 그대로 두었습니다."),
        // Its entry is unloaded and only the entry's file is left: it is off.
        (Some(TurnedOff::Failed(why @ OffFailure::EntryFileLeft(_))), Lang::En) => format!(
            " {maker}, which this run had turned on, is off, but could not be taken away completely: the file of its auto-start entry could not be deleted ({}). It stays in the setup record, so that `{PROGRAM} setup --address none` or `{PROGRAM} uninstall` takes it away. To take it away by hand: {by_hand}",
            said::off_failure(lang, why)
        ),
        (Some(TurnedOff::Failed(why @ OffFailure::EntryFileLeft(_))), Lang::Ko) => format!(
            " 이번 실행이 켠 {maker} 은 꺼져 있지만 끝까지 걷어 내지는 못했습니다. 자동 시작 등록의 파일을 지우지 못했습니다 ({}). 준비 기록에 남아 있으므로 `{PROGRAM} setup --address none` 이나 `{PROGRAM} uninstall` 이 걷어 냅니다. 직접 걷어 내려면: {by_hand}",
            said::off_failure(lang, why)
        ),
        // (That it is still on is said only where that is known; otherwise
        // that it may be.)
        (Some(TurnedOff::Failed(why)), Lang::En) => format!(
            " {maker}, which this run had turned on, could not be turned off again ({}): it {}, and stays in the setup record, so that `{PROGRAM} setup --address none` or `{PROGRAM} uninstall` turns it off. To turn it off by hand: {by_hand}",
            said::off_failure(lang, why),
            said::still_on(lang, why)
        ),
        (Some(TurnedOff::Failed(why)), Lang::Ko) => format!(
            " 이번 실행이 켠 {maker} 을 다시 끄지 못했습니다 ({}). {}고 준비 기록에 남아 있으므로 `{PROGRAM} setup --address none` 이나 `{PROGRAM} uninstall` 이 끕니다. 직접 끄려면: {by_hand}",
            said::off_failure(lang, why),
            said::still_on(lang, why)
        ),
        (Some(turned), Lang::En) => {
            let left = match turned {
                TurnedOff::Off { left: Some(left) } => format!(" {}", left_in_account(lang, left)),
                _ => String::new(),
            };
            format!(" {maker}, which this run had turned on, was turned off again.{left}")
        }
        (Some(turned), Lang::Ko) => {
            let left = match turned {
                TurnedOff::Off { left: Some(left) } => format!(" {}", left_in_account(lang, left)),
                _ => String::new(),
            };
            format!(" 이번 실행이 켠 {maker} 을 다시 껐습니다.{left}")
        }
    });
    text
}

/// What the outside address step says once the tunnel is made and its
/// address is in the settings: what was done, how to undo it, and whether
/// the step failed all the same (Linux: systemd could not take the
/// tunnel's unit, so the tunnel does not run). `old_remarks` is what
/// happened to the tunnel of before.
pub(super) fn made_said(
    lang: Lang,
    port: u16,
    made: &Made,
    old_remarks: Vec<String>,
) -> (String, Option<String>, bool) {
    let undo = Some(format!("{PROGRAM} setup --address none"));
    let maker = maker_word(made.made_by);
    // (That the service manager's program is not there is said in the
    // person's language; what it said itself stays as it came.)
    let not_enabled = made.not_enabled.as_ref().map(|why| said::loader_problem(lang, why));
    let mut did = match (&not_enabled, made.setups, made.turned_on, lang) {
        (Some(why), _, _, Lang::En) => format!(
            "FAILED: {} is kept as the outside address and the tunnel's files are in place, but systemd could not take the tunnel's unit ({why}), so the tunnel does not run. Run `{}`, or run `{PROGRAM} setup` again (it takes the unit again). `{PROGRAM} uninstall` takes away what was made.",
            made.address,
            enable_commands(EntryKind::Tunnel).join(" && ")
        ),
        (Some(why), _, _, Lang::Ko) => format!(
            "실패: {} 를 바깥 주소로 적었고 터널의 파일도 자리에 있지만, systemd 가 터널의 유닛을 받아들이지 못해 ({why}) 터널이 돌지 않습니다. `{}` 를 실행하거나 `{PROGRAM} setup` 을 다시 실행하세요 (유닛을 다시 올립니다). 만든 것은 `{PROGRAM} uninstall` 이 걷어 냅니다.",
            made.address,
            enable_commands(EntryKind::Tunnel).join(" && ")
        ),
        (None, true, true, Lang::En) => {
            format!("{} ({maker} turned on, forwarding to http://127.0.0.1:{port}).", made.address)
        }
        (None, true, true, Lang::Ko) => {
            format!("{} ({maker} 을 켰습니다. http://127.0.0.1:{port} 로 넘겨 줍니다).", made.address)
        }
        (None, true, false, Lang::En) => format!("{} ({maker} was already on).", made.address),
        (None, true, false, Lang::Ko) => format!("{} ({maker} 은 이미 켜져 있습니다).", made.address),
        (None, false, _, Lang::En) if made.hand_made_set => format!(
            "{} (the three {maker} lines under that path, each forwarding to tenawa, that setup has no record of turning on: they are used as they are, and setup never turns them off; to turn them off yourself, run each of `{}`).",
            made.address,
            hand_made_off_by_hand(&made.address).join("`, `")
        ),
        (None, false, _, Lang::Ko) if made.hand_made_set => format!(
            "{} (그 경로의 {maker} 줄 셋이 각각 tenawa 로 넘겨 주고 있고, 준비 명령이 켠 것으로 기록돼 있지 않아 그대로 씁니다. 준비 명령은 이것을 끄지 않습니다. 직접 끄려면 `{}` 를 하나씩 실행하세요).",
            made.address,
            hand_made_off_by_hand(&made.address).join("`, `")
        ),
        (None, false, _, Lang::En) => format!(
            "{} (a {maker} that was there before setup and forwards to tenawa: it is used as it is, and tenawa never turns it off).",
            made.address
        ),
        (None, false, _, Lang::Ko) => format!(
            "{} (준비 명령 전부터 있던 {maker} 가 tenawa 로 넘겨 주고 있어 그대로 씁니다. tenawa 는 이것을 끄지 않습니다).",
            made.address
        ),
    };
    for remark in old_remarks {
        did.push_str(&format!(" {remark}"));
    }
    if let Some(why) = &made.not_started {
        let why = said::loader_problem(lang, why);
        did.push_str(&match lang {
            Lang::En => format!(" The tunnel is not running yet ({why})."),
            Lang::Ko => format!(" 터널이 아직 돌고 있지 않습니다 ({why})."),
        });
    }
    (did, undo, made.not_enabled.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::fake_windows::Computer;
    use crate::cli::testing::process;

    /// The address step on a Windows `computer`: what it says and whether it failed. The
    /// computer's boundary runs `reg.exe` and the engine only, so a tunnel program that was
    /// run would stop the test.
    fn step(computer: &Computer, lang: Lang, choice: AddressChoice) -> (String, bool) {
        let process = process(&["setup"]);
        computer.with(|place| {
            let app = App {
                process: &process,
                dirs: place.dirs.clone(),
                settings: Ok(Settings::default()),
                lang,
                tools: crate::assemble::tool_set().unwrap(),
            };
            let answers = Answers {
                install_engine: false,
                engine_start: None,
                role: Role::Main,
                capture: false,
                shell: None,
                start_mode: None,
                address: AddressPlan::Make(choice.clone()),
                cloudflare_hostname: Some("me.example".to_string()),
                language: None,
                default_agent: None,
                main_address: None,
                host: None,
                ca_file: None,
            };
            let (did, _, failed) = address_step(&app, place, &answers, &Settings::default(), lang);
            (did, failed)
        })
    }

    /// The address step on `computer` with the settings holding `outside`.
    fn step_over(
        computer: &Computer,
        lang: Lang,
        outside: &OutsideAddress,
        address: AddressPlan,
    ) -> (String, bool) {
        let process = computer.process(&["setup"]);
        computer.with(|place| {
            let settings = Settings { outside: Some(outside.clone()), ..Settings::default() };
            let app = App {
                process: &process,
                dirs: place.dirs.clone(),
                settings: Ok(settings.clone()),
                lang,
                tools: crate::assemble::tool_set().unwrap(),
            };
            let answers = Answers {
                install_engine: false,
                engine_start: None,
                role: Role::Main,
                capture: false,
                shell: None,
                start_mode: None,
                address,
                cloudflare_hostname: None,
                language: None,
                default_agent: None,
                main_address: None,
                host: None,
                ca_file: None,
            };
            let (did, _, failed) = address_step(&app, place, &answers, &settings, lang);
            (did, failed)
        })
    }

    /// Settings copied from another computer can hold the address of a Cloudflare tunnel: on
    /// Windows nothing is started or stopped for it, and that is said.
    #[test]
    fn on_windows_a_cloudflare_address_of_the_settings_is_said_to_be_nobodys_to_run_here() {
        let cloudflare =
            OutsideAddress { address: "https://me.example".to_string(), made_by: AddressSource::Cloudflare };
        let by_hand = OutsideAddress { made_by: AddressSource::Manual, ..cloudflare.clone() };
        for (lang, not_run, not_stopped) in [
            (
                Lang::En,
                "neither starts nor stops a Cloudflare tunnel",
                "earlier Cloudflare address is not stopped by this",
            ),
            (
                Lang::Ko,
                "Cloudflare 터널을 켜지도 끄지도 않습니다",
                "이전 Cloudflare 주소의 터널이 아직 돌고 있다면 이것으로 멈추지 않습니다",
            ),
        ] {
            // Only Windows says that it runs no such tunnel: a Mac or Linux does.
            for os in [Os::MacOs, Os::Linux] {
                assert_eq!(tunnel_not_run(lang, os, &cloudflare), "", "{os:?}");
            }
            assert_ne!(tunnel_not_run(lang, Os::Windows, &cloudflare), "");
            let computer = Computer::new("cloudflare-kept");
            // Kept as it is: with no answer, and when a tunnel program that is asked for is
            // not there.
            for address in [AddressPlan::Keep, AddressPlan::Make(AddressChoice::Tailscale)] {
                let (did, _) = step_over(&computer, lang, &cloudflare, address);
                assert!(did.contains("https://me.example") && did.contains(not_run), "{did}");
            }
            let (did, _) = step_over(&computer, lang, &by_hand, AddressPlan::Keep);
            assert!(!did.contains(not_run), "{did}");
            // Taken out, or another put in its place: the tunnel is not stopped by that.
            for choice in [AddressChoice::None, AddressChoice::Manual("https://new.example".to_string())] {
                let (did, failed) = step_over(&computer, lang, &cloudflare, AddressPlan::Make(choice));
                assert!(!failed && did.contains(not_stopped), "{did}");
                let (did, _) = step_over(&computer, lang, &by_hand, AddressPlan::Make(AddressChoice::None));
                assert!(!did.contains(not_stopped), "{did}");
            }
            let changed = computer.log.borrow().iter().any(|line| line.starts_with("tailscale "));
            assert!(!changed, "something was run");
        }
    }

    #[test]
    fn on_windows_no_cloudflare_tunnel_is_offered_and_a_missing_tailscale_has_its_usual_folder() {
        let computer = Computer::new("address-step");
        // A `cloudflared` that is there changes nothing: none is set up on Windows.
        computer.program_file(&computer.folder_on_path().join("cloudflared.exe"));
        for (lang, refused) in [
            (Lang::En, "FAILED: tenawa does not set up a Cloudflare tunnel on Windows."),
            (Lang::Ko, "실패: 윈도우에서는 tenawa 가 Cloudflare 터널을 만들지 않습니다."),
        ] {
            let (did, failed) = step(&computer, lang, AddressChoice::Cloudflare);
            assert!(failed && did.starts_with(refused), "{did}");
            assert!(!did.contains("PATH"), "{did}");

            for (choice, named) in [(AddressChoice::Tailscale, true), (AddressChoice::Auto, false)] {
                let (did, failed) = step(&computer, lang, choice);
                assert_eq!(failed, named, "{did}");
                assert!(did.contains(r"C:\Program Files\Tailscale"), "{did}");
                assert!(!did.contains("cloudflare"), "{did}");
                assert!(did.contains("setup --address tailscale") && did.contains("address set"), "{did}");
            }
            // "No outside address" says how to get one, without it too.
            let (did, failed) = step(&computer, lang, AddressChoice::None);
            assert!(!failed && did.contains("setup --address tailscale"), "{did}");
            assert!(!did.contains("cloudflare"), "{did}");
        }
    }
}
