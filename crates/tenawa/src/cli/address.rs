//! `tenawa address set <address>`: write the outside address by hand, for
//! a tunnel the person made themselves.
//!
//! Only an encrypted address (`https://`) is taken; anything else is
//! `invalid_input`. A computer that is joined to a main computer has no
//! outside address: there it is refused, with what to do instead.
//!
//! The address is kept in the settings as made `manual`. The running
//! service notices and takes requests for it; the tunnel has to forward to
//! the remote entrance on this computer (`http://127.0.0.1:<[remote]
//! port>`). A tunnel that `tenawa setup` had turned on before is turned
//! off first: from now on the person's own tunnel is the one. When it
//! cannot be turned off, nothing is changed and the command fails, saying
//! what to do.
//!
//! What setup turned on is found in two places: the outside address in the
//! settings, and the setup record, which also names what a run turned on
//! whose address never reached the settings (a later step of that run
//! failed). Both are turned off here.

use super::here::{
    Here, address_not_taken_out, address_not_written, by_hand_text, maker_word, record_unreadable_sentence,
    settings_unusable, turned_off_sentence, update_settings,
};
use super::status::{shown_main_address, shown_outside_address};
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out, said};
use crate::lang::{Lang, Words};
use clap::{Arg, ArgMatches};
use tenawa_setup::address::{
    behind_hand_made_set, hand_made_off_by_hand, off_by_hand, recorded_checked, turn_off, turn_off_recorded,
};
use tenawa_setup::made::forget_no_address;
use tenawa_setup::{OffFailure, Place, TurnedOff, outside_address};
use tenawa_store::{AddressSource, OutsideAddress, Role, Settings};

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "address",
        about: Words::new(
            "Write the outside address by hand (`address set https://...`)",
            "바깥 주소를 직접 적습니다 (`address set https://...`)",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            command
                .arg(
                    Arg::new("action").value_name("set").required(true).value_parser(["set"]).help(
                        lang.pick("`set` writes the address", "`set` 은 주소를 적습니다").to_string(),
                    ),
                )
                .arg(
                    Arg::new("address").value_name("ADDRESS").required(true).help(
                        lang.pick(
                            "The address this computer is reached under from outside. Only an encrypted address (https://...) is taken",
                            "바깥에서 이 컴퓨터에 닿는 주소. 암호화된 주소(https://...)만 받습니다",
                        )
                        .to_string(),
                    ),
                )
        },
        run,
    }
}

/// Why a computer that is joined to a main computer gets no outside
/// address, as `<code>: <sentence>`; `None` on any other computer.
pub(crate) fn refused_on_member(settings: &Settings, lang: Lang) -> Option<String> {
    (settings.role == Some(Role::Member)).then(|| {
        let main = settings
            .main_address
            .as_deref()
            .and_then(shown_main_address)
            .map(|address| format!(" ({address})"))
            .unwrap_or_default();
        match lang {
            Lang::En => format!(
                "unsupported: This computer is joined to a main computer{main}. The outside address belongs to the main computer: set it there. To make this computer a main computer itself, run `tenawa leave` first."
            ),
            Lang::Ko => format!(
                "unsupported: 이 컴퓨터는 대표 컴퓨터{main} 에 합류해 있습니다. 바깥 주소는 대표 컴퓨터의 것이니 거기서 정하세요. 이 컴퓨터를 대표 컴퓨터로 만들려면 먼저 `tenawa leave` 를 실행하세요."
            ),
        }
    })
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let text = matches.get_one::<String>("address").cloned().unwrap_or_default();
    // Refused here, before anything is looked at or changed.
    let address = match outside_address(&text) {
        Ok(address) => address,
        Err(error) => {
            out.complain(&format!("invalid_input: {}", said::address(app.lang, &error)));
            return EXIT_FAILED;
        }
    };
    let settings = match &app.settings {
        Ok(settings) => settings,
        Err(problem) => {
            out.complain(&settings_unusable(app.lang, problem));
            return EXIT_FAILED;
        }
    };
    if let Some(refusal) = refused_on_member(settings, app.lang) {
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
    let new = OutsideAddress { address, made_by: AddressSource::Manual };
    let kept = here.with(app, |place| keep_address(app, app.lang, place, settings, new.clone()));
    match kept {
        Ok(remarks) => {
            let port = settings.remote.port;
            out.say(&match app.lang {
                Lang::En => format!(
                    "Outside address: {} (written by hand). Your tunnel has to forward to http://127.0.0.1:{port}. Undo: tenawa setup --address none",
                    new.address
                ),
                Lang::Ko => format!(
                    "바깥 주소: {} (직접 적음). 터널이 http://127.0.0.1:{port} 로 넘겨 줘야 합니다. 되돌리기: tenawa setup --address none",
                    new.address
                ),
            });
            if port == 0 {
                out.say(app.pick(
                    "`[remote] port` is 0 in the settings (the system picks one each time): set a fixed port so that the tunnel has something to forward to.",
                    "설정의 `[remote] port` 가 0 입니다 (매번 시스템이 고릅니다). 터널이 넘겨 줄 곳이 있도록 고정 포트를 적으세요.",
                ));
            }
            for remark in remarks {
                out.say(&remark);
            }
            EXIT_OK
        }
        Err(problem) => {
            out.complain(&problem);
            EXIT_FAILED
        }
    }
}

/// What turning off the outside address in the settings came to.
pub(crate) struct OldOff {
    /// What the person should know about it.
    pub remarks: Vec<String>,
    /// Whether nothing of it is on any more (setup's tunnel is off, or was
    /// off already). An address written by hand, or a tunnel that was there
    /// before setup, stays as it is: `false`.
    pub gone: bool,
}

/// Turn off what setup turned on for the outside address the settings
/// hold, unless that address is of the kind `keep` (it stays); and what the
/// setup record says an earlier run turned on without its address ever
/// reaching the settings, unless it is of the kind `keep` (the run that
/// asked for that kind takes it up again). `Err` when something could not
/// be turned off: then nothing is changed, the address stays in the
/// settings and the record as it is (a later run tries again), and the
/// sentence says what is left and how to finish.
pub(crate) fn turn_off_old(
    lang: Lang,
    place: &Place<'_>,
    settings: &Settings,
    keep: Option<AddressSource>,
) -> Result<OldOff, String> {
    let port = settings.remote.port;
    // What the setup record names is read first: when it cannot be read,
    // what setup turned on is not known, and nothing is turned off.
    let named =
        recorded_checked(place).map_err(|unreadable| record_unreadable_sentence(lang, place, &unreadable))?;
    let mut off = OldOff { remarks: Vec::new(), gone: false };
    if let Some(old) = settings.outside.as_ref().filter(|old| Some(old.made_by) != keep) {
        let mut turned = turn_off(place, old, port);
        // An address that was there before setup (and so is left on) may be
        // the person's hand-made set of three Tailscale lines: then all
        // three are named for turning off by hand, not only the one the
        // address says. (One read-only look at the status.)
        if matches!(turned, TurnedOff::NotSetups { .. }) && behind_hand_made_set(place, old, port) {
            turned = TurnedOff::NotSetups { how: hand_made_off_by_hand(&old.address).join("\n") };
        }
        if let TurnedOff::Failed(why) = &turned {
            let by_hand = by_hand_text(lang, &off_by_hand(place, old));
            return Err(not_off_sentence(lang, &old.address, why, &by_hand));
        }
        off.gone =
            matches!(turned, TurnedOff::Off { .. } | TurnedOff::LeftAlone | TurnedOff::LeftOnUnknown(_));
        off.remarks.extend(turned_off_sentence(lang, &turned));
    }
    // What only the setup record still names.
    let in_settings = settings.outside.as_ref().map(|outside| outside.made_by);
    for (kind, by_hand) in named {
        if Some(kind) == keep || Some(kind) == in_settings {
            continue;
        }
        let turned = turn_off_recorded(place, kind, port);
        if let TurnedOff::Failed(why) = &turned {
            return Err(left_on_sentence(lang, kind, why, &by_hand_text(lang, &by_hand)));
        }
        off.remarks.extend(turned_off_sentence(lang, &turned));
    }
    Ok(off)
}

/// What is said when the tunnel setup turned on for the address in the
/// settings (`address`) could not be turned off (`why`): it stays in the
/// settings, and how to go on. That it is still on is said only where that
/// is known ([`said::still_on`]); otherwise that it may be. Where its entry
/// is unloaded and only the entry's file is left, it is off, and something
/// was changed: that is said as it is.
fn not_off_sentence(lang: Lang, address: &str, why: &OffFailure, by_hand: &str) -> String {
    // (The address is the one of the settings: only a plain one is printed.)
    let address = &shown_outside_address(lang, address);
    let (reason, still_on) = (said::off_failure(lang, why), said::still_on(lang, why));
    if let OffFailure::EntryFileLeft(_) = why {
        return match lang {
            Lang::En => format!(
                "the tunnel setup turned on for {address} is off now, but could not be taken away completely: the file of its auto-start entry could not be deleted ({reason}). So it stays in the settings: run this again when that is fixed, or take the entry away by hand and run this again. By hand: {by_hand}"
            ),
            Lang::Ko => format!(
                "준비 명령이 {address} 에 켠 터널은 지금 꺼져 있지만 끝까지 걷어 내지는 못했습니다. 자동 시작 등록의 파일을 지우지 못했습니다 ({reason}). 그래서 설정에 그대로 두었습니다. 그 문제를 고친 뒤 다시 실행하거나, 등록을 직접 걷어 내고 다시 실행하세요. 직접 걷어 내려면: {by_hand}"
            ),
        };
    }
    match lang {
        Lang::En => format!(
            "the tunnel setup turned on for {address} could not be turned off ({reason}). It {still_on}, so it stays in the settings and nothing was changed: run this again when that is fixed, or turn it off by hand and run this again. By hand: {by_hand}"
        ),
        Lang::Ko => format!(
            "준비 명령이 {address} 에 켠 터널을 끄지 못했습니다 ({reason}). {still_on}으므로 설정에 그대로 두었고 아무것도 바꾸지 않았습니다. 그 문제를 고친 뒤 다시 실행하거나, 직접 끄고 다시 실행하세요. 직접 끄려면: {by_hand}"
        ),
    }
}

/// What is said when something an earlier run turned on, which only the
/// setup record names, could not be turned off (`why`). That it is still
/// on is said only where that is known ([`said::still_on`]); otherwise
/// that it may be. Where its entry is unloaded and only the entry's file
/// is left, it is off, and something was changed: that is said as it is.
fn left_on_sentence(lang: Lang, kind: AddressSource, why: &OffFailure, by_hand: &str) -> String {
    let maker = maker_word(kind);
    let (reason, still_on) = (said::off_failure(lang, why), said::still_on(lang, why));
    if let OffFailure::EntryFileLeft(_) = why {
        return match lang {
            Lang::En => format!(
                "the {maker} an earlier run of setup turned on (its address never reached the settings) is off now, but could not be taken away completely: the file of its auto-start entry could not be deleted ({reason}). So it stays in the setup record: run this again when that is fixed, or take the entry away by hand and run this again. By hand: {by_hand}"
            ),
            Lang::Ko => format!(
                "이전 준비 명령이 켠 {maker} (그 주소는 설정에 적히지 못했습니다) 은 지금 꺼져 있지만 끝까지 걷어 내지는 못했습니다. 자동 시작 등록의 파일을 지우지 못했습니다 ({reason}). 그래서 준비 기록에 그대로 두었습니다. 그 문제를 고친 뒤 다시 실행하거나, 등록을 직접 걷어 내고 다시 실행하세요. 직접 걷어 내려면: {by_hand}"
            ),
        };
    }
    match lang {
        Lang::En => format!(
            "the {maker} an earlier run of setup turned on (its address never reached the settings) could not be turned off ({reason}). It {still_on}, so it stays in the setup record and nothing was changed: run this again when that is fixed, or turn it off by hand and run this again. By hand: {by_hand}"
        ),
        Lang::Ko => format!(
            "이전 준비 명령이 켠 {maker} (그 주소는 설정에 적히지 못했습니다) 을 끄지 못했습니다 ({reason}). {still_on}으므로 준비 기록에 그대로 두었고 아무것도 바꾸지 않았습니다. 그 문제를 고친 뒤 다시 실행하거나, 직접 끄고 다시 실행하세요. 직접 끄려면: {by_hand}"
        ),
    }
}

/// Keep `new` as the outside address. A tunnel setup had turned on for
/// another kind of address is turned off first; when that cannot be done,
/// nothing is changed. The answer is what the person should know.
pub(crate) fn keep_address(
    app: &App<'_>,
    lang: Lang,
    place: &Place<'_>,
    settings: &Settings,
    new: OutsideAddress,
) -> Result<Vec<String>, String> {
    let old = turn_off_old(lang, place, settings, Some(new.made_by))?;
    update_settings(app, |settings| settings.outside = Some(new))
        .map_err(|error| address_not_written(lang, &error))?;
    // There is an address now: "none" is no longer the answer that was given.
    forget_no_address(place);
    Ok(old.remarks)
}

/// Forget the outside address, and turn off what setup had turned on for
/// it, and what the setup record says an earlier run turned on. When that
/// cannot be done, the address stays in the settings. The answer is what
/// the person should know. (Nothing is written where there is nothing to
/// forget.)
pub(crate) fn forget_address(
    app: &App<'_>,
    lang: Lang,
    place: &Place<'_>,
    settings: &Settings,
) -> Result<Vec<String>, String> {
    let old = turn_off_old(lang, place, settings, None)?;
    if settings.outside.is_some() {
        update_settings(app, |settings| settings.outside = None)
            .map_err(|error| address_not_taken_out(lang, &error))?;
    }
    Ok(old.remarks)
}

#[cfg(test)]
mod tests {
    use super::super::EXIT_USAGE;
    use super::super::testing::{process, run_line};
    use super::*;
    use tenawa_setup::AddressError;

    const SECRET_ADDRESS: &str = "https://user:fake-pass-word@main.example/?key=fake-key-word";

    #[test]
    fn a_joined_computer_is_refused_without_a_main_address_that_is_not_plain() {
        let settings = Settings {
            role: Some(Role::Member),
            main_address: Some(SECRET_ADDRESS.to_string()),
            ..Settings::default()
        };
        for lang in [Lang::En, Lang::Ko] {
            let said = refused_on_member(&settings, lang).unwrap();
            assert!(
                !said.contains("fake-") && !said.contains("main.example") && !said.contains("()"),
                "{said}"
            );
        }
        // A plain one is named, as before.
        let plain = Settings { main_address: Some("https://main.example".to_string()), ..settings };
        assert!(refused_on_member(&plain, Lang::En).unwrap().contains("(https://main.example)"));
    }

    #[test]
    fn a_tunnel_that_cannot_be_turned_off_is_said_without_an_address_that_is_not_plain() {
        for why in [
            OffFailure::NotInstalled("tailscale"),
            OffFailure::EntryFileLeft("permission denied".to_string()),
        ] {
            for lang in [Lang::En, Lang::Ko] {
                let said = not_off_sentence(lang, SECRET_ADDRESS, &why, "tailscale funnel off");
                assert!(!said.contains("fake-") && !said.contains("main.example"), "{said}");
                assert!(said.contains(super::super::status::not_usable_address(lang)), "{said}");
            }
        }
    }

    #[test]
    fn an_address_that_is_not_encrypted_is_refused_as_invalid_input() {
        // By `address set`, and by `setup --address`: before anything is looked at.
        for address in [
            "http://me.example",
            "http://127.0.0.1:8362",
            "me.example",
            "ws://me.example",
            "HTTP://me.example",
        ] {
            for words in [&["address", "set", address][..], &["setup", "--address", address]] {
                let (code, out, err) = run_line(&process(words));
                assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{words:?}");
                assert!(err.contains("invalid_input") && err.contains("https://"), "{words:?}: {err}");
            }
        }
    }

    #[test]
    fn an_address_that_is_stored_is_one_the_remote_entrance_can_use() {
        // Every address `address set` stores is one the entrance serves under,
        // exactly as stored; the entrance takes no address the rule of
        // `address set` refuses for its form (it does not judge hosts and ports).
        for address in [
            "https://me.example",
            "https://Me.Example/",
            "HTTPS://me.example",
            "https://me.example:8443/tenawa",
            "https://me.example/a/b/",
            "https://203.0.113.7",
            "https://",
            "https://user@me.example",
            "https://me.example/?x=1",
            "https://me.example/#top",
            "https://me.example/a//b",
            "https://me.example/../x",
            "https://:443",
            "https://me.example:",
            "https://me exam.ple",
            "https://a..b",
            "https://host:abc",
            "https://localhost",
        ] {
            let usable = |stored: &str| crate::remote::address::outside_parts(stored);
            match outside_address(address) {
                Ok(stored) => {
                    let (authority, path) =
                        usable(&stored).unwrap_or_else(|| panic!("{address} -> {stored}"));
                    assert_eq!(stored, format!("https://{authority}{path}"), "{address}");
                }
                Err(AddressError::NotPlain | AddressError::NotEncrypted) => {
                    assert_eq!(usable(address), None, "{address}");
                }
                Err(_) => {}
            }
        }
    }

    #[test]
    fn a_tunnel_that_could_not_be_turned_off_is_said_to_be_on_only_where_that_is_known() {
        use tenawa_setup::LoaderProblem;
        let (address, by_hand) = ("https://t.example.com", "`tailscale funnel --https=443 off`.");
        // Tailscale said that the funnel is on, and did not turn it off: it is on.
        let refused = OffFailure::NotTurnedOff("Tailscale is stopped.".to_string());
        assert_eq!(
            not_off_sentence(Lang::En, address, &refused, by_hand),
            "the tunnel setup turned on for https://t.example.com could not be turned off (Tailscale did not turn Funnel off: Tailscale is stopped). It is still on, so it stays in the settings and nothing was changed: run this again when that is fixed, or turn it off by hand and run this again. By hand: `tailscale funnel --https=443 off`."
        );
        assert!(
            not_off_sentence(Lang::Ko, address, &refused, by_hand)
                .contains("). 아직 켜져 있으므로 설정에 그대로 두었고")
        );
        assert!(
            left_on_sentence(Lang::En, AddressSource::Tailscale, &refused, by_hand)
                .contains("). It is still on, so it stays in the setup record and nothing was changed: ")
        );
        assert!(
            left_on_sentence(Lang::Ko, AddressSource::Tailscale, &refused, by_hand)
                .contains("). 아직 켜져 있으므로 준비 기록에 그대로 두었고")
        );

        // The tunnel's entry could not be taken away (it is in place, and loads at the next
        // login: not known to be on), the tool is not there, or it could not be asked.
        let entry_left = |problem: LoaderProblem| OffFailure::EntryNotUnloaded {
            entry: "tenawa.tunnel".to_string(),
            problem,
        };
        let not_known = [
            entry_left(LoaderProblem::NotFound("launchctl")),
            entry_left(LoaderProblem::Said("`launchctl bootout x` failed: busy".to_string())),
            OffFailure::NotInstalled("tailscale"),
            OffFailure::NotAsked("Tailscale is stopped.".to_string()),
        ];
        assert_eq!(
            not_off_sentence(Lang::En, address, &not_known[0], by_hand),
            "the tunnel setup turned on for https://t.example.com could not be turned off (the auto-start entry `tenawa.tunnel` could not be unloaded (`launchctl` was not found on PATH), so it was left as it is). It may still be on, so it stays in the settings and nothing was changed: run this again when that is fixed, or turn it off by hand and run this again. By hand: `tailscale funnel --https=443 off`."
        );
        for why in &not_known {
            let english = not_off_sentence(Lang::En, address, why, by_hand);
            assert!(
                english
                    .contains("). It may still be on, so it stays in the settings and nothing was changed: ")
                    && !english.contains("is still on"),
                "{english}"
            );
            let korean = not_off_sentence(Lang::Ko, address, why, by_hand);
            assert!(korean.contains("). 아직 켜져 있을 수 있으므로 설정에 그대로 두었고"), "{korean}");
            let english = left_on_sentence(Lang::En, AddressSource::Cloudflare, why, by_hand);
            assert!(
                english.contains(
                    "). It may still be on, so it stays in the setup record and nothing was changed: "
                ) && !english.contains("is still on"),
                "{english}"
            );
            let korean = left_on_sentence(Lang::Ko, AddressSource::Cloudflare, why, by_hand);
            assert!(korean.contains("). 아직 켜져 있을 수 있으므로 준비 기록에 그대로 두었고"), "{korean}");
        }

        // The entry is unloaded and only its file could not be deleted: the tunnel is off,
        // and something was changed. Neither "still on" nor "nothing was changed" is said.
        let file_left = OffFailure::EntryFileLeft("/h/tenawa.tunnel.plist: Permission denied".to_string());
        assert_eq!(
            not_off_sentence(Lang::En, address, &file_left, "x"),
            "the tunnel setup turned on for https://t.example.com is off now, but could not be taken away completely: the file of its auto-start entry could not be deleted (/h/tenawa.tunnel.plist: Permission denied). So it stays in the settings: run this again when that is fixed, or take the entry away by hand and run this again. By hand: x"
        );
        assert_eq!(
            left_on_sentence(Lang::En, AddressSource::Cloudflare, &file_left, "x"),
            "the Cloudflare Tunnel an earlier run of setup turned on (its address never reached the settings) is off now, but could not be taken away completely: the file of its auto-start entry could not be deleted (/h/tenawa.tunnel.plist: Permission denied). So it stays in the setup record: run this again when that is fixed, or take the entry away by hand and run this again. By hand: x"
        );
        assert_eq!(
            not_off_sentence(Lang::Ko, address, &file_left, "x"),
            "준비 명령이 https://t.example.com 에 켠 터널은 지금 꺼져 있지만 끝까지 걷어 내지는 못했습니다. 자동 시작 등록의 파일을 지우지 못했습니다 (/h/tenawa.tunnel.plist: Permission denied). 그래서 설정에 그대로 두었습니다. 그 문제를 고친 뒤 다시 실행하거나, 등록을 직접 걷어 내고 다시 실행하세요. 직접 걷어 내려면: x"
        );
        assert_eq!(
            left_on_sentence(Lang::Ko, AddressSource::Cloudflare, &file_left, "x"),
            "이전 준비 명령이 켠 Cloudflare Tunnel (그 주소는 설정에 적히지 못했습니다) 은 지금 꺼져 있지만 끝까지 걷어 내지는 못했습니다. 자동 시작 등록의 파일을 지우지 못했습니다 (/h/tenawa.tunnel.plist: Permission denied). 그래서 준비 기록에 그대로 두었습니다. 그 문제를 고친 뒤 다시 실행하거나, 등록을 직접 걷어 내고 다시 실행하세요. 직접 걷어 내려면: x"
        );
    }

    #[test]
    fn address_takes_set_and_an_address() {
        for line in [&["address"][..], &["address", "set"], &["address", "show", "https://me.example"]] {
            assert_eq!(run_line(&process(line)).0, EXIT_USAGE, "{line:?}");
        }
    }
}
