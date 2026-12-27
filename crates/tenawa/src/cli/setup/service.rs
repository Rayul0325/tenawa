//! The auto-start step: the bounded wait for the service it started (and the engine), lingering on Linux,
//! and what is said of each.

use super::*;

/// What the auto-start step says about the service entry `file`, and
/// whether the step failed. Only what is known is said: an entry that is
/// loaded starts the service at login (and was asked to start it now when
/// this run loaded it), which is not the same as a service that runs (one
/// that ended by itself is still loaded); that it runs is said only when a
/// service `answers`, otherwise how to find out. An agent file of macOS
/// that is in place loads at the next login; a unit of Linux that systemd
/// could not read or enable does not start by itself, which is a failed
/// step, with the commands to run by hand.
pub(super) fn autostart_said(
    lang: Lang,
    file: &str,
    registered: &Registered,
    watched: Watched,
) -> (String, bool) {
    let start = format!("systemctl --user start {}", entry_name(Os::Linux, EntryKind::Service));
    // (That the service manager's program is not there is said in the
    // person's language; what it said itself stays as it came.)
    let why = match &registered.load {
        Load::Loaded => String::new(),
        Load::NotLoaded(why) | Load::NotStarted(why) | Load::NotEnabled(why) => {
            said::loader_problem(lang, why)
        }
    };
    let written = match (registered.wrote, lang) {
        (true, Lang::En) => format!("{file} written."),
        (true, Lang::Ko) => format!("{file} 를 썼습니다."),
        (false, Lang::En) => format!("{file} was already as it should be."),
        (false, Lang::Ko) => format!("{file} 는 이미 그대로입니다."),
    };
    match (&registered.load, lang) {
        (Load::Loaded, lang) => {
            let loaded = match (registered.wrote, lang) {
                (true, Lang::En) => {
                    "It is loaded: the service (`tenawa serve`) starts when you log in, and was asked to start now."
                }
                (false, Lang::En) => "It is loaded: the service (`tenawa serve`) starts when you log in.",
                (true, Lang::Ko) => {
                    "등록이 올라가 있습니다. 서비스(`tenawa serve`)는 로그인하면 켜지고, 지금도 켜도록 맡겼습니다."
                }
                (false, Lang::Ko) => "등록이 올라가 있습니다. 서비스(`tenawa serve`)는 로그인하면 켜집니다.",
            };
            let running = match (watched.answers, watched.waited, lang) {
                (true, _, Lang::En) => "The service is running: it answers.".to_string(),
                (false, None, Lang::En) => "Whether it is running now: `tenawa status`.".to_string(),
                (false, Some(waited), Lang::En) => format!(
                    "The service had not answered after {}. Whether it is running now: `tenawa status`.",
                    seconds_said(lang, waited)
                ),
                (true, _, Lang::Ko) => "서비스가 켜져 있습니다 (응답합니다).".to_string(),
                (false, None, Lang::Ko) => "지금 켜져 있는지는 `tenawa status` 로 확인하세요.".to_string(),
                (false, Some(waited), Lang::Ko) => format!(
                    "서비스가 {}가 지나도 응답하지 않았습니다. 지금 켜져 있는지는 `tenawa status` 로 확인하세요.",
                    seconds_said(lang, waited)
                ),
            };
            // The engine is said only when the service answered and the engine was asked about.
            let engine = match (watched.engine, watched.waited, lang) {
                (EngineSeen::Runs, _, Lang::En) => " The engine is running: it answers.".to_string(),
                (EngineSeen::Runs, _, Lang::Ko) => " 엔진도 켜져 있습니다 (응답합니다).".to_string(),
                (EngineSeen::NotYet, waited, Lang::En) => format!(
                    " The engine was not answering yet{}: `tenawa doctor` shows whether it runs.",
                    waited
                        .map_or_else(String::new, |waited| format!(" after {}", seconds_said(lang, waited)))
                ),
                (EngineSeen::NotYet, waited, Lang::Ko) => format!(
                    " 엔진은 {}아직 응답하지 않았습니다. 켜져 있는지는 `tenawa doctor` 로 확인하세요.",
                    waited.map_or_else(String::new, |waited| format!(
                        "{}가 지나도 ",
                        seconds_said(lang, waited)
                    ))
                ),
                (EngineSeen::NotAsked, _, _) => String::new(),
            };
            (format!("{written} {loaded} {running}{engine}"), false)
        }
        (Load::NotLoaded(_), Lang::En) => {
            (format!("{written} It could not be loaded now ({why}); it loads when you log in next."), false)
        }
        (Load::NotLoaded(_), Lang::Ko) => {
            (format!("{written} 지금은 올리지 못했습니다 ({why}). 다음에 로그인할 때 올라갑니다."), false)
        }
        (Load::NotStarted(_), Lang::En) => (
            format!("{written} It is enabled, but could not be started now ({why}): `{start}` starts it."),
            false,
        ),
        (Load::NotStarted(_), Lang::Ko) => (
            format!(
                "{written} 켜지도록 등록했지만 지금은 시작하지 못했습니다 ({why}). `{start}` 로 시작합니다."
            ),
            false,
        ),
        (Load::NotEnabled(_), Lang::En) => (
            format!(
                "FAILED: {written} systemd could not take it ({why}), so the service does not start by itself. Run `{}`, or run `tenawa setup` again.",
                enable_commands(EntryKind::Service).join(" && ")
            ),
            true,
        ),
        (Load::NotEnabled(_), Lang::Ko) => (
            format!(
                "실패: {written} systemd 가 받아들이지 못해 ({why}) 서비스가 스스로 켜지지 않습니다. `{}` 를 실행하거나 `tenawa setup` 을 다시 실행하세요.",
                enable_commands(EntryKind::Service).join(" && ")
            ),
            true,
        ),
    }
}

/// Whether a tenawa service answers on this computer right now: its inside
/// channel takes a request. (Asked once, without waiting.)
fn service_answers(app: &App<'_>) -> bool {
    app.block_on(service_up(app)).unwrap_or(false)
}

async fn service_up(app: &App<'_>) -> bool {
    app.client().request(OP_STATUS, json!({})).await.is_ok()
}

/// The longest setup waits, in all, for the service it has just started to
/// answer and, where the service starts the engine, for the engine to
/// answer. The one limit is shared by both: a service that answers late
/// leaves the engine what is left. It was seen to take from 60 ms (a
/// GitHub runner) to a few seconds (a real Mac) after the entry was loaded
/// for both to run.
pub(super) const SERVICE_WAIT: Duration = Duration::from_secs(10);

/// The variable that shortens how long setup waits for the service it has
/// just started, in milliseconds (`0`: ask once, without waiting). It
/// exists for the test suite, whose stand-in service managers never start a
/// service. It can only shorten the wait: [`shortened_wait`].
pub const ENV_SERVICE_WAIT_MS: &str = "TENAWA_SETUP_SERVICE_WAIT_MS";

/// `limit`, or the time in milliseconds that `value` (the variable above)
/// says when that is shorter. A value that is not a whole number of
/// milliseconds (garbage, a negative number) is ignored, and so is a longer
/// one: it never makes setup wait longer.
pub(super) fn shortened_wait(limit: Duration, value: Option<&str>) -> Duration {
    match value.and_then(|value| value.trim().parse::<u64>().ok()) {
        Some(ms) => limit.min(Duration::from_millis(ms)),
        None => limit,
    }
}

/// What setup saw of the engine after it started the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EngineSeen {
    /// It was not asked about: the service does not start it (`external`),
    /// or the service did not answer, or nobody was waited for.
    NotAsked,
    /// It answered.
    Runs,
    /// It did not answer in the time that was waited.
    NotYet,
}

/// What setup saw of the service it started, and for how long it looked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Watched {
    /// A service answered on its inside channel.
    pub answers: bool,
    pub engine: EngineSeen,
    /// `Some`: this run waited for the service, up to this long. `None`:
    /// it asked once, without waiting.
    pub waited: Option<Duration>,
}

impl Watched {
    /// One ask, without waiting.
    pub(super) fn asked_once(answers: bool) -> Watched {
        Watched { answers, engine: EngineSeen::NotAsked, waited: None }
    }
}

/// The pause between two asks while waiting for `limit`: a twentieth of
/// it, never more than 200 ms and never less than 5 ms.
pub(super) fn poll_of(limit: Duration) -> Duration {
    (limit / 20).clamp(Duration::from_millis(5), Duration::from_millis(200))
}

/// Look at the service the auto-start step has just loaded. When this run
/// loaded the entry and asked the service to start now, wait (up to the one
/// limit) for it to answer, and, where the service starts the engine
/// (`wants_engine`), for the engine to answer too. An entry that was there
/// before, or one that could not be loaded, is asked once without waiting.
pub(super) fn watch_service(app: &App<'_>, registered: &Registered, wants_engine: bool) -> Watched {
    if registered.load != Load::Loaded {
        return Watched::asked_once(false);
    }
    if !registered.wrote {
        return Watched::asked_once(service_answers(app));
    }
    let limit = shortened_wait(
        app.process.service_wait.unwrap_or(SERVICE_WAIT),
        app.process.var(ENV_SERVICE_WAIT_MS).as_deref(),
    );
    // No time to wait: ask once, as when nothing is waited for.
    if limit.is_zero() {
        return Watched::asked_once(service_answers(app));
    }
    let waited = app.block_on(wait_for(
        limit,
        wants_engine,
        || service_up(app),
        || async { matches!(engine_now(app).await, EngineState::Running(_)) },
    ));
    waited.unwrap_or(Watched::asked_once(false))
}

/// Ask `service` (and, once it answers and `wants_engine`, `engine`) every
/// [`poll_of`] `limit` until both answer or `limit` is up, whichever is
/// first. One limit for both, counted from the first ask. Every ask is held
/// to what is left of the limit, but never to less than one pause (so that
/// the last ask, made when the limit is up, can still be answered). So the
/// wait lasts the limit at the most plus two pauses: a service ask that
/// starts as the limit is up may take one pause, and an engine ask after
/// it another (10.4 s for a limit of 10 s).
pub(super) async fn wait_for<S, SF, E, EF>(
    limit: Duration,
    wants_engine: bool,
    mut service: S,
    mut engine: E,
) -> Watched
where
    S: FnMut() -> SF,
    SF: Future<Output = bool>,
    E: FnMut() -> EF,
    EF: Future<Output = bool>,
{
    let (poll, start) = (poll_of(limit), tokio::time::Instant::now());
    let (mut answers, mut runs) = (false, false);
    loop {
        let left = |start: tokio::time::Instant| limit.saturating_sub(start.elapsed()).max(poll);
        if !answers {
            answers = tokio::time::timeout(left(start), service()).await.unwrap_or(false);
        }
        if answers && wants_engine && !runs {
            runs = tokio::time::timeout(left(start), engine()).await.unwrap_or(false);
        }
        let done = answers && (!wants_engine || runs);
        let used = start.elapsed();
        if done || used >= limit {
            break;
        }
        tokio::time::sleep(poll.min(limit - used)).await;
    }
    let engine = match (answers && wants_engine, runs) {
        (false, _) => EngineSeen::NotAsked,
        (true, true) => EngineSeen::Runs,
        (true, false) => EngineSeen::NotYet,
    };
    Watched { answers, engine, waited: Some(limit) }
}

/// A time to say to a person: `10 seconds`, `1 second`, `0.3 seconds`.
pub(super) fn seconds_said(lang: Lang, time: Duration) -> String {
    let seconds = time.as_secs_f64();
    let number = if seconds.fract() == 0.0 { format!("{seconds:.0}") } else { format!("{seconds:.1}") };
    match lang {
        Lang::En if number == "1" => "1 second".to_string(),
        Lang::En => format!("{number} seconds"),
        Lang::Ko => format!("{number}초"),
    }
}

/// What setup saw of lingering (Linux): before it registered the service,
/// and after it waited for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LingerSeen {
    pub before: Linger,
    pub now: Linger,
    /// Off before and on now was written into the setup record (`true`
    /// also where there was nothing to write).
    pub recorded: bool,
}

impl LingerSeen {
    /// Nothing known about lingering. (Only the tests of the Unix build use it.)
    #[cfg(test)]
    #[cfg(unix)]
    pub(super) fn unknown() -> LingerSeen {
        LingerSeen { before: Linger::Unknown, now: Linger::Unknown, recorded: true }
    }
}

/// Run `registering` (registering the service entry and waiting for the
/// service) between two reads of lingering: one before, one after. When it
/// went well and lingering was off before and is on now, that is written into
/// the setup record, so that `uninstall` can say that it stays on. Setup
/// itself never turns lingering on or off.
pub(super) fn linger_around<T, E>(
    place: &Place<'_>,
    registering: impl FnOnce() -> Result<T, E>,
) -> (Result<T, E>, LingerSeen) {
    let before = linger(place);
    let result = registering();
    let now = linger(place);
    let recorded = result.is_err()
        || before != Linger::Off
        || now != Linger::On
        || remember_linger_turned_on(place).is_ok();
    (result, LingerSeen { before, now, recorded })
}

/// What the auto-start step says about lingering, from what was seen and
/// nothing else. Off before and on now: that it was turned on while setup
/// ran (the engine's own guide says that it turns lingering on when it
/// starts), and how to turn it off. On now: that it is on. Off now, or no
/// answer (`loginctl` is not there, fails or does not answer): the advice
/// to run `loginctl enable-linger`, as before.
pub(super) fn linger_said(lang: Lang, seen: LingerSeen) -> String {
    match (seen.before, seen.now) {
        (Linger::Off, Linger::On) => {
            let mut said = lang
                .pick(
                    " Lingering for your account was off and is on now (the engine's own guide says that it turns lingering on when it starts), so your services keep running after you log out. To turn it off: `loginctl disable-linger`.",
                    " 계정의 lingering 이 꺼져 있었는데 지금은 켜져 있습니다 (엔진의 안내서에 엔진이 켜질 때 lingering 을 켠다고 적혀 있습니다). 그래서 로그아웃해도 서비스가 계속 돕니다. 끄려면: `loginctl disable-linger`.",
                )
                .to_string();
            if !seen.recorded {
                said.push_str(lang.pick(
                    " Setup could not write this into its record, so `tenawa uninstall` will not mention it.",
                    " 준비 명령이 이것을 준비 기록에 적지 못해서 `tenawa uninstall` 은 이것을 말하지 않습니다.",
                ));
            }
            said
        }
        (_, Linger::On) => lang
            .pick(
                " Lingering for your account is on, so your services keep running after you log out.",
                " 계정의 lingering 이 켜져 있어서 로그아웃해도 서비스가 계속 돕니다.",
            )
            .to_string(),
        // A user's services stop when the user's last session ends.
        (_, Linger::Off | Linger::Unknown) => lang
            .pick(
                " On a computer nobody stays logged in to, also run `loginctl enable-linger`, or the service stops when you log out.",
                " 로그인해 두지 않는 컴퓨터라면 `loginctl enable-linger` 도 실행하세요. 그러지 않으면 로그아웃할 때 서비스가 꺼집니다.",
            )
            .to_string(),
    }
}

/// Put the auto-start step into the report: what registering the service
/// entry `file` came to, and how to undo it (`undo`). A unit systemd could
/// not take makes the report, and so setup, a failed one. `answers`: a
/// service answers on this computer right now.
pub(super) fn autostart_step(
    report: &mut Report,
    os: Os,
    file: &str,
    undo: String,
    registered: &Registered,
    watched: Watched,
    linger: LingerSeen,
) {
    let lang = report.lang;
    let (mut did, failed) = autostart_said(lang, file, registered, watched);
    if os == Os::Linux && !failed {
        did.push_str(&linger_said(lang, linger));
    }
    report.failed |= failed;
    report.add("Auto-start", "자동 시작", did, (!failed).then_some(undo));
}
