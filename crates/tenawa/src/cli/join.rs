//! `tenawa join <main address>` and `tenawa leave`: putting this computer
//! under a main computer, and taking it away again.
//!
//! `join` runs on the computer that wants to join. It refuses an address
//! that is not encrypted (`https://`) before anything is sent, asks the
//! main computer, shows the confirmation number it was given and waits.
//! A person at the main computer runs `tenawa approve <number>` (or
//! `deny`). After an approval this command stores the join key in the
//! owner-only data folder and writes the role, the computer's name and the
//! main address to the settings; the running service notices and puts
//! itself together as a joined computer, without a restart.
//!
//! The join key is never printed.
//!
//! `leave` tells the main computer (through the running service, or by
//! itself when the service is not running) and forgets the key and the
//! main address. When the main computer cannot be told, this computer
//! leaves all the same and says that its connection has to be revoked
//! there.

use super::local_time::local_time;
use super::status::shown_main_address;
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out};
use crate::channel::ending;
use crate::lang::{Lang, Words};
use crate::ops::{OP_LEAVE, forget_main};
use crate::process::LocalZone;
use clap::{Arg, ArgMatches};
use std::path::PathBuf;
use tenawa_core::{ErrorCode, ToolError};
use tenawa_link::{
    HttpsTransport, JoinAnswer, ask_to_join, await_outcome, host_name, main_address, tell_leaving,
};
use tenawa_store::{ConnectionKind, Role, Secret, Store};

pub fn join_command() -> CommandSpec {
    CommandSpec {
        name: "join",
        about: Words::new(
            "Join this computer to a main computer (approved there by its confirmation number)",
            "이 컴퓨터를 대표 컴퓨터에 합류시킵니다 (대표에서 확인 번호로 승인합니다)",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            command
                .arg(
                    Arg::new("address").value_name("MAIN_ADDRESS").required(true).help(
                        lang.pick(
                            "The main computer's address. Only an encrypted address (https://...) is taken",
                            "대표 컴퓨터의 주소. 암호화된 주소(https://...)만 받습니다",
                        )
                        .to_string(),
                    ),
                )
                .arg(
                    Arg::new("host").long("host").value_name("NAME").help(
                        lang.pick(
                            "The name this computer is known by among the computers (default: its own name)",
                            "여러 컴퓨터 사이에서 이 컴퓨터를 부를 이름 (기본: 컴퓨터 이름)",
                        )
                        .to_string(),
                    ),
                )
                .arg(
                    Arg::new("ca-file").long("ca-file").value_name("FILE").help(
                        lang.pick(
                            "A PEM file with certificate authorities trusted for the main address in addition (for a certificate of your own authority). Checking the certificate cannot be switched off",
                            "대표 주소에 대해 추가로 믿을 인증 기관(PEM 파일). 직접 만든 인증 기관의 인증서를 쓸 때 적습니다. 인증서 확인은 끌 수 없습니다",
                        )
                        .to_string(),
                    ),
                )
        },
        run: join,
    }
}

pub fn leave_command() -> CommandSpec {
    CommandSpec {
        name: "leave",
        about: Words::new(
            "Take this computer away from its main computer",
            "이 컴퓨터를 대표 컴퓨터에서 떼어 냅니다",
        ),
        hidden: false,
        args: |command, _: Lang| command,
        run: leave,
    }
}

fn refuse(out: &mut Out<'_>, error: &ToolError) -> u8 {
    out.complain(&format!("{}: {}", error.code, error.message));
    EXIT_FAILED
}

/// What this computer must be for `join` to go ahead: its settings
/// readable, not joined already, and no main computer of others.
fn may_join(app: &App<'_>) -> Result<(), ToolError> {
    let settings = app.settings.as_ref().map_err(|problem| {
        ToolError::new(ErrorCode::Internal, format!("The settings cannot be used: {problem}"))
    })?;
    if settings.role == Some(Role::Member) {
        let main = settings.main_address.as_deref().and_then(shown_main_address).unwrap_or("a main computer");
        return Err(ToolError::new(
            ErrorCode::Unsupported,
            format!("This computer is joined to {main} already. Run `tenawa leave` first."),
        ));
    }
    // There is exactly one main computer: one that others joined cannot
    // itself go under another.
    if app.dirs.data.is_dir() {
        let joined = Store::open(&app.dirs)
            .and_then(|store| store.connections())
            .map_err(|error| ToolError::new(ErrorCode::Internal, format!("{error}.")))?;
        if joined.iter().any(|connection| connection.kind == ConnectionKind::Member) {
            return Err(ToolError::new(
                ErrorCode::Unsupported,
                "Other computers are joined to this one, so it is a main computer. Revoke them first (`tenawa connections`).",
            ));
        }
    }
    Ok(())
}

fn join(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let word = |name: &str| matches.get_one::<String>(name).cloned();
    // An address that is not encrypted is refused here, before anything
    // is sent anywhere.
    let address = match main_address(&word("address").unwrap_or_default()) {
        Ok(address) => address,
        Err(error) => return refuse(out, &error),
    };
    if let Err(error) = may_join(app) {
        return refuse(out, &error);
    }
    let named = app.settings.as_ref().ok().and_then(|settings| settings.host.clone());
    let host = word("host").or(named).unwrap_or_else(|| app.process.short_host());
    if let Err(error) = host_name(&host) {
        return refuse(out, &error);
    }
    let authorities = word("ca-file").map(PathBuf::from).map(|file| match &app.process.cwd {
        Some(cwd) if file.is_relative() => cwd.join(file),
        _ => file,
    });
    let transport = match HttpsTransport::new(&address, authorities.as_deref()) {
        Ok(transport) => transport,
        Err(error) => return refuse(out, &error),
    };

    let (lang, zone) = (app.lang, app.process.local_zone);
    let waited = app.block_on(async {
        let ticket = ask_to_join(&transport, &host).await?;
        out.say(&waiting_text(&ticket.number, &ticket.expires_at, lang, zone));
        let _ = out.out.flush();
        // A line that fails for a moment does not lose the join: the main
        // computer keeps an approved key for this ticket for a short time.
        await_outcome(&transport, &ticket.ticket).await
    });
    let answer = match waited {
        Ok(Ok(answer)) => answer,
        Ok(Err(error)) => return refuse(out, &error),
        Err(problem) => {
            out.complain(&problem);
            return EXIT_FAILED;
        }
    };
    match answer {
        JoinAnswer::Approved { key, main_host } => {
            if let Err(error) = keep(app, &key, &host, &address, authorities) {
                return refuse(out, &error);
            }
            out.say(&match lang {
                Lang::En => format!(
                    "Joined: this computer is `{host}` under the main computer `{main_host}`. The service connects by itself."
                ),
                Lang::Ko => format!(
                    "합류했습니다: 이 컴퓨터는 대표 컴퓨터 `{main_host}` 아래의 `{host}` 입니다. 서비스가 스스로 연결합니다."
                ),
            });
            EXIT_OK
        }
        JoinAnswer::Denied => {
            out.complain(app.pick(
                "the request was denied on the main computer; nothing was joined",
                "대표 컴퓨터에서 요청을 거절했습니다. 합류하지 않았습니다",
            ));
            EXIT_FAILED
        }
        JoinAnswer::Gone | JoinAnswer::Waiting => {
            out.complain(app.pick(
                "the request ran out before anybody approved it; nothing was joined. Run `tenawa join` again",
                "승인되기 전에 요청이 만료되었습니다. 합류하지 않았습니다. `tenawa join` 을 다시 실행하세요",
            ));
            EXIT_FAILED
        }
    }
}

/// Keep what an approval gave: the key in the owner-only data folder, and
/// the role, the name and the main address in the settings.
fn keep(
    app: &App<'_>,
    key: &Secret,
    host: &str,
    address: &str,
    authorities: Option<PathBuf>,
) -> Result<(), ToolError> {
    let failed = |error: tenawa_store::StoreError| {
        ToolError::new(
            ErrorCode::Internal,
            format!(
                "The join was approved but could not be kept on this computer ({error}). Revoke this computer's connection on the main computer and join again."
            ),
        )
    };
    let store = Store::open(&app.dirs).map_err(failed)?;
    store.save_join_key(key).map_err(failed)?;
    let written = store.update_settings(|settings| {
        settings.role = Some(Role::Member);
        settings.host = Some(host.to_string());
        settings.main_address = Some(address.to_string());
        settings.main_ca_file = authorities;
    });
    if let Err(error) = written {
        // Without the settings the key means nothing: it does not stay.
        let _ = store.delete_join_key();
        return Err(failed(error));
    }
    Ok(())
}

fn leave(app: &App<'_>, _matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    if !is_joined(app) {
        out.complain(app.pick(
            "this computer is not joined to a main computer: there is nothing to leave",
            "이 컴퓨터는 대표 컴퓨터에 합류해 있지 않습니다. 떼어 낼 것이 없습니다",
        ));
        return EXIT_FAILED;
    }
    match leave_main(app) {
        Ok(told_main) => {
            out.say(app.pick(
                "Left: this computer is no longer joined to a main computer.",
                "떼어 냈습니다: 이 컴퓨터는 더 이상 대표 컴퓨터에 합류해 있지 않습니다.",
            ));
            if !told_main {
                out.complain(not_told(app.lang));
            }
            EXIT_OK
        }
        Err(problem) => {
            out.complain(&problem);
            EXIT_FAILED
        }
    }
}

/// What `join` says while it waits: the confirmation number, what to run
/// on the main computer, and until when the request waits (`expires_at`,
/// shown in the local time `zone`).
fn waiting_text(number: &str, expires_at: &str, lang: Lang, zone: LocalZone) -> String {
    let until = local_time(expires_at, zone);
    match lang {
        Lang::En => format!(
            "Confirmation number: {number}\nOn the main computer run: tenawa approve {number}\nWaiting for the approval (until {until}) ..."
        ),
        Lang::Ko => format!(
            "확인 번호: {number}\n대표 컴퓨터에서 실행하세요: tenawa approve {number}\n승인을 기다립니다 ({until} 까지) ..."
        ),
    }
}

/// Whether the settings say this computer is joined to a main computer.
pub(crate) fn is_joined(app: &App<'_>) -> bool {
    app.settings.as_ref().is_ok_and(|settings| settings.role == Some(Role::Member))
}

/// What is left to do on the main computer when it could not be told.
pub(crate) fn not_told(lang: Lang) -> &'static str {
    lang.pick(
        "the main computer could not be told: revoke this computer's connection there (`tenawa connections`, then `tenawa connections revoke <id>`)",
        "대표 컴퓨터에 알리지 못했습니다. 대표 컴퓨터에서 이 컴퓨터의 연결을 직접 끊으세요 (`tenawa connections`, 그다음 `tenawa connections revoke <id>`)",
    )
}

/// Take this computer away from its main computer: through the running
/// service, or by this command itself when the service is not running.
/// Whether the main computer was told; an `Err` is what went wrong, as
/// `<code>: <sentence>`.
pub(crate) fn leave_main(app: &App<'_>) -> Result<bool, String> {
    let client = app.client();
    let left = app.block_on(async {
        match client.request_through_restart(OP_LEAVE, serde_json::json!({})).await {
            Ok(done) => Ok(done["told_main"] == true),
            // No service: this command tells the main computer itself. A
            // service that refuses in words because it is stopping or
            // starting over is a service: it is said, and nothing is left.
            Err(error) if error.code == ErrorCode::ServerUnreachable && ending(&error).is_none() => {
                leave_alone(app).await
            }
            Err(error) => Err(error),
        }
    });
    match left {
        Ok(Ok(told_main)) => Ok(told_main),
        Ok(Err(error)) => {
            let said = format!("{}: {}", error.code, error.message);
            // A refusal says the request was not run; what is left to do is to ask again.
            Err(match ending(&error) {
                Some(_) => format!("{said} {}", app.pick(ASK_AGAIN.0, ASK_AGAIN.1)),
                None => said,
            })
        }
        Err(problem) => Err(problem),
    }
}

/// What a person is told to do after the service refused a request because
/// it was stopping or starting over: English, Korean.
const ASK_AGAIN: (&str, &str) = (
    "Run the command again once the service has stopped or is back.",
    "서비스가 멈추거나 다시 돌아온 뒤 이 명령을 다시 실행하세요.",
);

/// Leave without the service: tell the main computer when that is
/// possible, then forget it. Whether the main computer was told.
async fn leave_alone(app: &App<'_>) -> Result<bool, ToolError> {
    let failed = |error: tenawa_store::StoreError| ToolError::new(ErrorCode::Internal, format!("{error}."));
    let store = Store::open(&app.dirs).map_err(failed)?;
    let settings = store.settings().map_err(failed)?;
    let line = settings
        .main_address
        .as_deref()
        .and_then(|address| HttpsTransport::new(address, settings.main_ca_file.as_deref()).ok());
    let told_main = match (line, store.join_key().map_err(failed)?) {
        (Some(line), Some(key)) => tell_leaving(&line, &key).await.is_ok(),
        _ => false,
    };
    forget_main(&store).map_err(failed)?;
    Ok(told_main)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::EXIT_USAGE;
    use super::super::testing::{Scratch, process, process_in, run_line, stand_in_service};
    use super::*;
    use crate::channel::{Ending, refusal};
    use std::sync::atomic::Ordering;
    use tenawa_store::{Role, Secret};

    /// A joined computer in `scratch`: the settings say so and the key is
    /// there. Whether it still is joined, after a command ran.
    fn joined(scratch: &Scratch) -> Store {
        let store = Store::open(&process_in(scratch, &[]).dirs().unwrap()).unwrap();
        store.save_join_key(&Secret::new("tnw_a_key_for_this_test")).unwrap();
        store
            .update_settings(|settings| {
                settings.role = Some(Role::Member);
                settings.main_address = Some("https://127.0.0.1:9".to_string());
            })
            .unwrap();
        store
    }

    fn still_joined(store: &Store) -> bool {
        store.settings().unwrap().role == Some(Role::Member) && store.join_key().unwrap().is_some()
    }

    fn refused_line(ending: Ending) -> String {
        crate::channel::answer_line(Err(refusal(ending)))
    }

    #[test]
    fn a_service_that_refuses_because_it_stops_is_no_missing_service_and_leaving_goes_no_further() {
        let scratch = Scratch::new("leave-stop");
        let store = joined(&scratch);
        let words = process_in(&scratch, &["leave"]);
        let seen = stand_in_service(&words, vec![refused_line(Ending::Stopping)]);
        let (code, out, err) = run_line(&words);
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{err}");
        assert!(err.contains("server_unreachable") && err.contains("stopping"), "{err}");
        assert!(err.contains(ASK_AGAIN.0), "what to do is not said: {err}");
        assert!(still_joined(&store), "the computer was taken away from its main computer");
        assert_eq!(seen.load(Ordering::SeqCst), 1, "a stop is not asked again");
    }

    #[test]
    fn a_service_that_refuses_because_it_starts_over_is_asked_once_more_and_then_said() {
        let scratch = Scratch::new("leave-over");
        let store = joined(&scratch);
        let words = process_in(&scratch, &["leave"]);
        let seen = stand_in_service(&words, vec![refused_line(Ending::StartingOver)]);
        let (code, out, err) = run_line(&words);
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{err}");
        assert!(err.contains("server_unreachable") && err.contains("together anew"), "{err}");
        assert!(err.contains(ASK_AGAIN.0), "what to do is not said: {err}");
        assert!(still_joined(&store), "the computer was taken away from its main computer");
        assert_eq!(seen.load(Ordering::SeqCst), 2, "asked once more, not again and again");
    }

    #[test]
    fn a_service_that_started_over_answers_the_second_ask_and_leaving_is_done_by_it() {
        let scratch = Scratch::new("leave-back");
        let store = joined(&scratch);
        let words = process_in(&scratch, &["leave"]);
        let done = r#"{"ok":true,"result":{"left":true,"told_main":true}}"#.to_string();
        let seen = stand_in_service(&words, vec![refused_line(Ending::StartingOver), done]);
        let (code, out, err) = run_line(&words);
        assert_eq!((code, err.as_str()), (EXIT_OK, ""), "{out}");
        assert!(out.contains("Left"), "{out}");
        assert_eq!(seen.load(Ordering::SeqCst), 2);
        // The stand-in does not forget anything; this command did not either.
        assert!(still_joined(&store), "this command left by itself instead of the service");
    }

    #[test]
    fn a_service_that_closes_the_connection_without_an_answer_is_not_asked_again_by_leave() {
        // The leave may have run before the connection closed: asked again, it would run twice.
        let scratch = Scratch::new("leave-eof");
        let store = joined(&scratch);
        let words = process_in(&scratch, &["leave"]);
        let done = r#"{"ok":true,"result":{"left":true,"told_main":true}}"#.to_string();
        let seen = stand_in_service(&words, vec![String::new(), done]);
        let (code, _, err) = run_line(&words);
        assert_eq!(code, EXIT_OK, "{err}");
        assert_eq!(seen.load(Ordering::SeqCst), 1, "the request was asked again after an end-of-file");
        assert!(!still_joined(&store), "an end-of-file is the older no-service branch: left alone");
    }

    #[test]
    fn what_to_do_after_a_refusal_is_said_in_both_languages() {
        let (en, ko) = ASK_AGAIN;
        assert!(en.contains("again") && ko.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)));
    }

    #[test]
    fn no_service_at_all_is_still_left_by_the_command_itself() {
        let scratch = Scratch::new("leave-alone");
        let store = joined(&scratch);
        let words = process_in(&scratch, &["leave"]);
        let (code, _, err) = run_line(&words);
        assert_eq!(code, EXIT_OK, "{err}");
        assert!(!still_joined(&store));
    }

    #[test]
    fn an_address_that_is_not_encrypted_is_refused_before_anything_else() {
        for address in ["http://main.example", "http://192.168.0.7:8362", "main.example", "ws://main.example"]
        {
            let (code, out, err) = run_line(&process(&["join", address]));
            assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{address}");
            assert!(err.contains("invalid_input") && err.contains("https://"), "{address}: {err}");
        }
    }

    #[test]
    fn a_name_that_cannot_be_a_computers_name_is_refused() {
        for name in ["mb/t1", "mb:cli", "two words", ""] {
            let (code, _, err) = run_line(&process(&["join", "https://main.example", "--host", name]));
            assert_eq!(code, EXIT_FAILED, "{name}");
            assert!(err.contains("invalid_input"), "{name}: {err}");
        }
    }

    #[test]
    fn while_it_waits_join_says_the_number_what_to_run_and_until_when_in_local_time() {
        // Nine hours east of UTC; the fraction of a second is left out.
        let kst = LocalZone::Fixed(9 * 3600);
        assert_eq!(
            waiting_text("527-127", "2026-11-19T08:37:22.359316Z", Lang::En, kst),
            "Confirmation number: 527-127\nOn the main computer run: tenawa approve 527-127\nWaiting for the approval (until 2026-11-19 17:37:22 +09:00) ..."
        );
        assert_eq!(
            waiting_text("527-127", "2026-11-19T08:37:22.359316Z", Lang::Ko, kst),
            "확인 번호: 527-127\n대표 컴퓨터에서 실행하세요: tenawa approve 527-127\n승인을 기다립니다 (2026-11-19 17:37:22 +09:00 까지) ..."
        );
        assert!(
            waiting_text("527-127", "2026-11-19T08:37:22Z", Lang::En, LocalZone::Fixed(0))
                .ends_with("(until 2026-11-19 08:37:22 +00:00) ...")
        );
    }

    #[test]
    fn join_needs_an_address_and_leave_takes_nothing() {
        assert_eq!(run_line(&process(&["join"])).0, EXIT_USAGE);
        assert_eq!(run_line(&process(&["leave", "now"])).0, EXIT_USAGE);
    }

    #[test]
    fn a_computer_that_is_not_joined_has_nothing_to_leave() {
        let (code, out, err) = run_line(&process(&["leave"]));
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
        assert!(err.contains("not joined"), "{err}");
    }

    #[test]
    fn a_file_of_authorities_that_holds_none_is_refused() {
        let words = ["join", "https://main.example", "--ca-file", "/nonexistent/tenawa-ca.pem"];
        let (code, _, err) = run_line(&process(&words));
        assert_eq!(code, EXIT_FAILED);
        assert!(err.contains("invalid_input") && err.contains("certificate"), "{err}");
    }
}
