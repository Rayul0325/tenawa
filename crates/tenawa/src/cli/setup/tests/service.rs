//! Tests of the auto-start step: the wait for the service and the engine, lingering, and what is
//! said of each. Time is paused where a wait is part of the story.

use super::*;

#[test]
fn the_auto_start_step_says_only_what_is_true() {
    let said = |load: Load| {
        let registered = Registered { file: "/h/entry".into(), wrote: true, load };
        autostart_said(Lang::En, "~/entry", &registered, Watched::asked_once(false))
    };
    let told = |words: &str| LoaderProblem::Said(words.to_string());
    // macOS: an agent file in place loads at the next login.
    let (text, failed) = said(Load::NotLoaded(told("launchctl said no")));
    assert!(!failed && text.contains("it loads when you log in next"), "{text}");
    // Linux, enabled but not started: no word about the next login, the command that starts it.
    let (text, failed) = said(Load::NotStarted(told("Job failed")));
    assert!(!failed && !text.contains("log in"), "{text}");
    assert!(text.contains("`systemctl --user start tenawa.service`"), "{text}");
    // Linux, systemd could not take the unit: a failed step, with what to run by hand.
    let (text, failed) = said(Load::NotEnabled(told("Failed to connect to bus")));
    assert!(failed && text.starts_with("FAILED:") && !text.contains("log in"), "{text}");
    assert!(
        text.contains("`systemctl --user daemon-reload && systemctl --user enable --now tenawa.service`"),
        "{text}"
    );
    assert!(!said(Load::Loaded).1);
}

#[test]
fn a_service_manager_that_is_not_there_is_said_in_the_persons_language() {
    let said = |lang: Lang, load: Load| {
        let registered = Registered { file: "/h/entry".into(), wrote: true, load };
        autostart_said(lang, "~/entry", &registered, Watched::asked_once(false)).0
    };
    let (launchctl, systemctl) = (LoaderProblem::NotFound("launchctl"), LoaderProblem::NotFound("systemctl"));
    assert_eq!(
        said(Lang::En, Load::NotLoaded(launchctl.clone())),
        "~/entry written. It could not be loaded now (`launchctl` was not found on PATH); it loads when you log in next."
    );
    assert_eq!(
        said(Lang::Ko, Load::NotLoaded(launchctl.clone())),
        "~/entry 를 썼습니다. 지금은 올리지 못했습니다 (PATH 에서 `launchctl` 을 찾지 못했습니다). 다음에 로그인할 때 올라갑니다."
    );
    for load in [Load::NotStarted(systemctl.clone()), Load::NotEnabled(systemctl.clone())] {
        let korean = said(Lang::Ko, load.clone());
        assert!(korean.contains("(PATH 에서 `systemctl` 을 찾지 못했습니다)"), "{korean}");
        assert!(!korean.contains("was not found"), "{korean}");
        let english = said(Lang::En, load);
        assert!(english.contains("(`systemctl` was not found on PATH)"), "{english}");
    }
    // What the program said itself stays as it came, in either language.
    let refused = Load::NotLoaded(LoaderProblem::Said("Bootstrap failed: 5".to_string()));
    assert!(said(Lang::Ko, refused).contains("지금은 올리지 못했습니다 (Bootstrap failed: 5)."));

    // The same for the tunnel's entry.
    let tunnel = |not_started: Option<LoaderProblem>, not_enabled: Option<LoaderProblem>| Made {
        address: "https://t.example.com".to_string(),
        made_by: AddressSource::Cloudflare,
        turned_on: true,
        setups: true,
        not_started,
        not_enabled,
        hand_made_set: false,
    };
    let not_started = tunnel(Some(launchctl), None);
    assert!(
        made_said(Lang::Ko, 8362, &not_started, Vec::new())
            .0
            .ends_with(" 터널이 아직 돌고 있지 않습니다 (PATH 에서 `launchctl` 을 찾지 못했습니다)."),
    );
    assert!(
        made_said(Lang::En, 8362, &not_started, Vec::new())
            .0
            .ends_with(" The tunnel is not running yet (`launchctl` was not found on PATH)."),
    );
    let not_enabled = tunnel(None, Some(systemctl));
    let korean = made_said(Lang::Ko, 8362, &not_enabled, Vec::new()).0;
    assert!(
        korean
            .contains("systemd 가 터널의 유닛을 받아들이지 못해 (PATH 에서 `systemctl` 을 찾지 못했습니다)"),
        "{korean}"
    );
    let english = made_said(Lang::En, 8362, &not_enabled, Vec::new()).0;
    assert!(
        english.contains("systemd could not take the tunnel's unit (`systemctl` was not found on PATH)"),
        "{english}"
    );
}

#[test]
fn a_loaded_entry_is_said_to_run_only_when_a_service_answers() {
    let said = |lang: Lang, wrote: bool, answers: bool| {
        let registered = Registered { file: "/h/entry".into(), wrote, load: Load::Loaded };
        autostart_said(lang, "~/entry", &registered, Watched::asked_once(answers)).0
    };
    // Loaded by this run: it starts at login and was asked to start now. Whether it runs
    // is not known from that (a job that ended by itself is loaded too).
    let loaded = said(Lang::En, true, false);
    assert_eq!(
        loaded,
        "~/entry written. It is loaded: the service (`tenawa serve`) starts when you log in, and was asked to start now. Whether it is running now: `tenawa status`."
    );
    assert!(!loaded.contains("is running:"), "{loaded}");
    // A service answers: only then is it said to run.
    let running = said(Lang::En, true, true);
    assert!(running.ends_with("was asked to start now. The service is running: it answers."), "{running}");
    // Loaded before this run: nothing was asked to start now.
    let before = said(Lang::En, false, true);
    assert_eq!(
        before,
        "~/entry was already as it should be. It is loaded: the service (`tenawa serve`) starts when you log in. The service is running: it answers."
    );
    // The same in Korean.
    assert!(said(Lang::Ko, true, false).ends_with("지금 켜져 있는지는 `tenawa status` 로 확인하세요."));
    assert!(said(Lang::Ko, true, true).ends_with("서비스가 켜져 있습니다 (응답합니다)."));
    assert!(
        said(Lang::Ko, false, false)
            .contains("등록이 올라가 있습니다. 서비스(`tenawa serve`)는 로그인하면 켜집니다.")
    );
}

/// What `wait_for` made of asks that are answered when the clock says
/// so: `service_at` and `engine_at` are the moments (from the start of
/// the wait) from which each one answers (`None`: never). The clock is
/// the paused one of the test, so nothing really waits. Also how many
/// asks of each were made, and how long the wait lasted.
async fn waited(
    limit: Duration,
    wants_engine: bool,
    service_at: Option<Duration>,
    engine_at: Option<Duration>,
) -> (Watched, (usize, usize), Duration) {
    let start = tokio::time::Instant::now();
    let asks = std::cell::Cell::new((0, 0));
    let answering = |at: Option<Duration>| at.is_some_and(|at| start.elapsed() >= at);
    // A wait that does not end (its guard on the limit is gone) would ask for ever, and on the
    // paused clock a pause of nothing never lets time pass, so the outer timeout below is never
    // reached: the asks are counted, and a count no honest wait comes near fails the test.
    const MOST_ASKS: usize = 1_000;
    let watched = tokio::time::timeout(
        Duration::from_secs(60),
        wait_for(
            limit,
            wants_engine,
            || {
                asks.set((asks.get().0 + 1, asks.get().1));
                assert!(asks.get().0 < MOST_ASKS, "the wait asked {MOST_ASKS} times and did not end");
                std::future::ready(answering(service_at))
            },
            || {
                asks.set((asks.get().0, asks.get().1 + 1));
                assert!(asks.get().1 < MOST_ASKS, "the wait asked {MOST_ASKS} times and did not end");
                std::future::ready(answering(engine_at))
            },
        ),
    )
    .await
    .expect("the wait ends at its limit");
    (watched, asks.get(), start.elapsed())
}

const MS: fn(u64) -> Duration = Duration::from_millis;

#[tokio::test(start_paused = true)]
async fn a_service_that_answers_after_a_moment_is_said_to_run_without_waiting_out_the_limit() {
    let (watched, _, lasted) = waited(SERVICE_WAIT, false, Some(MS(1300)), None).await;
    assert_eq!(watched, Watched { answers: true, engine: EngineSeen::NotAsked, waited: Some(SERVICE_WAIT) });
    // It was asked again and again until it answered, and no longer.
    assert!(lasted >= MS(1300) && lasted < MS(1300) + poll_of(SERVICE_WAIT), "{lasted:?}");
}

#[tokio::test(start_paused = true)]
async fn a_service_that_never_answers_ends_the_wait_at_the_limit_and_is_not_said_to_run() {
    let (watched, (service_asks, engine_asks), lasted) = waited(SERVICE_WAIT, true, None, None).await;
    assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: Some(SERVICE_WAIT) });
    assert_eq!(lasted, SERVICE_WAIT);
    assert!(service_asks > 10, "{service_asks} asks");
    // The engine is not asked about before the service has answered.
    assert_eq!(engine_asks, 0);
}

#[tokio::test(start_paused = true)]
async fn the_last_pause_is_cut_so_that_the_wait_never_lasts_past_a_limit_that_is_not_a_multiple_of_it() {
    // 10.1 s with a pause of 200 ms: the pauses reach 10.0 s, and what is left is 100 ms.
    let limit = Duration::from_millis(10_100);
    assert_eq!(poll_of(limit), MS(200));
    let (watched, _, lasted) = waited(limit, false, None, None).await;
    assert!(!watched.answers);
    assert_eq!(lasted, limit);
}

#[tokio::test(start_paused = true)]
async fn an_ask_that_never_ends_cannot_hold_the_wait_past_its_limit() {
    let start = tokio::time::Instant::now();
    let watched = tokio::time::timeout(
        Duration::from_secs(60),
        wait_for(SERVICE_WAIT, true, std::future::pending::<bool>, std::future::pending::<bool>),
    )
    .await
    .expect("the wait ends at its limit");
    assert!(!watched.answers);
    assert!(start.elapsed() <= SERVICE_WAIT + poll_of(SERVICE_WAIT), "{:?}", start.elapsed());
}

#[tokio::test(start_paused = true)]
async fn an_engine_that_comes_up_after_the_service_is_said_to_run_where_the_service_starts_it() {
    let (watched, _, lasted) = waited(SERVICE_WAIT, true, Some(MS(400)), Some(MS(3100))).await;
    assert_eq!(watched, Watched { answers: true, engine: EngineSeen::Runs, waited: Some(SERVICE_WAIT) });
    assert!(lasted >= MS(3100) && lasted < MS(3100) + poll_of(SERVICE_WAIT), "{lasted:?}");
    // An engine that is down when the service answers, and up at the next ask.
    let (watched, (_, engine_asks), _) = waited(SERVICE_WAIT, true, Some(MS(0)), Some(MS(250))).await;
    assert_eq!(watched.engine, EngineSeen::Runs);
    assert!(engine_asks >= 2, "{engine_asks}");
}

#[tokio::test(start_paused = true)]
async fn an_engine_that_does_not_come_up_is_said_not_to_have_answered_yet() {
    let (watched, _, lasted) = waited(SERVICE_WAIT, true, Some(MS(0)), None).await;
    assert_eq!(watched, Watched { answers: true, engine: EngineSeen::NotYet, waited: Some(SERVICE_WAIT) });
    assert_eq!(lasted, SERVICE_WAIT);
}

#[tokio::test(start_paused = true)]
async fn where_the_service_does_not_start_the_engine_the_engine_is_not_asked_about() {
    let (watched, (_, engine_asks), _) = waited(SERVICE_WAIT, false, Some(MS(0)), None).await;
    assert_eq!(watched, Watched { answers: true, engine: EngineSeen::NotAsked, waited: Some(SERVICE_WAIT) });
    assert_eq!(engine_asks, 0);
}

#[tokio::test(start_paused = true)]
async fn the_service_and_the_engine_share_one_limit() {
    // The service answers after 6 s, the engine never: the engine gets what is left of the
    // 10 s, not 10 s of its own.
    let (watched, _, lasted) = waited(SERVICE_WAIT, true, Some(Duration::from_secs(6)), None).await;
    assert_eq!(watched, Watched { answers: true, engine: EngineSeen::NotYet, waited: Some(SERVICE_WAIT) });
    assert_eq!(lasted, SERVICE_WAIT);
    // An engine that comes up after the service has used most of the limit is not seen.
    let (watched, _, _) =
        waited(SERVICE_WAIT, true, Some(Duration::from_secs(6)), Some(Duration::from_secs(11))).await;
    assert_eq!(watched.engine, EngineSeen::NotYet);
}

#[test]
fn the_variable_can_only_shorten_the_wait_and_garbage_is_ignored() {
    let limit = SERVICE_WAIT;
    assert_eq!(shortened_wait(limit, None), limit);
    // A shorter value wins; zero means no wait at all.
    assert_eq!(shortened_wait(limit, Some("300")), MS(300));
    assert_eq!(shortened_wait(limit, Some(" 250 ")), MS(250));
    assert_eq!(shortened_wait(limit, Some("0")), Duration::ZERO);
    // A longer one does not lengthen it.
    assert_eq!(shortened_wait(limit, Some("60000")), limit);
    assert_eq!(shortened_wait(limit, Some("10000")), limit);
    // What is not a whole number of milliseconds is ignored.
    for garbage in ["", "soon", "-5", "1.5", "10s", "18446744073709551616"] {
        assert_eq!(shortened_wait(limit, Some(garbage)), limit, "{garbage:?}");
    }
}

#[test]
fn a_wait_of_no_time_asks_once_like_an_entry_that_was_there_before() {
    use crate::cli::testing::Scratch;
    let scratch = Scratch::new("setup-wait-zero");
    let mut process = crate::cli::testing::process_in(&scratch, &["setup"]);
    process.env.push((ENV_SERVICE_WAIT_MS.to_string(), "0".to_string()));
    let watched = watch_service(&app_of(&process), &loaded(true), true);
    assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: None });
    // The variable does not lengthen what a test said: a short limit stays short.
    let mut process = crate::cli::testing::process_in(&scratch, &["setup"]);
    process.service_wait = Some(MS(100));
    process.env.push((ENV_SERVICE_WAIT_MS.to_string(), "60000".to_string()));
    let started = std::time::Instant::now();
    let watched = watch_service(&app_of(&process), &loaded(true), false);
    assert_eq!(watched.waited, Some(MS(100)));
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

#[test]
fn the_pause_between_two_asks_is_a_twentieth_of_the_limit_between_5_and_200_ms() {
    assert_eq!(poll_of(SERVICE_WAIT), MS(200));
    assert_eq!(poll_of(MS(1000)), MS(50));
    assert_eq!(poll_of(MS(20)), MS(5));
    assert_eq!(poll_of(Duration::ZERO), MS(5));
}

/// The App of a scratch computer, for `watch_service`.
fn watching(scratch: &crate::cli::testing::Scratch, limit: Duration) -> (crate::process::Process, Duration) {
    let mut process = crate::cli::testing::process_in(scratch, &["setup"]);
    process.service_wait = Some(limit);
    (process, limit)
}

fn app_of(process: &crate::process::Process) -> App<'_> {
    App {
        process,
        dirs: process.dirs().unwrap(),
        settings: Ok(Settings::default()),
        lang: Lang::En,
        tools: crate::assemble::tool_set().unwrap(),
    }
}

fn loaded(wrote: bool) -> Registered {
    Registered { file: "/h/entry".into(), wrote, load: Load::Loaded }
}

#[test]
fn a_service_that_starts_answering_while_setup_waits_is_found() {
    use crate::cli::testing::Scratch;
    let scratch = Scratch::new("setup-wait-late");
    let (process, limit) = watching(&scratch, Duration::from_secs(5));
    let socket = process.dirs().unwrap().data.join(crate::channel::SOCKET_FILE);
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    // The service opens its channel 150 ms after the entry was loaded.
    let late = std::thread::spawn(move || {
        std::thread::sleep(MS(150));
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        // (One ask is all the wait makes once it is answered.)
        for stream in listener.incoming().take(1) {
            use std::io::{BufRead, Write};
            let mut stream = stream.unwrap();
            let mut line = String::new();
            let _ = std::io::BufReader::new(&stream).read_line(&mut line);
            let _ = writeln!(stream, "{{\"ok\":true,\"result\":{{}}}}");
        }
    });
    let started = std::time::Instant::now();
    let watched = watch_service(&app_of(&process), &loaded(true), false);
    assert_eq!(watched, Watched { answers: true, engine: EngineSeen::NotAsked, waited: Some(limit) });
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    late.join().unwrap();
}

#[test]
fn a_service_that_never_answers_returns_setup_within_the_limit() {
    use crate::cli::testing::Scratch;
    let scratch = Scratch::new("setup-wait-never");
    let (process, limit) = watching(&scratch, MS(300));
    let started = std::time::Instant::now();
    let watched = watch_service(&app_of(&process), &loaded(true), true);
    assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: Some(limit) });
    assert!(started.elapsed() >= limit, "{:?}", started.elapsed());
    assert!(started.elapsed() < limit + Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn an_entry_that_was_already_there_is_asked_once_and_not_waited_for() {
    use crate::cli::testing::Scratch;
    let scratch = Scratch::new("setup-wait-before");
    // A limit that would be felt, and no service.
    let (process, _) = watching(&scratch, Duration::from_secs(30));
    let started = std::time::Instant::now();
    let watched = watch_service(&app_of(&process), &loaded(false), true);
    assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: None });
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    // A service that answers is found by the one ask.
    let scratch = Scratch::new("setup-wait-before-up");
    let (process, _) = watching(&scratch, Duration::from_secs(30));
    let answered =
        crate::cli::testing::stand_in_service(&process, vec!["{\"ok\":true,\"result\":{}}".to_string()]);
    let watched = watch_service(&app_of(&process), &loaded(false), true);
    assert_eq!(watched, Watched { answers: true, engine: EngineSeen::NotAsked, waited: None });
    assert_eq!(answered.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn an_entry_that_could_not_be_loaded_is_not_waited_for() {
    use crate::cli::testing::Scratch;
    let scratch = Scratch::new("setup-wait-notloaded");
    let (process, _) = watching(&scratch, Duration::from_secs(30));
    let registered = Registered {
        file: "/h/entry".into(),
        wrote: true,
        load: Load::NotLoaded(LoaderProblem::NotFound("launchctl")),
    };
    let started = std::time::Instant::now();
    let watched = watch_service(&app_of(&process), &registered, true);
    assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: None });
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[test]
fn what_setup_saw_while_it_waited_is_said_in_both_languages_and_claims_no_more() {
    let said = |lang: Lang, watched: Watched| {
        let registered = Registered { file: "/h/entry".into(), wrote: true, load: Load::Loaded };
        autostart_said(lang, "~/entry", &registered, watched).0
    };
    let limit = Some(SERVICE_WAIT);
    let (up, down) = (true, false);
    let watched = |answers, engine| Watched { answers, engine, waited: limit };
    // The service did not answer in the time: said so, with how to look. Not a failed step.
    let en = said(Lang::En, watched(down, EngineSeen::NotAsked));
    assert!(
        en.ends_with(
            "The service had not answered after 10 seconds. Whether it is running now: `tenawa status`."
        ),
        "{en}"
    );
    assert!(!en.contains("is running:"), "{en}");
    let ko = said(Lang::Ko, watched(down, EngineSeen::NotAsked));
    assert!(
        ko.ends_with(
            "서비스가 10초가 지나도 응답하지 않았습니다. 지금 켜져 있는지는 `tenawa status` 로 확인하세요."
        ),
        "{ko}"
    );
    let registered = Registered { file: "/h/entry".into(), wrote: true, load: Load::Loaded };
    assert!(!autostart_said(Lang::En, "~/entry", &registered, watched(down, EngineSeen::NotAsked)).1);
    // The service answered, and the engine did too.
    assert!(
        said(Lang::En, watched(up, EngineSeen::Runs))
            .ends_with("The service is running: it answers. The engine is running: it answers.")
    );
    assert!(
        said(Lang::Ko, watched(up, EngineSeen::Runs))
            .ends_with("서비스가 켜져 있습니다 (응답합니다). 엔진도 켜져 있습니다 (응답합니다).")
    );
    // The engine did not answer in the time: not said to run, and not said that it will.
    let en = said(Lang::En, watched(up, EngineSeen::NotYet));
    assert!(
            en.ends_with(
                "The service is running: it answers. The engine was not answering yet after 10 seconds: `tenawa doctor` shows whether it runs."
            ),
            "{en}"
        );
    assert!(!en.contains("engine is running") && !en.contains("will"), "{en}");
    let ko = said(Lang::Ko, watched(up, EngineSeen::NotYet));
    assert!(
        ko.ends_with(
            "엔진은 10초가 지나도 아직 응답하지 않았습니다. 켜져 있는지는 `tenawa doctor` 로 확인하세요."
        ),
        "{ko}"
    );
    // Where the engine is not asked about, nothing is said of it.
    assert!(
        said(Lang::En, watched(up, EngineSeen::NotAsked)).ends_with("The service is running: it answers.")
    );
    // Times as they are said.
    assert_eq!(seconds_said(Lang::En, Duration::from_secs(1)), "1 second");
    assert_eq!(seconds_said(Lang::En, MS(300)), "0.3 seconds");
    assert_eq!(seconds_said(Lang::Ko, Duration::from_secs(10)), "10초");
}

#[test]
fn a_unit_systemd_cannot_take_makes_the_report_a_failed_one() {
    let step = |os: Os, load: Load| {
        let mut report =
            Report { lang: Lang::En, done: Vec::new(), failed: false, in_a_package_folder: false };
        let registered = Registered { file: "/h/entry".into(), wrote: true, load };
        autostart_step(
            &mut report,
            os,
            "~/entry",
            "undo it".to_string(),
            &registered,
            Watched::asked_once(false),
            LingerSeen::unknown(),
        );
        let done = report.done.pop().unwrap();
        (report.failed, done.did, done.undo)
    };
    // Linux, systemd could not take the unit: the step, and so setup, has failed, and
    // there is nothing to undo yet.
    let told = |words: &str| LoaderProblem::Said(words.to_string());
    let (failed, did, undo) = step(Os::Linux, Load::NotEnabled(told("Failed to connect to bus")));
    assert!(failed, "{did}");
    assert!(did.starts_with("FAILED:") && !did.contains("enable-linger"), "{did}");
    assert_eq!(undo, None);
    // Loaded, or to be loaded at the next login: no failure, and the way to undo it.
    for (os, load) in [
        (Os::Linux, Load::Loaded),
        (Os::Linux, Load::NotStarted(told("Job failed"))),
        (Os::MacOs, Load::Loaded),
        (Os::MacOs, Load::NotLoaded(told("launchctl said no"))),
    ] {
        let (failed, did, undo) = step(os, load);
        assert!(!failed, "{did}");
        assert_eq!(undo.as_deref(), Some("undo it"));
        assert_eq!(did.contains("loginctl enable-linger"), os == Os::Linux, "{did}");
    }
}

/// The sentence the auto-start step says about lingering, for what was seen.
fn linger_line(lang: Lang, before: Linger, now: Linger, recorded: bool) -> String {
    linger_said(lang, LingerSeen { before, now, recorded })
}

#[test]
fn what_the_auto_start_step_says_of_lingering_is_what_was_seen_in_both_languages() {
    let advice = |lang: Lang| {
        lang.pick(
                " On a computer nobody stays logged in to, also run `loginctl enable-linger`, or the service stops when you log out.",
                " 로그인해 두지 않는 컴퓨터라면 `loginctl enable-linger` 도 실행하세요. 그러지 않으면 로그아웃할 때 서비스가 꺼집니다.",
            )
            .to_string()
    };
    for lang in [Lang::En, Lang::Ko] {
        // Off before and on now: that it was turned on while setup ran, and how to turn it off.
        let turned_on = linger_line(lang, Linger::Off, Linger::On, true);
        assert_eq!(
                turned_on,
                lang.pick(
                    " Lingering for your account was off and is on now (the engine's own guide says that it turns lingering on when it starts), so your services keep running after you log out. To turn it off: `loginctl disable-linger`.",
                    " 계정의 lingering 이 꺼져 있었는데 지금은 켜져 있습니다 (엔진의 안내서에 엔진이 켜질 때 lingering 을 켠다고 적혀 있습니다). 그래서 로그아웃해도 서비스가 계속 돕니다. 끄려면: `loginctl disable-linger`.",
                )
            );
        assert!(turned_on.contains("loginctl disable-linger") && !turned_on.contains("enable-linger"));
        // When the record could not be written, that is said as well.
        let not_noted = linger_line(lang, Linger::Off, Linger::On, false);
        assert!(not_noted.starts_with(&turned_on) && not_noted.len() > turned_on.len(), "{not_noted}");
        // On before and now, or on now without knowing before: one short clause that it is on.
        let on = lang.pick(
            " Lingering for your account is on, so your services keep running after you log out.",
            " 계정의 lingering 이 켜져 있어서 로그아웃해도 서비스가 계속 돕니다.",
        );
        for before in [Linger::On, Linger::Unknown] {
            assert_eq!(linger_line(lang, before, Linger::On, true), on, "{before:?}");
        }
        // Off now, or no answer: the advice, unchanged, whatever was seen before.
        for before in [Linger::On, Linger::Off, Linger::Unknown] {
            for now in [Linger::Off, Linger::Unknown] {
                assert_eq!(linger_line(lang, before, now, true), advice(lang), "{before:?} {now:?}");
            }
        }
    }
}

#[test]
fn the_step_says_something_of_lingering_on_linux_only_and_not_when_the_unit_could_not_be_taken() {
    let seen = LingerSeen { before: Linger::Off, now: Linger::On, recorded: true };
    let step = |os: Os, load: Load| {
        let mut report =
            Report { lang: Lang::En, done: Vec::new(), failed: false, in_a_package_folder: false };
        let registered = Registered { file: "/h/entry".into(), wrote: true, load };
        autostart_step(
            &mut report,
            os,
            "~/entry",
            "undo".to_string(),
            &registered,
            Watched::asked_once(false),
            seen,
        );
        report.done.pop().unwrap().did
    };
    assert!(step(Os::Linux, Load::Loaded).contains("Lingering for your account was off and is on now"));
    assert!(!step(Os::MacOs, Load::Loaded).contains("ingering"));
    let not_taken = step(Os::Linux, Load::NotEnabled(LoaderProblem::Said("no bus".to_string())));
    assert!(!not_taken.contains("ingering"), "{not_taken}");
}

/// A `loginctl` that answers the reads in turn, and notes the order of
/// its calls and of the work between them.
struct Loginctl<'a> {
    answers: std::cell::RefCell<Vec<&'static str>>,
    noted: &'a std::cell::RefCell<Vec<String>>,
}

impl tenawa_setup::Boundary for Loginctl<'_> {
    fn run(&self, call: &tenawa_setup::Call) -> Result<tenawa_setup::Ran, tenawa_setup::RunError> {
        self.noted.borrow_mut().push(format!("read {}", call.args.join(" ")));
        let stdout = self.answers.borrow_mut().remove(0).to_string();
        Ok(tenawa_setup::Ran { code: Some(0), stdout, stderr: String::new() })
    }

    fn fetch(&self, _: &str, _: usize) -> Result<Vec<u8>, tenawa_setup::FetchError> {
        panic!("nothing is fetched");
    }
}

#[test]
fn lingering_is_read_before_and_after_the_registration_and_noted_only_when_it_went_from_off_to_on() {
    use crate::cli::testing::Scratch;
    use tenawa_setup::made::linger_turned_on;
    let run = |os: &str, answers: Vec<&'static str>, registering_fails: bool| {
        let scratch = Scratch::new("linger-around");
        let bin = scratch.0.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("loginctl");
        tenawa_testkit::write_program(&program, "#!/bin/sh\n").unwrap();
        let noted = std::cell::RefCell::new(Vec::new());
        let boundary = Loginctl { answers: std::cell::RefCell::new(answers), noted: &noted };
        let path = bin.display().to_string();
        let env = move |key: &str| (key == "PATH").then(|| path.clone());
        let place = Place {
            home: scratch.0.join("home"),
            env: &env,
            dirs: tenawa_core::names::Dirs { config: scratch.0.join("config"), data: scratch.0.join("data") },
            program: std::path::PathBuf::from("/opt/tenawa"),
            platform: tenawa_setup::Platform::of(os, "x86_64").unwrap(),
            uid: 1000,
            apps_root: std::path::PathBuf::from("/"),
            boundary: &boundary,
        };
        let (result, seen) = linger_around(&place, || {
            noted.borrow_mut().push("registered".to_string());
            if registering_fails { Err("no") } else { Ok(7) }
        });
        let notes = noted.borrow().clone();
        (result, seen, notes, linger_turned_on(&place))
    };
    let read = "read show-user 1000 -p Linger".to_string();
    // Off before and on now: read, register, read; and noted in the record.
    let (result, seen, notes, noted) = run("linux", vec!["Linger=no\n", "Linger=yes\n"], false);
    assert_eq!(result, Ok(7));
    assert_eq!(seen, LingerSeen { before: Linger::Off, now: Linger::On, recorded: true });
    assert_eq!(notes, [read.clone(), "registered".to_string(), read.clone()]);
    assert!(noted);
    // On before and now: nothing noted.
    let (_, seen, _, noted) = run("linux", vec!["Linger=yes\n", "Linger=yes\n"], false);
    assert_eq!((seen.before, seen.now), (Linger::On, Linger::On));
    assert!(!noted);
    // Off before and still off: nothing noted.
    let (_, seen, _, noted) = run("linux", vec!["Linger=no\n", "Linger=no\n"], false);
    assert_eq!((seen.before, seen.now), (Linger::Off, Linger::Off));
    assert!(!noted);
    // A registration that failed notes nothing, whatever lingering did.
    let (result, _, _, noted) = run("linux", vec!["Linger=no\n", "Linger=yes\n"], true);
    assert_eq!(result, Err("no"));
    assert!(!noted);
    // macOS: no read at all.
    let (_, seen, notes, noted) = run("macos", vec![], false);
    assert_eq!((seen.before, seen.now), (Linger::Unknown, Linger::Unknown));
    assert_eq!(notes, ["registered".to_string()]);
    assert!(!noted);
}
