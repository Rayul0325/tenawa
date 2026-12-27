//! Tests of the options, the language and the questions: what is asked, in which order, and what
//! an option or an earlier answer already says.

use super::*;

fn resolved(options: Options, settings: &Settings, typed: Option<&str>) -> (Result<Answers, Stop>, String) {
    resolved_knowing(options, settings, Known::default(), typed)
}

fn resolved_knowing(
    options: Options,
    settings: &Settings,
    known: Known,
    typed: Option<&str>,
) -> (Result<Answers, Stop>, String) {
    resolved_looking(options, settings, known, typed, Looks::none())
}

fn resolved_looking(
    options: Options,
    settings: &Settings,
    known: Known,
    typed: Option<&str>,
    looks: Looks<'_>,
) -> (Result<Answers, Stop>, String) {
    let (mut shown, mut err) = (Vec::new(), Vec::new());
    let mut out = Out { out: &mut shown, err: &mut err };
    let answers = match typed {
        Some(typed) => {
            let mut keyboard = Cursor::new(typed.as_bytes().to_vec());
            resolve(options, settings, known, Lang::En, Some(&mut keyboard), &mut out, looks)
        }
        None => resolve(options, settings, known, Lang::En, None, &mut out, looks),
    };
    (answers, String::from_utf8(shown).unwrap())
}

fn every_option() -> Options {
    Options {
        role: Some(Role::Main),
        capture: Some(true),
        address: Some(AddressChoice::None),
        ..Options::default()
    }
}

#[test]
fn with_nobody_to_ask_a_missing_answer_stops_setup_and_is_named() {
    let (stopped, shown) = resolved(Options::default(), &Settings::default(), None);
    assert_eq!(stopped, Err(Stop::Missing(vec!["--role", "--capture", "--address"])));
    assert_eq!(shown, "", "nothing is asked when nobody is there");
    // One answer short names that one.
    let short = Options { capture: None, ..every_option() };
    assert_eq!(resolved(short, &Settings::default(), None).0, Err(Stop::Missing(vec!["--capture"])));
    // Cloudflare needs its host name.
    let cloudflare = Options { address: Some(AddressChoice::Cloudflare), ..every_option() };
    assert_eq!(
        resolved(cloudflare, &Settings::default(), None).0,
        Err(Stop::Missing(vec!["--cloudflare-hostname"]))
    );
    let sentence = missing_sentence(Lang::En, &["--role", "--capture"]);
    assert!(sentence.contains("--role, --capture") && sentence.contains("Nothing was changed"), "{sentence}");
    assert!(missing_sentence(Lang::Ko, &["--role"]).contains("--role"));
}

#[test]
fn options_alone_answer_every_question() {
    let (answers, shown) = resolved(every_option(), &Settings::default(), None);
    let answers = answers.unwrap();
    assert_eq!(shown, "");
    assert_eq!((answers.role, answers.capture), (Role::Main, true));
    assert_eq!(answers.address, AddressPlan::Make(AddressChoice::None));
    // The start mode has no default, and the language is not required.
    assert_eq!((answers.start_mode, answers.language, answers.engine_start), (None, None, None));
}

#[test]
fn what_the_settings_hold_answers_for_a_missing_option() {
    let chosen = Settings {
        role: Some(Role::Main),
        capture: tenawa_store::CaptureSettings { enabled: Some(false), ..Default::default() },
        outside: Some(OutsideAddress {
            address: "https://me.example".to_string(),
            made_by: AddressSource::Manual,
        }),
        ..Settings::default()
    };
    let answers = resolved(Options::default(), &chosen, None).0.unwrap();
    assert_eq!((answers.role, answers.capture), (Role::Main, false));
    assert_eq!(answers.address, AddressPlan::Keep);
    // An option wins over the settings.
    let answers = resolved(Options { capture: Some(true), ..Options::default() }, &chosen, None).0.unwrap();
    assert!(answers.capture);
}

#[test]
fn a_person_at_a_terminal_is_asked_what_no_option_says_in_this_order() {
    // The role, the outside address, capture, the start mode: the numbers and letters.
    let typed = "1\nauto\noff\n2\n";
    let (answers, shown) = resolved(Options::default(), &Settings::default(), Some(typed));
    let answers = answers.unwrap();
    assert_eq!((answers.role, answers.capture), (Role::Main, false));
    assert_eq!(answers.start_mode, Some(StartMode::Bypass));
    assert_eq!(answers.address, AddressPlan::Make(AddressChoice::Auto));
    // Each question once, in the order of the plan, and the language never.
    let questions = [
        "Is this the first computer you use tenawa on?",
        "Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?",
        "Open new terminal windows as sessions tenawa can see?",
        "When a chat app asks tenawa to start an agent",
    ];
    let at: Vec<usize> = questions.iter().map(|question| shown.find(question).expect(question)).collect();
    assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{at:?} in:\n{shown}");
    for question in questions {
        assert_eq!(shown.matches(question).count(), 1, "`{question}` in:\n{shown}");
    }
    assert!(!shown.contains("Language") && !shown.contains("언어"), "{shown}");
    // The start mode by its number or by its older word.
    assert_eq!(
        [start_mode_answer("1"), start_mode_answer("2"), start_mode_answer("bypass"), start_mode_answer("")],
        [Some(StartMode::Ask), Some(StartMode::Bypass), Some(StartMode::Bypass), None]
    );
    // The older words are still taken; `n` of the outside address is `none`; `2` is a joining computer.
    let (answers, _) = resolved(Options::default(), &Settings::default(), Some("main\nnone\non\nask\n"));
    let answers = answers.unwrap();
    assert_eq!((answers.role, answers.capture, answers.start_mode), (Role::Main, true, Some(StartMode::Ask)));
    assert_eq!(answers.address, AddressPlan::Make(AddressChoice::None));
    let (answers, _) = resolved(Options::default(), &Settings::default(), Some("n\n"));
    assert!(answers.is_err());
    let (answers, shown) = resolved(Options::default(), &Settings::default(), Some("2\n\nn\n\n"));
    let answers = answers.unwrap();
    assert_eq!(
        (answers.role, answers.address.clone()),
        (Role::Member, AddressPlan::Make(AddressChoice::None))
    );
    assert!(
        !shown.contains("MCP address that chat apps"),
        "a joining computer is not asked for an address: {shown}"
    );
    // An option is not asked again; an answer that is none is asked again. (What an empty
    // line at the start mode leaves is pinned by the tests of the command, onboarding.rs.)
    let (answers, shown) = resolved(every_option(), &Settings::default(), Some("perhaps\n1\n"));
    assert_eq!(answers.unwrap().start_mode, Some(StartMode::Ask));
    assert!(!shown.contains("first computer") && !shown.contains("Open new terminal"), "{shown}");
    assert_eq!(shown.matches("When a chat app asks tenawa").count(), 2, "{shown}");
    // The input ends: what is still open is missing.
    let (stopped, _) = resolved(Options::default(), &Settings::default(), Some("1\n"));
    assert!(matches!(stopped, Err(Stop::Missing(_))), "{stopped:?}");
}

/// A look at port 443 that notes the port it was asked about.
fn counting(
    calls: &std::cell::RefCell<Vec<u16>>,
    said: Result<bool, String>,
) -> impl Fn(u16) -> Result<bool, String> + '_ {
    move |port| {
        calls.borrow_mut().push(port);
        said.clone()
    }
}

fn knowing_tailscale() -> Known {
    Known { tailscale: true, ..Known::default() }
}

#[test]
fn the_look_at_port_443_is_made_only_for_a_role_that_is_main() {
    // The role was not answered (three answers that are none, then the input goes on): the
    // address question is still asked, and nothing is looked at for a computer whose role
    // is not known to be main.
    let calls = std::cell::RefCell::new(Vec::new());
    let look = counting(&calls, Ok(true));
    let looks = Looks { intro: None, port_443: &look };
    let (stopped, shown) = resolved_looking(
        Options::default(),
        &Settings::default(),
        knowing_tailscale(),
        Some("x\nx\nx\nauto\n"),
        looks,
    );
    assert!(matches!(stopped, Err(Stop::Missing(_))), "{stopped:?}");
    assert!(shown.contains("MCP address that chat apps"), "{shown}");
    assert_eq!(*calls.borrow(), Vec::<u16>::new(), "{shown}");
    // A role that is main: one look, for the port of the service, before the question.
    let looks = Looks { intro: None, port_443: &look };
    let (answers, shown) = resolved_looking(
        every_option_but_address(),
        &Settings::default(),
        knowing_tailscale(),
        Some("none\n"),
        looks,
    );
    assert_eq!(answers.unwrap().address, AddressPlan::Make(AddressChoice::None));
    assert_eq!(*calls.borrow(), [8362], "{shown}");
}

fn every_option_but_address() -> Options {
    Options { address: None, ..every_option() }
}

#[test]
fn the_look_at_port_443_is_not_made_when_the_service_has_no_fixed_port() {
    let calls = std::cell::RefCell::new(Vec::new());
    let look = counting(&calls, Ok(true));
    let looks = Looks { intro: None, port_443: &look };
    let mut settings = Settings::default();
    settings.remote.port = 0;
    let (answers, shown) =
        resolved_looking(every_option_but_address(), &settings, knowing_tailscale(), Some("none\n"), looks);
    assert!(answers.is_ok());
    assert_eq!(*calls.borrow(), Vec::<u16>::new(), "{shown}");
    assert!(!shown.contains("port 443"), "{shown}");
}

/// (The English lines are pinned by the tests of the command, onboarding.rs.)
#[test]
fn what_the_look_at_port_443_came_to_is_said_in_korean_too() {
    let said = port_443_line(Lang::Ko, &Ok(true)).unwrap();
    assert!(said.starts_with("! Tailscale 의 443 포트는 이미 다른 것을 내보내고 있습니다."), "{said}");
    assert!(
        said.contains("guide/connect.ko.md 의 「443 을 다른 서비스가 이미 쓸 때, 경로 아래의 주소」"),
        "{said}"
    );
    assert_eq!(
        port_443_line(Lang::Ko, &Err("stopped".to_string())).as_deref(),
        Some("· Tailscale 이 내보내는 것을 읽지 못했습니다\n")
    );
}

#[test]
fn what_setup_found_and_will_do_is_shown_once_before_the_first_question_and_only_to_a_person() {
    let intro = || Looks { intro: Some("FOUND\n".to_string()), ..Looks::none() };
    // A person is asked: it comes first, once.
    let (_, shown) = resolved_looking(
        Options::default(),
        &Settings::default(),
        Known::default(),
        Some("1\nn\nn\n\n"),
        intro(),
    );
    assert!(shown.starts_with("FOUND\nIs this the first computer"), "{shown}");
    assert_eq!(shown.matches("FOUND").count(), 1, "{shown}");
    // Nobody is asked: it is not shown.
    let (_, shown) =
        resolved_looking(Options::default(), &Settings::default(), Known::default(), None, intro());
    assert_eq!(shown, "");
    // Every question answered by an option: no question, no blocks.
    let (_, shown) = resolved_looking(
        Options { start_mode: Some(StartMode::Ask), ..every_option() },
        &Settings::default(),
        Known::default(),
        Some(""),
        intro(),
    );
    assert_eq!(shown, "");
}

/// (The English questions are pinned by the tests of the command, onboarding.rs.)
#[test]
fn the_questions_are_in_korean_too_with_the_same_choices() {
    let role = role_question(Lang::Ko);
    assert!(role.starts_with("tenawa 를 쓰는 첫 번째 컴퓨터입니까?\n  1) 네, 첫 번째입니다: 이 컴퓨터가 대표 컴퓨터가 되고 바깥 주소를 가집니다\n  2) 아니요, 대표 컴퓨터가 이미 있습니다: 이 컴퓨터는 거기에 합류합니다\n"), "{role}");
    assert!(role.ends_with("`main`, `member` 도 됩니다):"), "{role}");
    let address = address_question(Lang::Ko, false);
    assert!(address.starts_with("챗 앱(ChatGPT·Claude·Grok)에 등록할 MCP 주소를 만들까요?\n인터넷에서 이 컴퓨터의 tenawa 에 닿는 주소(바깥 주소)입니다. 그 주소에 닿는 누구나 연결을 요청할 수 있지만, 내가 승인하지 않은 요청은 거절됩니다.\n  y) 네: 이 컴퓨터에 Tailscale 이나 Cloudflare 가 있으면 그것으로 만듭니다\n  n) 아니요: 바깥 주소를 두지 않습니다\n"), "{address}");
    assert!(
        address.contains("`auto`, `tailscale`, `cloudflare`, `none` 과 https:// 주소도 됩니다"),
        "{address}"
    );
    assert_eq!(
        capture_question(Lang::Ko),
        "새 터미널 창을 tenawa 가 볼 수 있는 세션으로 열까요? (셸 시작 파일에 한 줄을 더합니다) [y/n]"
    );
    let mode = start_mode_question(Lang::Ko, None);
    assert!(mode.starts_with("챗 앱이 tenawa 에게 에이전트를 시작해 달라고 할 때 (Enter: 나중에 정하기):\n  1) 사람이 직접 시작하는 것과 같게 시작합니다: 에이전트 자신의 설정대로 권한을 묻습니다 (ask)\n  2) 에이전트 자신의 「권한을 묻지 않는」 옵션이 있으면 그것을 붙여 시작합니다 (bypass)\n"), "{mode}");
    assert!(start_mode_question(Lang::Ko, Some(StartMode::Ask)).contains("(Enter: ask 그대로 두기):"));
}

/// (The English blocks are pinned by the tests of the command, onboarding.rs.)
#[test]
fn the_blocks_say_what_was_found_and_what_will_be_done_in_korean_too() {
    let tailscale = Known { tailscale: true, ..Known::default() };
    let ko = intro_text(Lang::Ko, None, "~/.local/bin", tailscale);
    assert!(ko.starts_with("tenawa 준비 — 먼저 이 컴퓨터를 살폈습니다\n"), "{ko}");
    for line in [
        "  · 엔진: 프로그램을 찾지 못했습니다\n",
        "  ✔ tailscale: PATH 에서 찾았습니다\n",
        "  · cloudflared: PATH 에서 찾지 못했습니다\n",
        "이렇게 하겠습니다 (되돌리는 법은 끝에 보여 드립니다):\n",
        "  - tenawa 서비스가 로그인하면 스스로 켜지도록 등록합니다\n",
    ] {
        assert!(ko.contains(line), "`{line}` missing from:\n{ko}");
    }
    assert!(
        ko.contains(&format!(
            "  - 시험한 엔진 빌드 (버전 {TESTED_VERSION}) 를 내려받아 ~/.local/bin 에 둡니다."
        )),
        "{ko}"
    );
    let found = intro_text(Lang::Ko, Some("~/.local/bin/hc"), "~/.local/bin", tailscale);
    assert!(
        found.contains(
            "  ✔ 엔진: 프로그램을 찾았습니다 (~/.local/bin/hc). 버전은 답을 받은 뒤에 물어봅니다\n"
        ),
        "{found}"
    );
}

#[test]
fn the_language_part_of_a_locale_decides_and_the_first_variable_that_is_set_counts() {
    let only = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string())
    };
    for (pairs, wanted) in [
        (&[("LANG", "ko_KR.UTF-8")][..], Language::Ko),
        (&[("LANG", "KO_kr")], Language::Ko),
        (&[("LANG", "ko")], Language::Ko),
        (&[("LANG", "ko@euro")], Language::Ko),
        (&[("LANG", "ko-KR")], Language::Ko),
        // Each of the four marks ends the language part where it is the only one there.
        (&[("LANG", "ko.UTF-8")], Language::Ko),
        (&[("LANG", "kok.UTF-8")], Language::En),
        // An empty variable counts as not set, whatever the lookup says (the
        // lookup of the program, `Process::var`, drops it too: this rule is the
        // function's own, and only this case can tell it).
        (&[("LC_ALL", ""), ("LANG", "ko_KR")], Language::Ko),
        (&[("LC_ALL", "en_US"), ("LC_MESSAGES", ""), ("LANG", "ko_KR")], Language::En),
        (&[("LC_MESSAGES", ""), ("LANG", "ko_KR")], Language::Ko),
        (&[("LC_ALL", "ko_KR"), ("LC_MESSAGES", "en_US"), ("LANG", "en_US")], Language::Ko),
        (&[("LC_ALL", "en_US"), ("LC_MESSAGES", "ko_KR"), ("LANG", "ko_KR")], Language::En),
        (&[("LC_MESSAGES", "ko_KR"), ("LANG", "en_US")], Language::Ko),
        (&[("LC_MESSAGES", "en_US"), ("LANG", "ko_KR")], Language::En),
        (&[("LC_ALL", "C"), ("LANG", "ko_KR")], Language::En),
        (&[("LANG", "kok_IN.UTF-8")], Language::En),
        (&[("LANG", "C")], Language::En),
        (&[("LANG", "POSIX")], Language::En),
        (&[("LANG", "")], Language::En),
        (&[], Language::En),
    ] {
        assert_eq!(locale_language(&only(pairs)), wanted, "{pairs:?}");
    }
}

#[test]
fn a_computer_that_joins_has_no_outside_address() {
    let member = Options { role: Some(Role::Member), address: None, ..every_option() };
    let answers = resolved(member.clone(), &Settings::default(), None).0.unwrap();
    assert_eq!(answers.address, AddressPlan::Make(AddressChoice::None), "not asked for, and none");
    for asked in
        [AddressChoice::Auto, AddressChoice::Tailscale, AddressChoice::Manual("https://x.example".into())]
    {
        let stopped =
            resolved(Options { address: Some(asked), ..member.clone() }, &Settings::default(), None).0;
        assert!(
            matches!(&stopped, Err(Stop::Refused(why)) if why.starts_with("unsupported:") && why.contains("--address none")),
            "{stopped:?}"
        );
    }
    // One that is joined already cannot be made a main computer by setup.
    let joined = Settings {
        role: Some(Role::Member),
        main_address: Some("https://main.example".to_string()),
        ..Settings::default()
    };
    let stopped = resolved(every_option(), &joined, None).0;
    assert!(
        matches!(&stopped, Err(Stop::Refused(why)) if why.contains("https://main.example") && why.contains("tenawa leave")),
        "{stopped:?}"
    );
    // Asked for nothing, it stays what it is.
    let answers = resolved(Options { capture: Some(false), ..Options::default() }, &joined, None).0.unwrap();
    assert_eq!(answers.role, Role::Member);
}

#[test]
fn the_address_option_takes_its_words_or_an_address() {
    assert_eq!(AddressChoice::parse("auto"), Ok(AddressChoice::Auto));
    assert_eq!(AddressChoice::parse(" tailscale "), Ok(AddressChoice::Tailscale));
    assert_eq!(AddressChoice::parse("cloudflare"), Ok(AddressChoice::Cloudflare));
    assert_eq!(AddressChoice::parse("none"), Ok(AddressChoice::None));
    assert_eq!(
        AddressChoice::parse("https://Me.Example/"),
        Ok(AddressChoice::Manual("https://me.example".to_string()))
    );
}

#[test]
fn the_main_address_for_the_join_must_be_encrypted_too() {
    let (code, out, err) =
        run_line(&process(&["setup", "--role", "member", "--main-address", "http://main.example"]));
    assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
    assert!(err.contains("invalid_input") && err.contains("https://"), "{err}");
    let (code, _, err) = run_line(&process(&["setup", "--role", "member", "--host", "two words"]));
    assert_eq!(code, EXIT_FAILED);
    assert!(err.contains("invalid_input"), "{err}");
}

#[test]
fn an_answer_given_once_is_kept_by_a_later_run_without_that_option() {
    // A main computer that was set up with `--address none`: the settings hold the role
    // and capture, the setup record that "none" was the answer.
    let chosen = Settings {
        role: Some(Role::Main),
        capture: tenawa_store::CaptureSettings { enabled: Some(false), ..Default::default() },
        ..Settings::default()
    };
    let one = Options { start_mode: Some(StartMode::Ask), ..Options::default() };
    let known = Known { no_address_chosen: true, ..Known::default() };
    let (answers, shown) = resolved_knowing(one.clone(), &chosen, known, None);
    let answers = answers.unwrap();
    assert_eq!((answers.address, answers.start_mode), (AddressPlan::Keep, Some(StartMode::Ask)));
    assert_eq!(shown, "");
    // Without that answer on record the address is still missing.
    assert_eq!(resolved(one, &chosen, None).0, Err(Stop::Missing(vec!["--address"])));
    // An option of this run wins over what was answered before.
    let tailscale = Options { address: Some(AddressChoice::Tailscale), ..Options::default() };
    let answers = resolved_knowing(tailscale, &chosen, known, None).0.unwrap();
    assert_eq!(answers.address, AddressPlan::Make(AddressChoice::Tailscale));
}

#[test]
fn auto_asks_for_the_host_name_when_it_would_take_cloudflare() {
    let auto = || Options { address: Some(AddressChoice::Auto), ..every_option() };
    let only_cloudflared = Known { cloudflared: true, ..Known::default() };
    // `cloudflared` is the only tool there and no host name is known: a missing answer,
    // as when Cloudflare is asked for by name.
    assert_eq!(
        resolved_knowing(auto(), &Settings::default(), only_cloudflared, None).0,
        Err(Stop::Missing(vec!["--cloudflare-hostname"]))
    );
    // With a terminal it is asked.
    let (answers, shown) =
        resolved_knowing(auto(), &Settings::default(), only_cloudflared, Some("t.example.com\n\n"));
    assert_eq!(answers.unwrap().cloudflare_hostname.as_deref(), Some("t.example.com"));
    assert!(shown.contains("Host name for the Cloudflare tunnel"), "{shown}");
    // Given as an option, or kept from the tunnel made before, it is not missing.
    let named = Options { cloudflare_hostname: Some("t.example.com".into()), ..auto() };
    assert!(resolved_knowing(named, &Settings::default(), only_cloudflared, None).0.is_ok());
    let made = Settings {
        outside: Some(OutsideAddress {
            address: "https://t.example.com".to_string(),
            made_by: AddressSource::Cloudflare,
        }),
        ..Settings::default()
    };
    let answers = resolved_knowing(auto(), &made, only_cloudflared, None).0.unwrap();
    assert_eq!(answers.cloudflare_hostname.as_deref(), Some("t.example.com"));
    // `auto` does not take Cloudflare when Tailscale is there, when neither is, or when an
    // address written by hand is kept: no host name is needed then.
    let by_hand = Settings {
        outside: Some(OutsideAddress {
            address: "https://me.example".into(),
            made_by: AddressSource::Manual,
        }),
        ..Settings::default()
    };
    for (known, settings) in [
        (Known { tailscale: true, cloudflared: true, ..Known::default() }, Settings::default()),
        (Known::default(), Settings::default()),
        (only_cloudflared, by_hand),
    ] {
        assert!(resolved_knowing(auto(), &settings, known, None).0.is_ok(), "{known:?}");
    }
}

#[test]
fn every_question_has_its_option_in_both_languages() {
    for lang in [Lang::En, Lang::Ko] {
        let spec = command();
        let command = crate::cli::localized(
            (spec.args)(clap::Command::new(spec.name), lang),
            spec.about.pick(lang),
            lang,
        );
        let help = command.try_get_matches_from(["setup", "--help"]).unwrap_err().render().to_string();
        for option in [
            "--engine-start",
            "--role",
            "--main-address",
            "--capture",
            "--shell",
            "--start-mode",
            "--address",
            "--cloudflare-hostname",
            "--language",
            "--default-agent",
        ] {
            assert!(help.contains(option), "`{option}` missing from:\n{help}");
        }
    }
}

#[test]
fn the_address_question_leads_with_the_mcp_address_and_says_plainly_that_it_is_on_the_internet() {
    let english = address_question(Lang::En, false);
    // The lead, then the one plain line, then the choices, in that order.
    let at = |text: &str| english.find(text).unwrap_or_else(|| panic!("`{text}` missing from:\n{english}"));
    let order = [
        at("Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?"),
        at("It is an address on the internet (the outside address) that reaches tenawa on this computer."),
        at(
            "Anyone who reaches it can ask to connect, but a request without a connection you approved is refused.",
        ),
        at("  y) yes: with Tailscale or Cloudflare, when this computer has one of them"),
        at("  n) no: no outside address"),
        at("(The older words `auto`, `tailscale`, `cloudflare`, `none` and an https:// address work too.)"),
    ];
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    let korean = address_question(Lang::Ko, false);
    let at = |text: &str| korean.find(text).unwrap_or_else(|| panic!("`{text}` missing from:\n{korean}"));
    let order = [
        at("챗 앱(ChatGPT·Claude·Grok)에 등록할 MCP 주소를 만들까요?"),
        at("인터넷에서 이 컴퓨터의 tenawa 에 닿는 주소(바깥 주소)입니다."),
        at("그 주소에 닿는 누구나 연결을 요청할 수 있지만, 내가 승인하지 않은 요청은 거절됩니다."),
        at("  y) 네: 이 컴퓨터에 Tailscale 이나 Cloudflare 가 있으면 그것으로 만듭니다"),
        at("  n) 아니요: 바깥 주소를 두지 않습니다"),
        at("(옛 낱말 `auto`, `tailscale`, `cloudflare`, `none` 과 https:// 주소도 됩니다.)"),
    ];
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    // No stronger claim than the one the README makes.
    for text in [english, korean] {
        for stronger in ["safe", "secure", "nothing can", "안전", "아무 일도"] {
            assert!(!text.contains(stronger), "`{stronger}` in {text}");
        }
    }
}
