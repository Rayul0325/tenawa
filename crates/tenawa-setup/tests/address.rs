#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The outside address: the `https://` rule, and Tailscale and Cloudflare
//! as stand-ins that record how they were called and answer what the real
//! programs answer. No real tunnel is asked, turned on or turned off.

mod support;

use std::cell::{Cell, RefCell};
use std::fs;
use support::{Fake, Scratch, UID, failed, said};
use tenawa_setup::address::{
    behind_hand_made_set, cloudflare_on, hand_made_off_by_hand, has_cloudflared, has_tailscale, off_by_hand,
    port_443_taken, recorded, shared_443, tailscale_on, turn_off, turn_off_again, turn_off_recorded,
};
use tenawa_setup::made::made_paths;
use tenawa_setup::{
    AddressError, Boundary, LoaderProblem, NoAddress, OffFailure, Os, Ran, Shared443, TurnedOff, Withheld,
    outside_address,
};
use tenawa_store::{AddressSource, OutsideAddress};

const PORT: u16 = 8362;

/// What `tailscale funnel status --json` says with a funnel in front of `target`.
fn funnel_to(target: &str) -> String {
    format!(
        "{{\n  \"TCP\": {{ \"443\": {{ \"HTTPS\": true }} }},\n  \"Web\": {{ \"box.tail1234.ts.net:443\": {{ \"Handlers\": {{ \"/\": {{ \"Proxy\": \"{target}\" }} }} }} }},\n  \"AllowFunnel\": {{ \"box.tail1234.ts.net:443\": true }}\n}}\n"
    )
}

/// What `tailscale status --json` says while it runs.
const RUNNING: &str = "{ \"BackendState\": \"Running\" }\n";

/// A `tailscale` whose funnel is on or off.
fn tailscale(on: &Cell<bool>) -> Fake<'_> {
    Fake::new(move |line, _| {
        Ok(match line {
            "tailscale funnel status --json" if on.get() => said(&funnel_to("http://127.0.0.1:8362")),
            "tailscale funnel status --json" => said("{}\n"),
            "tailscale status --json" => said(RUNNING),
            "tailscale funnel --bg 8362" => {
                on.set(true);
                said(
                    "Available on the internet:\n\nhttps://box.tail1234.ts.net/\n|-- proxy http://127.0.0.1:8362\n",
                )
            }
            "tailscale funnel --https=443 --set-path=/ off" => {
                on.set(false);
                said("")
            }
            other => panic!("unexpected: {other}"),
        })
    })
}

fn outside(address: &str, made_by: AddressSource) -> OutsideAddress {
    OutsideAddress { address: address.to_string(), made_by }
}

/// (That only `https://` is taken is tested where it is refused: by the
/// commands `address set` and `setup --address`.)
#[test]
fn an_outside_address_is_a_plain_host_and_at_most_a_plain_path() {
    for (text, stored) in [
        ("https://me.example", "https://me.example"),
        ("  https://Me.Example/  ", "https://me.example"),
        ("https://me.example:8443/tenawa/", "https://me.example:8443/tenawa"),
        ("https://box.tail1234.ts.net", "https://box.tail1234.ts.net"),
        ("https://203.0.113.7:443", "https://203.0.113.7:443"),
    ] {
        assert_eq!(outside_address(text).as_deref(), Ok(stored), "{text}");
    }
    for odd in [
        "https://",
        "https://user:pw@me.example",
        "https://me.example/?key=1",
        "https://me.example/#top",
        "https://me.example/a b",
        "https://me.example/../x",
        "https://me.example//x",
        "https://:443",
    ] {
        assert_eq!(outside_address(odd), Err(AddressError::NotPlain), "{odd}");
    }
}

#[test]
fn an_outside_address_has_a_real_host_and_port_and_is_not_this_computer() {
    // The scheme is a word in any letter case, stored in lower case.
    assert_eq!(outside_address("HTTPS://Me.Example/Tenawa").as_deref(), Ok("https://me.example/Tenawa"));
    assert_eq!(outside_address("Https://me.example:8443").as_deref(), Ok("https://me.example:8443"));
    for (text, refused) in [
        ("https://a..b", AddressError::BadHost("a..b".into())),
        ("https://.", AddressError::BadHost(".".into())),
        ("https://-box.example", AddressError::BadHost("-box.example".into())),
        ("https://box_1.example", AddressError::BadHost("box_1.example".into())),
        ("https://host:abc", AddressError::BadPort("abc".into())),
        ("https://a:b:c", AddressError::BadPort("b:c".into())),
        ("https://me.example:99999", AddressError::BadPort("99999".into())),
        ("https://me.example:0", AddressError::BadPort("0".into())),
        ("https://me.example:+443", AddressError::BadPort("+443".into())),
        ("https://me.example:", AddressError::BadPort(String::new())),
        ("https://localhost", AddressError::NotOutside("localhost".into())),
        ("https://LocalHost:8362", AddressError::NotOutside("localhost".into())),
        ("https://app.localhost", AddressError::NotOutside("app.localhost".into())),
        ("https://127.0.0.1:8362", AddressError::NotOutside("127.0.0.1".into())),
        ("https://127.1.2.3", AddressError::NotOutside("127.1.2.3".into())),
        ("https://0.0.0.0", AddressError::NotOutside("0.0.0.0".into())),
    ] {
        assert_eq!(outside_address(text), Err(refused), "{text}");
    }
    let said = outside_address("https://localhost").unwrap_err().to_string();
    assert!(said.contains("reachable from outside"), "{said}");
}

#[test]
fn this_computer_is_refused_in_every_spelling_of_its_address() {
    // The loopback and the unspecified address, as the system itself would read them: fewer
    // than four numbers, one number, octal, hexadecimal, and IPv6 in brackets.
    for (host, shown) in [
        ("0x7f.0.0.1", "0x7f.0.0.1 (127.0.0.1)"),
        ("0X7F.0.0.1", "0x7f.0.0.1 (127.0.0.1)"),
        ("127.1", "127.1 (127.0.0.1)"),
        ("127.0.1", "127.0.1 (127.0.0.1)"),
        ("0177.0.0.1", "0177.0.0.1 (127.0.0.1)"),
        ("2130706433", "2130706433 (127.0.0.1)"),
        ("0x7f000001", "0x7f000001 (127.0.0.1)"),
        ("017700000001", "017700000001 (127.0.0.1)"),
        ("127.0x10.0377.1", "127.0x10.0377.1 (127.16.255.1)"),
        ("0", "0 (0.0.0.0)"),
        ("0.0", "0.0 (0.0.0.0)"),
        ("0x0", "0x0 (0.0.0.0)"),
        ("000.0.0.0", "000.0.0.0 (0.0.0.0)"),
        ("[::1]", "[::1]"),
        ("[0:0:0:0:0:0:0:1]", "[0:0:0:0:0:0:0:1]"),
        ("[::]", "[::]"),
        ("[::ffff:127.0.0.1]", "[::ffff:127.0.0.1]"),
        ("[::FFFF:7f00:1]", "[::ffff:7f00:1]"),
        ("[::ffff:0.0.0.0]", "[::ffff:0.0.0.0]"),
    ] {
        for text in [format!("https://{host}"), format!("https://{host}:8362/x")] {
            assert_eq!(outside_address(&text), Err(AddressError::NotOutside(shown.to_string())), "{text}");
        }
    }
    // A host made only of such numbers that is no address is no host name either.
    for host in [
        "256.1.1.1",
        "1.2.3.4.5",
        "256.1",
        "1.2.65536",
        "1.16777216",
        "4294967296",
        "0x100000000",
        "08.0.0.1",
        "0x.0.0.1",
        "1..2",
        "127.0.0.1.",
        // An IPv6 address that is not this computer: the entrance serves under a host name
        // or an IPv4 address.
        "[2001:db8::1]",
        "[nonsense]",
        "[]",
    ] {
        let text = format!("https://{host}");
        let refused = outside_address(&text);
        assert!(matches!(refused, Err(AddressError::BadHost(_))), "{text}: {refused:?}");
    }
    // A bracket that is not closed, or something other than a port after it, is no address at all.
    for text in ["https://[::1", "https://[::1]x", "https://[::1]8362"] {
        assert_eq!(outside_address(text), Err(AddressError::NotPlain), "{text}");
    }
    // Any other address is one, in whatever spelling, and is stored as its four numbers.
    for (text, stored) in [
        ("https://1.2.3", "https://1.2.0.3"),
        ("https://0xcb.0.0x71.07:8443/t", "https://203.0.113.7:8443/t"),
        ("https://3405803783", "https://203.0.113.7"),
        ("https://010.1", "https://8.0.0.1"),
        ("https://203.0.113.7", "https://203.0.113.7"),
    ] {
        assert_eq!(outside_address(text).as_deref(), Ok(stored), "{text}");
    }
    // A name that only looks like numbers in part is a host name.
    for name in ["0x7f.example", "127.0.0.1.example.com", "deadbeef", "1a.2b", "0xg.1"] {
        assert_eq!(outside_address(&format!("https://{name}")), Ok(format!("https://{name}")), "{name}");
    }
}

#[test]
fn tailscale_funnel_is_turned_on_in_front_of_the_port_and_gives_the_address() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let on = Cell::new(false);
    let fake = tailscale(&on);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    assert!(has_tailscale(&place) && !has_cloudflared(&place));

    let made = tailscale_on(&place, PORT).unwrap();
    assert_eq!(made.address, "https://box.tail1234.ts.net");
    assert_eq!(
        (made.made_by, made.turned_on, made.not_started.clone()),
        (AddressSource::Tailscale, true, None)
    );
    assert_eq!(made.as_setting(), outside("https://box.tail1234.ts.net", AddressSource::Tailscale));
    assert_eq!(
        fake.runs(),
        [
            "tailscale funnel status --json",
            "tailscale status --json",
            "tailscale funnel --bg 8362",
            "tailscale funnel status --json"
        ]
    );
    assert_eq!(
        fake.calls.borrow()[0].program,
        scratch.bin().join("tailscale"),
        "the one of the scratch PATH"
    );
}

#[test]
fn a_funnel_that_is_on_already_is_not_turned_on_again() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let on = Cell::new(true);
    let fake = tailscale(&on);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let again = tailscale_on(&scratch.place(&lookup, &fake, Os::MacOs), PORT).unwrap();
    assert_eq!((again.address.as_str(), again.turned_on), ("https://box.tail1234.ts.net", false));
    assert_eq!(fake.runs(), ["tailscale funnel status --json"]);
}

#[test]
fn a_funnel_to_tenawa_that_was_there_before_setup_is_used_with_its_port_and_path_and_never_turned_off() {
    // The person's own site on port 443, and their funnel to tenawa on 8443; or tenawa
    // served under `/tenawa` next to their site under `/`.
    let on_8443 = "{\"TCP\":{\"443\":{\"HTTPS\":true},\"8443\":{\"HTTPS\":true}},\"Web\":{\"box.tail1234.ts.net:443\":{\"Handlers\":{\"/\":{\"Proxy\":\"http://127.0.0.1:3000\"}}},\"box.tail1234.ts.net:8443\":{\"Handlers\":{\"/\":{\"Proxy\":\"http://127.0.0.1:8362\"}}}},\"AllowFunnel\":{\"box.tail1234.ts.net:443\":true,\"box.tail1234.ts.net:8443\":true}}";
    let under_path = "{\"TCP\":{\"443\":{\"HTTPS\":true}},\"Web\":{\"box.tail1234.ts.net:443\":{\"Handlers\":{\"/\":{\"Proxy\":\"http://127.0.0.1:3000\"},\"/tenawa\":{\"Proxy\":\"http://127.0.0.1:8362\"}}}},\"AllowFunnel\":{\"box.tail1234.ts.net:443\":true}}";
    for (status, address, by_hand) in [
        (on_8443, "https://box.tail1234.ts.net:8443", "tailscale funnel --https=8443 --set-path=/ off"),
        (
            under_path,
            "https://box.tail1234.ts.net/tenawa",
            "tailscale funnel --https=443 --set-path=/tenawa off",
        ),
    ] {
        let scratch = Scratch::new();
        scratch.stand_in("tailscale");
        let fake = Fake::new(|line, _| match line {
            "tailscale funnel status --json" => Ok(said(status)),
            other => panic!("nothing may be changed, but `{other}` was run"),
        });
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        let made = tailscale_on(&place, PORT).unwrap();
        assert_eq!((made.address.as_str(), made.turned_on, made.setups), (address, false, false));
        // Uninstall leaves it on, and says how to turn it off by hand.
        fake.clear();
        assert_eq!(
            turn_off(&place, &made.as_setting(), PORT),
            TurnedOff::NotSetups { how: by_hand.to_string() }
        );
        assert_eq!(fake.runs(), Vec::<String>::new());
    }
}

#[test]
fn what_the_person_serves_over_tailscale_is_never_replaced() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    // Port 443 forwards to something of the person's own; and tenawa served on port 443
    // inside the tailnet only (no funnel), which is no outside address either.
    for status in [
        funnel_to("http://127.0.0.1:3000"),
        funnel_to("http://127.0.0.1:8362")
            .replace("\"box.tail1234.ts.net:443\": true", "\"box.tail1234.ts.net:443\": false"),
    ] {
        let fake = Fake::new(|line, _| match line {
            "tailscale funnel status --json" => Ok(said(&status)),
            other => panic!("nothing may be changed, but `{other}` was run"),
        });
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        assert_eq!(tailscale_on(&place, PORT), Err(NoAddress::TailscaleBusy), "{status}");
        assert_eq!(fake.runs(), ["tailscale funnel status --json"]);
    }
}

#[test]
fn a_funnel_that_is_no_longer_the_one_to_tenawa_is_not_turned_off() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let on = Cell::new(false);
    let fake = tailscale(&on);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let made = tailscale_on(&place, PORT).unwrap();
    // Since setup turned its funnel on, the person pointed port 443 at something of their own.
    let theirs = Fake::new(|line, _| match line {
        "tailscale funnel status --json" => Ok(said(&funnel_to("http://127.0.0.1:3000"))),
        other => panic!("nothing may be changed, but `{other}` was run"),
    });
    let place = scratch.place(&lookup, &theirs, Os::MacOs);
    let turned = turn_off(&place, &made.as_setting(), PORT);
    assert_eq!(turned, TurnedOff::LeftAlone);
    assert_eq!(theirs.runs(), ["tailscale funnel status --json"]);
}

#[test]
fn turning_off_turns_off_the_funnel_setup_turned_on() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let on = Cell::new(false);
    let fake = tailscale(&on);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let made = tailscale_on(&place, PORT).unwrap();
    assert!(made.turned_on && made.setups);
    fake.clear();
    let turned = turn_off(&place, &made.as_setting(), PORT);
    assert_eq!(turned, TurnedOff::Off { left: None });
    assert_eq!(
        fake.runs(),
        [
            "tailscale funnel status --json",
            "tailscale funnel --https=443 --set-path=/ off",
            "tailscale funnel status --json",
            "tailscale status --json"
        ]
    );
    assert!(!on.get());
    // Off already: nothing is left of setup's, and nothing is run for it.
    fake.clear();
    let turned = turn_off(&place, &made.as_setting(), PORT);
    assert!(matches!(turned, TurnedOff::NotSetups { .. }), "{turned:?}");
    assert_eq!(fake.runs(), Vec::<String>::new());

    // Turned on by setup, and Tailscale gone since: said, not guessed.
    on.set(false);
    let made = tailscale_on(&place, PORT).unwrap();
    fs::remove_file(scratch.bin().join("tailscale")).unwrap();
    let turned = turn_off(&place, &made.as_setting(), PORT);
    assert_eq!(turned, TurnedOff::Failed(OffFailure::NotInstalled("tailscale")));
    assert_eq!(OffFailure::NotInstalled("tailscale").to_string(), "`tailscale` was not found on PATH");
}

#[test]
fn a_tailscale_that_cannot_make_the_address_says_why_and_setup_goes_on() {
    let scratch = Scratch::new();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let untouched = Fake::untouched();
    // Not installed: nothing is run.
    assert_eq!(
        tailscale_on(&scratch.place(&lookup, &untouched, Os::MacOs), PORT),
        Err(NoAddress::NotInstalled("tailscale"))
    );
    scratch.stand_in("tailscale");
    // No fixed port to forward to.
    assert_eq!(tailscale_on(&scratch.place(&lookup, &untouched, Os::MacOs), 0), Err(NoAddress::PortNotFixed));

    type Says<'a> = &'a dyn Fn(&str) -> Ran;
    let cases: [(Says<'_>, &str); 4] = [
        (&|_| failed(1, "Tailscale is stopped.\n"), "Tailscale could not be asked: Tailscale is stopped."),
        (
            &|line| {
                if line.contains("status") {
                    said("{}")
                } else {
                    failed(1, "Funnel is not enabled on your tailnet.\n")
                }
            },
            "Tailscale did not turn Funnel on: Funnel is not enabled on your tailnet.",
        ),
        (&|line| if line.contains("status") { said("{}") } else { said("") }, "does not report a funnel"),
        (&|_| said("not json"), "not JSON"),
    ];
    for (answer, expected) in cases {
        let fake = Fake::new(|line, _| {
            Ok(if line == "tailscale status --json" { said(RUNNING) } else { answer(line) })
        });
        let refused = tailscale_on(&scratch.place(&lookup, &fake, Os::MacOs), PORT).unwrap_err();
        assert!(refused.to_string().contains(expected), "{refused}");
    }
    // What a tunnel reports once it is on is not taken as it is either: it has to be an
    // address the entrance can be served under.
    let turned_on = Cell::new(false);
    let fake = Fake::new(|line, _| {
        Ok(if line == "tailscale status --json" {
            said(RUNNING)
        } else if line.contains("--bg") {
            turned_on.set(true);
            said("")
        } else if turned_on.get() {
            said(&funnel_to("http://127.0.0.1:8362").replace("box.tail1234.ts.net:443", "bad host/x:443"))
        } else {
            said("{}")
        })
    });
    let refused = tailscale_on(&scratch.place(&lookup, &fake, Os::MacOs), PORT).unwrap_err();
    assert!(
        matches!(&refused, NoAddress::AfterTurnedOn { reason, .. } if matches!(**reason, NoAddress::Unusable(_))),
        "{refused:?}"
    );
}

/// A `tailscale` that turns its funnel on and off, and of which each
/// answer can be made to fail: the question for the status (`deaf`), and
/// the order to turn the funnel off (`stuck`).
struct Tailscale {
    on: Cell<bool>,
    deaf: Cell<bool>,
    stuck: Cell<bool>,
}

impl Tailscale {
    fn new() -> Tailscale {
        Tailscale { on: Cell::new(false), deaf: Cell::new(false), stuck: Cell::new(false) }
    }

    fn fake(&self) -> Fake<'_> {
        Fake::new(move |line, _| {
            Ok(match line {
                "tailscale funnel status --json" if self.deaf.get() => failed(1, "Tailscale is stopped.\n"),
                "tailscale funnel status --json" if self.on.get() => {
                    said(&funnel_to("http://127.0.0.1:8362"))
                }
                "tailscale funnel status --json" => said("{}\n"),
                "tailscale status --json" => said(RUNNING),
                "tailscale funnel --bg 8362" => {
                    self.on.set(true);
                    said("")
                }
                "tailscale funnel --https=443 --set-path=/ off" if self.stuck.get() => {
                    failed(1, "Tailscale is stopped.\n")
                }
                "tailscale funnel --https=443 --set-path=/ off" => {
                    self.on.set(false);
                    said("")
                }
                other => panic!("unexpected: {other}"),
            })
        })
    }
}

const FUNNEL_OFF: &str = "tailscale funnel --https=443 --set-path=/ off";

#[test]
fn a_funnel_that_cannot_be_turned_off_stays_recorded_and_is_turned_off_by_a_later_run() {
    // Tailscale is installed, but stopped: it cannot be asked; or it answers, and does not
    // turn the funnel off.
    type Break = fn(&Tailscale, bool);
    let breaks: [(Break, &str); 2] = [
        (
            |tailscale, broken| tailscale.deaf.set(broken),
            "Tailscale could not be asked: Tailscale is stopped.",
        ),
        (
            |tailscale, broken| tailscale.stuck.set(broken),
            "Tailscale did not turn Funnel off: Tailscale is stopped.",
        ),
    ];
    for (set_broken, expected) in breaks {
        let scratch = Scratch::new();
        scratch.stand_in("tailscale");
        let tailscale = Tailscale::new();
        let fake = tailscale.fake();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        let made = tailscale_on(&place, PORT).unwrap();

        set_broken(&tailscale, true);
        let turned = turn_off(&place, &made.as_setting(), PORT);
        let TurnedOff::Failed(why) = &turned else { panic!("{turned:?}") };
        assert_eq!(why.to_string(), expected);
        // It is still on, and still known as the one setup turned on.
        assert!(tailscale.on.get());
        assert_eq!(recorded(&place), [(AddressSource::Tailscale, vec![FUNNEL_OFF.to_string()])]);

        // Tailscale runs again: the same call turns it off now.
        set_broken(&tailscale, false);
        fake.clear();
        assert_eq!(turn_off(&place, &made.as_setting(), PORT), TurnedOff::Off { left: None });
        assert_eq!(
            fake.runs(),
            [
                "tailscale funnel status --json",
                FUNNEL_OFF,
                "tailscale funnel status --json",
                "tailscale status --json"
            ]
        );
        assert!(!tailscale.on.get() && recorded(&place).is_empty());
    }
}

#[test]
fn a_funnel_that_cannot_be_looked_at_after_it_was_asked_for_is_recorded_as_possibly_on() {
    // The funnel is on, and then Tailscale does not answer the question what it serves.
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let tailscale = Tailscale::new();
    let asked = Cell::new(0);
    let inner = tailscale.fake();
    let fake = Fake::new(|line, call| {
        if line == "tailscale funnel status --json" {
            asked.set(asked.get() + 1);
            tailscale.deaf.set(asked.get() == 2);
        }
        inner.run(call)
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let refused = tailscale_on(&place, PORT).unwrap_err();
    assert_eq!(
        refused,
        NoAddress::MayBeOn {
            command: None,
            status: "Tailscale is stopped.".to_string(),
            by_hand: FUNNEL_OFF.to_string()
        }
    );
    let said = refused.to_string();
    for words in ["is not known", "written in the setup record", "`tailscale funnel status`", FUNNEL_OFF] {
        assert!(said.contains(words), "`{words}` missing from: {said}");
    }
    assert!(!said.contains("did not turn"), "{said}");
    // Nothing was turned off on a guess.
    assert_eq!(
        fake.runs(),
        [
            "tailscale funnel status --json",
            "tailscale status --json",
            "tailscale funnel --bg 8362",
            "tailscale funnel status --json"
        ]
    );
    assert!(tailscale.on.get());
    // A later run settles it.
    assert_eq!(recorded(&place), [(AddressSource::Tailscale, vec![FUNNEL_OFF.to_string()])]);
    assert_eq!(turn_off_recorded(&place, AddressSource::Tailscale, PORT), TurnedOff::Off { left: None });
    assert!(!tailscale.on.get() && recorded(&place).is_empty());
}

#[test]
fn a_funnel_that_could_not_be_turned_off_again_is_in_the_record_for_a_later_run() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let tailscale = Tailscale::new();
    tailscale.stuck.set(true);
    let inner = tailscale.fake();
    // The funnel is on, at a host name no address can be made of: it is to be turned off again.
    let fake = Fake::new(|line, call| {
        if line == "tailscale funnel status --json" && tailscale.on.get() {
            let status =
                funnel_to("http://127.0.0.1:8362").replace("box.tail1234.ts.net:443", "bad host/x:443");
            return Ok(said(&status));
        }
        inner.run(call)
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);

    let refused = tailscale_on(&place, PORT).unwrap_err();
    let said = refused.to_string();
    // (What Tailscale said ends with a period: inside the parentheses it stands without it.)
    for words in [
        "could not be turned off again (Tailscale is stopped): it may still be on",
        "stays in the setup record",
        "`tailscale funnel --https=443 --set-path=/ off`",
    ] {
        assert!(said.contains(words), "`{words}` missing from: {said}");
    }
    // It was written down before it was on: the settings never held its address, the
    // record does, and that is enough to turn it off.
    assert!(tailscale.on.get());
    assert_eq!(recorded(&place), [(AddressSource::Tailscale, vec![FUNNEL_OFF.to_string()])]);
    tailscale.stuck.set(false);
    fake.clear();
    assert_eq!(turn_off_recorded(&place, AddressSource::Tailscale, PORT), TurnedOff::Off { left: None });
    assert_eq!(
        fake.runs(),
        [
            "tailscale funnel status --json",
            FUNNEL_OFF,
            "tailscale funnel status --json",
            "tailscale status --json"
        ]
    );
    assert!(!tailscale.on.get() && recorded(&place).is_empty());
    // Nothing recorded: nothing to turn off, and nothing is run.
    fake.clear();
    assert_eq!(turn_off_recorded(&place, AddressSource::Tailscale, PORT), TurnedOff::NothingOfOurs);
    assert_eq!(turn_off_recorded(&place, AddressSource::Cloudflare, PORT), TurnedOff::NothingOfOurs);
    assert_eq!(fake.runs(), Vec::<String>::new());
}

#[test]
fn what_a_run_turned_on_is_turned_off_again_when_its_address_cannot_be_kept() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let tailscale = Tailscale::new();
    let fake = tailscale.fake();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    // This run turned it on: it is turned off again.
    let made = tailscale_on(&place, PORT).unwrap();
    assert_eq!(turn_off_again(&place, &made, PORT), Some(TurnedOff::Off { left: None }));
    assert!(!tailscale.on.get() && recorded(&place).is_empty());

    // On before this run (setup's own, from an earlier one): it stays on, and recorded.
    tailscale_on(&place, PORT).unwrap();
    let found = tailscale_on(&place, PORT).unwrap();
    assert!(!found.turned_on && found.setups);
    fake.clear();
    assert_eq!(turn_off_again(&place, &found, PORT), None);
    assert_eq!(fake.runs(), Vec::<String>::new());
    assert!(tailscale.on.get());
    assert_eq!(recorded(&place).len(), 1);
}

#[test]
fn a_funnel_path_that_cannot_be_one_line_is_never_written_into_the_record() {
    // Written into the record as it is, such a path would add entries of its own: here one
    // that says setup made the person's own folder `keep` (which would then be deleted
    // when it is empty).
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let keep = scratch.home().join("keep");
    fs::create_dir_all(&keep).unwrap();
    let crafted = format!("/t\nmade\t{}", keep.display());
    let status = serde_json::json!({
        "TCP": { "443": { "HTTPS": true } },
        "Web": { "box.tail1234.ts.net:443": { "Handlers": { crafted.as_str(): { "Proxy": "http://127.0.0.1:8362" } } } },
        "AllowFunnel": { "box.tail1234.ts.net:443": true }
    })
    .to_string();
    let on = Cell::new(false);
    let fake = Fake::new(|line, _| {
        Ok(if line == "tailscale status --json" {
            said(RUNNING)
        } else if line.contains("--bg") {
            on.set(true);
            said("")
        } else if line.contains("status") && on.get() {
            said(&status)
        } else if line.contains("status") {
            said("{}")
        } else {
            failed(1, "no such funnel\n")
        })
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let refused = tailscale_on(&place, PORT).unwrap_err();
    // Only the path `/` is ever recorded for a funnel setup asks for: this one is not setup's.
    assert!(matches!(refused, NoAddress::TailscaleRefused(_)), "{refused:?}");
    assert!(!made_paths(&place).contains(&keep), "{:?}", made_paths(&place));
    let record = fs::read_to_string(scratch.dirs().data.join("setup-made")).unwrap_or_default();
    assert!(!record.contains("keep"), "{record}");
}

/// A `cloudflared` (and a `launchctl`) that remember the tunnels made.
fn cloudflare<'a>(tunnels: &'a RefCell<Vec<String>>, loaded: &'a Cell<bool>) -> Fake<'a> {
    Fake::new(move |line, _| {
        let words: Vec<&str> = line.split(' ').collect();
        Ok(match (words[0], words[1], words.get(2).copied().unwrap_or_default()) {
            ("cloudflared", "tunnel", "list") => {
                let listed: Vec<String> = tunnels
                    .borrow()
                    .iter()
                    .map(|name| {
                        format!("{{\"id\":\"6ff42ae2-765d-4adf-8112-31c55c1551ef\",\"name\":\"{name}\"}}")
                    })
                    .collect();
                said(&format!("[{}]\n", listed.join(",")))
            }
            ("cloudflared", "tunnel", "create") => {
                tunnels.borrow_mut().push(words[3].to_string());
                said("Created tunnel tenawa with id 6ff42ae2-765d-4adf-8112-31c55c1551ef\n")
            }
            ("cloudflared", "tunnel", "route") => said("Added CNAME\n"),
            ("launchctl", "print", _) if loaded.get() => said("{}"),
            ("launchctl", "print", _) => failed(113, "Could not find service\n"),
            ("launchctl", "bootstrap", _) => {
                loaded.set(true);
                said("")
            }
            ("launchctl", "bootout", _) => {
                loaded.set(false);
                said("")
            }
            _ => panic!("unexpected: {line}"),
        })
    })
}

#[test]
fn a_cloudflare_tunnel_is_made_routed_and_kept_running_by_an_entry_of_its_own() {
    let scratch = Scratch::new();
    let cloudflared = scratch.stand_in("cloudflared");
    scratch.stand_in("launchctl");
    let (tunnels, loaded) = (RefCell::new(vec!["somebody-elses".to_string()]), Cell::new(false));
    let fake = cloudflare(&tunnels, &loaded);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    fs::create_dir_all(scratch.dirs().data).unwrap();
    let before = support::tree(&scratch.home());

    let made = cloudflare_on(&place, PORT, Some("Tenawa.Example.com"), None).unwrap();
    assert_eq!(made.address, "https://tenawa.example.com");
    assert_eq!(
        (made.made_by, made.turned_on, made.not_started.clone()),
        (AddressSource::Cloudflare, true, None)
    );
    let entry = scratch.home().join("Library").join("LaunchAgents").join("tenawa.tunnel.plist");
    let config = scratch.dirs().data.join("tunnel").join("config.yml");
    assert_eq!(
        fake.runs(),
        [
            "cloudflared tunnel list --output json".to_string(),
            "cloudflared tunnel create tenawa".to_string(),
            "cloudflared tunnel list --output json".to_string(),
            "cloudflared tunnel route dns 6ff42ae2-765d-4adf-8112-31c55c1551ef tenawa.example.com"
                .to_string(),
            format!("launchctl print gui/{UID}/tenawa.tunnel"),
            format!("launchctl bootstrap gui/{UID} {}", entry.display()),
        ]
    );
    // The tunnel forwards to the service on this computer, and to nothing else.
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("tunnel: 6ff42ae2-765d-4adf-8112-31c55c1551ef\n"), "{text}");
    let credentials = scratch.home().join(".cloudflared").join("6ff42ae2-765d-4adf-8112-31c55c1551ef.json");
    assert!(text.contains(&format!("credentials-file: \"{}\"\n", credentials.display())), "{text}");
    assert!(text.contains("  - hostname: tenawa.example.com\n    service: http://127.0.0.1:8362\n  - service: http_status:404\n"), "{text}");
    assert_eq!(support::mode_of(&config), 0o600);
    // The entry runs the `cloudflared` of the scratch PATH with that file.
    let plist = fs::read_to_string(&entry).unwrap();
    for word in [
        cloudflared.display().to_string(),
        "tunnel".into(),
        "--config".into(),
        config.display().to_string(),
        "run".into(),
    ] {
        assert!(plist.contains(&format!("<string>{word}</string>")), "`{word}` missing from:\n{plist}");
    }
    assert!(plist.contains("<string>tenawa.tunnel</string>"), "{plist}");

    // Again, with the address in the settings: nothing is made or routed a second time.
    fake.clear();
    let known = made.as_setting();
    let again = cloudflare_on(&place, PORT, Some("tenawa.example.com"), Some(&known)).unwrap();
    assert_eq!(again.address, "https://tenawa.example.com");
    assert!(!fake.runs().iter().any(|run| run.starts_with("cloudflared")), "{:?}", fake.runs());
    assert_eq!(tunnels.borrow().len(), 2);

    // Off: the entry and the tunnel's files go; what is in the person's account is said, not deleted.
    fake.clear();
    let turned = turn_off(&place, &known, PORT);
    assert!(
        matches!(&turned, TurnedOff::Off { left: Some(left) } if left.contains("cloudflared tunnel delete tenawa")),
        "{turned:?}"
    );
    assert_eq!(
        fake.runs(),
        [
            format!("launchctl print gui/{UID}/tenawa.tunnel"),
            format!("launchctl bootout gui/{UID}/tenawa.tunnel")
        ]
    );
    assert_eq!(support::tree(&scratch.home()), before, "nothing of the tunnel is left in the home");
    assert_eq!(*tunnels.borrow(), ["somebody-elses", "tenawa"], "no tunnel was deleted");
}

#[test]
fn a_tunnel_named_after_tenawa_that_is_there_is_used_and_not_made_again() {
    let scratch = Scratch::new();
    scratch.stand_in("cloudflared");
    scratch.stand_in("launchctl");
    let (tunnels, loaded) = (RefCell::new(vec!["tenawa".to_string()]), Cell::new(false));
    let fake = cloudflare(&tunnels, &loaded);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    // It was made on this computer: its credentials are here.
    let credentials = scratch.home().join(".cloudflared").join("6ff42ae2-765d-4adf-8112-31c55c1551ef.json");
    fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    fs::write(&credentials, "{}").unwrap();
    let made =
        cloudflare_on(&scratch.place(&lookup, &fake, Os::MacOs), PORT, Some("t.example.com"), None).unwrap();
    assert!(made.turned_on && made.setups);
    assert!(!fake.runs().iter().any(|run| run.contains("create")), "{:?}", fake.runs());
}

#[test]
fn a_tunnel_named_after_tenawa_that_another_computer_made_is_not_used() {
    let scratch = Scratch::new();
    scratch.stand_in("cloudflared");
    scratch.stand_in("launchctl");
    let (tunnels, loaded) = (RefCell::new(vec!["tenawa".to_string()]), Cell::new(false));
    let fake = cloudflare(&tunnels, &loaded);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let refused = cloudflare_on(&scratch.place(&lookup, &fake, Os::MacOs), PORT, Some("t.example.com"), None)
        .unwrap_err();
    assert_eq!(refused, NoAddress::CloudflareElsewhere("6ff42ae2-765d-4adf-8112-31c55c1551ef".to_string()));
    assert!(refused.to_string().contains("cloudflared tunnel delete tenawa"), "{refused}");
    // Nothing was routed, written or started.
    assert_eq!(fake.runs(), ["cloudflared tunnel list --output json"]);
    assert!(!scratch.dirs().data.exists() && !scratch.home().join("Library").exists());
}

#[test]
fn a_cloudflare_that_cannot_make_the_address_says_why_and_changes_nothing() {
    let scratch = Scratch::new();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let untouched = Fake::untouched();
    let on = |fake: &Fake<'_>, port: u16, name: Option<&str>| {
        cloudflare_on(&scratch.place(&lookup, fake, Os::MacOs), port, name, None)
    };
    assert_eq!(on(&untouched, PORT, Some("t.example.com")), Err(NoAddress::NotInstalled("cloudflared")));
    scratch.stand_in("cloudflared");
    assert_eq!(on(&untouched, 0, Some("t.example.com")), Err(NoAddress::PortNotFixed));
    assert_eq!(on(&untouched, PORT, None), Err(NoAddress::CloudflareNeedsHostname));
    assert_eq!(on(&untouched, PORT, Some("  ")), Err(NoAddress::CloudflareNeedsHostname));
    for odd in [
        "localhost",
        "a b.example.com",
        "-x.example.com",
        "x.example.com/path",
        "https://x.example.com",
        "x..com",
    ] {
        assert_eq!(on(&untouched, PORT, Some(odd)), Err(NoAddress::NotAHostName(odd.to_string())), "{odd}");
    }

    // Not logged in.
    let fake = Fake::new(|_, _| Ok(failed(1, "Cannot determine default origin certificate path.\n")));
    let refused = on(&fake, PORT, Some("t.example.com")).unwrap_err();
    assert!(
        matches!(&refused, NoAddress::CloudflareNotReady(why) if why.contains("origin certificate")),
        "{refused:?}"
    );
    assert!(refused.to_string().contains("cloudflared tunnel login"), "{refused}");
    assert_eq!(fake.runs(), ["cloudflared tunnel list --output json"]);

    // The host name is taken already: the tunnel exists, nothing is written, nothing is started.
    let credentials = scratch.home().join(".cloudflared").join("6ff42ae2.json");
    fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    fs::write(&credentials, "{}").unwrap();
    let fake = Fake::new(|line, _| {
        Ok(if line.contains("list") {
            said("[{\"id\":\"6ff42ae2\",\"name\":\"tenawa\"}]")
        } else {
            failed(1, "An A, AAAA, or CNAME record with that host already exists.\n")
        })
    });
    let refused = on(&fake, PORT, Some("t.example.com")).unwrap_err();
    assert!(
        matches!(&refused, NoAddress::CloudflareRefused(why) if why.contains("already exists")),
        "{refused:?}"
    );
    assert!(!scratch.dirs().data.exists() && !scratch.home().join("Library").exists());
}

#[test]
fn a_tunnel_entry_that_cannot_be_unloaded_keeps_its_files_and_is_tried_again() {
    let scratch = Scratch::new();
    scratch.stand_in("cloudflared");
    scratch.stand_in("launchctl");
    let (tunnels, loaded) = (RefCell::new(Vec::new()), Cell::new(false));
    let inner = cloudflare(&tunnels, &loaded);
    let refuses = Cell::new(false);
    let fake = Fake::new(|line, call| {
        if refuses.get() && line.starts_with("launchctl bootout ") {
            return Ok(failed(5, "Boot-out failed: 5: Input/output error\n"));
        }
        inner.run(call)
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    fs::create_dir_all(scratch.dirs().data).unwrap();
    // (The credentials `cloudflared tunnel create` leaves on the computer that made the tunnel.)
    let credentials = scratch.home().join(".cloudflared").join("6ff42ae2-765d-4adf-8112-31c55c1551ef.json");
    fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    fs::write(&credentials, "{}").unwrap();
    let before = support::tree(&scratch.home());

    let made = cloudflare_on(&place, PORT, Some("t.example.com"), None).unwrap();
    // Written down as setup's own, with how to take it away by hand.
    let by_hand = off_by_hand(&place, &made.as_setting());
    assert_eq!(recorded(&place), [(AddressSource::Cloudflare, by_hand.clone())]);
    assert!(by_hand[0].starts_with("launchctl bootout ") && by_hand[1].starts_with("rm "), "{by_hand:?}");
    let with_tunnel = (support::tree(&scratch.home()), support::tree(&scratch.dirs().data));

    // `launchctl` does not unload the entry: nothing is changed.
    refuses.set(true);
    let turned = turn_off(&place, &made.as_setting(), PORT);
    assert!(
        matches!(&turned, TurnedOff::Failed(OffFailure::EntryNotUnloaded { entry, problem: LoaderProblem::Said(problem) })
            if entry == "tenawa.tunnel" && problem.contains("Input/output error")),
        "{turned:?}"
    );
    assert!(loaded.get(), "the tunnel still runs");
    assert_eq!((support::tree(&scratch.home()), support::tree(&scratch.dirs().data)), with_tunnel);
    assert_eq!(recorded(&place).len(), 1);

    // The next run does not take it for off: it asks, unloads, and only then deletes.
    refuses.set(false);
    fake.clear();
    let turned = turn_off_recorded(&place, AddressSource::Cloudflare, PORT);
    assert!(matches!(turned, TurnedOff::Off { .. }), "{turned:?}");
    assert_eq!(
        fake.runs(),
        [
            format!("launchctl print gui/{UID}/tenawa.tunnel"),
            format!("launchctl bootout gui/{UID}/tenawa.tunnel")
        ]
    );
    assert!(!loaded.get() && recorded(&place).is_empty());
    assert_eq!(support::tree(&scratch.home()), before);
    assert!(!scratch.dirs().data.join("tunnel").exists());
}

#[test]
fn what_setup_turned_on_for_cloudflare_is_turned_off_again_when_its_address_cannot_be_kept() {
    let scratch = Scratch::new();
    scratch.stand_in("cloudflared");
    scratch.stand_in("launchctl");
    let (tunnels, loaded) = (RefCell::new(Vec::new()), Cell::new(false));
    let fake = cloudflare(&tunnels, &loaded);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let made = cloudflare_on(&place, PORT, Some("t.example.com"), None).unwrap();
    assert!(loaded.get() && made.turned_on);
    let again = turn_off_again(&place, &made, PORT);
    assert!(matches!(again, Some(TurnedOff::Off { .. })), "{again:?}");
    assert!(!loaded.get() && recorded(&place).is_empty());
    assert!(!scratch.home().join("Library").exists() && !scratch.dirs().data.join("tunnel").exists());
}

#[test]
fn on_linux_a_tunnel_unit_systemd_cannot_take_is_recorded_and_taken_again_next_time() {
    let scratch = Scratch::new();
    scratch.stand_in("cloudflared");
    scratch.stand_in("systemctl");
    let tunnels = RefCell::new(Vec::new());
    let unused = Cell::new(false);
    let inner = cloudflare(&tunnels, &unused);
    let no_bus = Cell::new(true);
    let fake = Fake::new(|line, call| {
        if !line.starts_with("systemctl ") {
            return inner.run(call);
        }
        Ok(if no_bus.get() { failed(1, "Failed to connect to bus\n") } else { said("") })
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::Linux);

    // The address is made, but the tunnel does not run: said as that, not as a remark.
    let made = cloudflare_on(&place, PORT, Some("t.example.com"), None).unwrap();
    assert_eq!(made.address, "https://t.example.com");
    assert!(
        matches!(&made.not_enabled, Some(LoaderProblem::Said(why)) if why.contains("Failed to connect to bus")),
        "{made:?}"
    );
    assert_eq!(made.not_started, None);
    // What was made is there and recorded: a later run can finish it, uninstall can take it away.
    let unit = scratch.home().join(".config").join("systemd").join("user").join("tenawa-tunnel.service");
    assert!(unit.is_file() && scratch.dirs().data.join("tunnel").join("config.yml").is_file());
    assert_eq!(recorded(&place).len(), 1);

    // Again, with the address in the settings and systemd reachable: nothing is made a second
    // time, and the unit is taken.
    no_bus.set(false);
    fake.clear();
    let again = cloudflare_on(&place, PORT, Some("t.example.com"), Some(&made.as_setting())).unwrap();
    assert_eq!(again.not_enabled, None);
    assert!(!fake.runs().iter().any(|run| run.starts_with("cloudflared")), "{:?}", fake.runs());
    assert_eq!(
        fake.runs()[..2],
        ["systemctl --user daemon-reload", "systemctl --user enable tenawa-tunnel.service"]
    );
    let turned = turn_off(&place, &again.as_setting(), PORT);
    assert!(matches!(turned, TurnedOff::Off { .. }), "{turned:?}");
    assert!(!unit.exists() && recorded(&place).is_empty());
}

#[test]
fn the_tunnels_entry_is_known_as_loaded_by_its_own_name_and_stays_when_nobody_can_be_asked() {
    for (os, manager, entry_name, entry_path) in [
        (Os::MacOs, "launchctl", "tenawa.tunnel", "Library/LaunchAgents/tenawa.tunnel.plist"),
        (Os::Linux, "systemctl", "tenawa-tunnel.service", ".config/systemd/user/tenawa-tunnel.service"),
    ] {
        // Made where the service manager loads (or enables) the tunnel's entry.
        let scratch = Scratch::new();
        scratch.stand_in("cloudflared");
        scratch.stand_in(manager);
        let (tunnels, loaded) = (RefCell::new(Vec::new()), Cell::new(false));
        let inner = cloudflare(&tunnels, &loaded);
        let fake = Fake::new(
            |line, call| {
                if line.starts_with("systemctl ") { Ok(said("")) } else { inner.run(call) }
            },
        );
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, os);
        let made = cloudflare_on(&place, PORT, Some("t.example.com"), None).unwrap();
        assert_eq!((made.not_started.clone(), made.not_enabled.clone()), (None, None), "{os:?}");
        // The record says so of the tunnel's entry, and of that one only.
        let record = fs::read_to_string(scratch.dirs().data.join("setup-made")).unwrap();
        let loaded_entries: Vec<&str> = record.lines().filter(|line| line.starts_with("loaded\t")).collect();
        assert_eq!(loaded_entries, ["loaded\ttunnel"], "{os:?}: {record}");

        // The service manager's program is gone from PATH: the tunnel may be running, so
        // turning it off fails, and nothing of it was changed.
        let (entry, config) =
            (scratch.home().join(entry_path), scratch.dirs().data.join("tunnel/config.yml"));
        fs::remove_file(scratch.bin().join(manager)).unwrap();
        let turned = turn_off(&place, &made.as_setting(), PORT);
        assert_eq!(
            turned,
            TurnedOff::Failed(OffFailure::EntryNotUnloaded {
                entry: entry_name.to_string(),
                problem: LoaderProblem::NotFound(manager),
            }),
            "{os:?}"
        );
        assert!(entry.is_file() && config.is_file(), "{os:?}");
        assert_eq!(recorded(&place).len(), 1, "{os:?}");

        // Made where nobody could load (or enable) the entry: no service manager on PATH.
        let scratch = Scratch::new();
        scratch.stand_in("cloudflared");
        let (tunnels, loaded) = (RefCell::new(Vec::new()), Cell::new(false));
        let fake = cloudflare(&tunnels, &loaded);
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, os);
        let made = cloudflare_on(&place, PORT, Some("t.example.com"), None).unwrap();
        let record = fs::read_to_string(scratch.dirs().data.join("setup-made")).unwrap();
        assert!(!record.contains("loaded\t"), "{os:?}: {record}");
        let (entry, config) =
            (scratch.home().join(entry_path), scratch.dirs().data.join("tunnel/config.yml"));
        assert!(entry.is_file() && config.is_file(), "{os:?}");
        let turned = turn_off(&place, &made.as_setting(), PORT);
        match os {
            // An agent file is a standing order launchd loads at the next login: with nobody
            // to ask it stays, and so do the tunnel's files.
            Os::MacOs => {
                assert_eq!(made.not_started, Some(LoaderProblem::NotFound("launchctl")));
                assert_eq!(
                    turned,
                    TurnedOff::Failed(OffFailure::EntryNotUnloaded {
                        entry: entry_name.to_string(),
                        problem: LoaderProblem::NotFound("launchctl"),
                    })
                );
                assert!(entry.is_file() && config.is_file());
                assert_eq!(recorded(&place).len(), 1);
            }
            // A unit setup never enabled, and that nothing enables, starts nothing: it goes,
            // with the tunnel's files.
            Os::Linux => {
                assert_eq!(made.not_enabled, Some(LoaderProblem::NotFound("systemctl")));
                assert!(matches!(turned, TurnedOff::Off { .. }), "{turned:?}");
                assert!(!entry.exists() && !scratch.dirs().data.join("tunnel").exists());
                assert!(recorded(&place).is_empty());
            }
            Os::Windows => unreachable!("this test is about the two Unix computers"),
        }
    }
}

#[test]
fn a_tunnel_entry_that_is_unloaded_but_whose_file_cannot_be_deleted_is_said_as_that() {
    use std::os::unix::fs::PermissionsExt;
    for (os, manager, entry_path, unloads) in [
        (Os::MacOs, "launchctl", "Library/LaunchAgents/tenawa.tunnel.plist", "launchctl bootout "),
        (
            Os::Linux,
            "systemctl",
            ".config/systemd/user/tenawa-tunnel.service",
            "systemctl --user disable --now ",
        ),
    ] {
        let scratch = Scratch::new();
        scratch.stand_in("cloudflared");
        scratch.stand_in(manager);
        let (tunnels, loaded) = (RefCell::new(Vec::new()), Cell::new(false));
        let inner = cloudflare(&tunnels, &loaded);
        let fake = Fake::new(
            |line, call| {
                if line.starts_with("systemctl ") { Ok(said("")) } else { inner.run(call) }
            },
        );
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, os);
        let made = cloudflare_on(&place, PORT, Some("t.example.com"), None).unwrap();
        let (entry, config) =
            (scratch.home().join(entry_path), scratch.dirs().data.join("tunnel/config.yml"));
        assert!(entry.is_file() && config.is_file(), "{os:?}");

        // The folder of the entries takes no change now: the service manager unloads the
        // entry, and then its file cannot be deleted.
        let folder = entry.parent().unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
        fake.clear();
        let turned = turn_off(&place, &made.as_setting(), PORT);
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        // Not "the entry could not be unloaded", and not a success: the one failure after
        // which something has changed, with the system's words about the file.
        let entry_text = entry.display().to_string();
        assert!(
            matches!(&turned, TurnedOff::Failed(OffFailure::EntryFileLeft(problem)) if problem.starts_with(&entry_text)),
            "{os:?}: {turned:?}"
        );
        assert!(fake.runs().iter().any(|run| run.starts_with(unloads)), "{os:?}: {:?}", fake.runs());
        assert!(!loaded.get(), "{os:?}: the entry is unloaded");
        // The file is there, and so are the tunnel's own files and the record: the next
        // run finishes.
        assert!(entry.is_file() && config.is_file(), "{os:?}");
        assert_eq!(recorded(&place).len(), 1, "{os:?}");
        let turned = turn_off(&place, &made.as_setting(), PORT);
        assert!(matches!(turned, TurnedOff::Off { .. }), "{os:?}: {turned:?}");
        assert!(!entry.exists() && !scratch.dirs().data.join("tunnel").exists(), "{os:?}");
        assert!(recorded(&place).is_empty(), "{os:?}");
    }
}

/// What `port_443_taken` is asked, as the setup command asks it: one
/// read-only look, and nothing else.
fn looked_at_443(scratch: &Scratch, status: &str, port: u16) -> (Result<bool, String>, Vec<String>) {
    let fake = Fake::new(|line, _| match line {
        "tailscale funnel status --json" => Ok(said(status)),
        other => panic!("only the look may be run, but `{other}` was"),
    });
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let taken = port_443_taken(&scratch.place(&lookup, &fake, Os::MacOs), port);
    (taken, fake.runs())
}

#[test]
fn port_443_is_taken_when_something_else_is_served_there() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    // Something of the person's own on 443; and tenawa served on 443 inside the tailnet
    // only (no funnel), which is no outside address either: `tailscale_on` would find both busy.
    for status in [
        funnel_to("http://127.0.0.1:3000"),
        funnel_to("http://127.0.0.1:8362")
            .replace("\"box.tail1234.ts.net:443\": true", "\"box.tail1234.ts.net:443\": false"),
    ] {
        let (taken, runs) = looked_at_443(&scratch, &status, PORT);
        assert_eq!(taken, Ok(true), "{status}");
        assert_eq!(runs, ["tailscale funnel status --json"]);
    }
}

#[test]
fn port_443_is_not_taken_when_nothing_or_only_tenawas_own_line_is_there() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    // Nothing served (an empty object); only tenawa's own funnel.
    for status in
        ["{}\n", funnel_to("http://127.0.0.1:8362").as_str(), funnel_to("http://localhost:8362").as_str()]
    {
        assert_eq!(looked_at_443(&scratch, status, PORT).0, Ok(false), "{status}");
    }
    // The line of tenawa's own is the one that forwards to the port asked about.
    assert_eq!(looked_at_443(&scratch, &funnel_to("http://127.0.0.1:8362"), 9000).0, Ok(true));
}

#[test]
fn port_443_when_tailscale_cannot_say_is_an_error_not_free() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let stopped = Fake::new(|_, _| Ok(failed(1, "Tailscale is stopped.\n")));
    assert_eq!(
        port_443_taken(&scratch.place(&lookup, &stopped, Os::MacOs), PORT),
        Err("Tailscale is stopped.".to_string())
    );
    let not_json = Fake::new(|_, _| Ok(said("<html>")));
    assert_eq!(
        port_443_taken(&scratch.place(&lookup, &not_json, Os::MacOs), PORT),
        Err("its answer is not JSON".to_string())
    );
    // Without `tailscale` there is nothing to ask: an error, and nothing is run.
    let bare = Scratch::new();
    let bare_env = bare.env(&[]);
    let bare_lookup = |key: &str| bare_env.get(key).cloned();
    let untouched = Fake::untouched();
    assert!(port_443_taken(&bare.place(&bare_lookup, &untouched, Os::MacOs), PORT).is_err());
    assert_eq!(untouched.runs(), Vec::<String>::new());
}

#[test]
fn the_look_at_port_443_is_one_status_call_with_the_limit_of_every_look_and_changes_nothing() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    // A funnel setup turned on is recorded; what is served now is something else. Asking
    // whether 443 is taken forgets nothing (`tailscale_on` would forget that record).
    let data = scratch.dirs().data;
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("setup-made"), "funnel\t443\t/\n").unwrap();
    let before = support::tree(scratch.root());
    let status = funnel_to("http://127.0.0.1:3000");
    let fake = Fake::new(|_, _| Ok(said(&status)));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    assert_eq!(port_443_taken(&scratch.place(&lookup, &fake, Os::MacOs), PORT), Ok(true));
    assert_eq!(fake.runs(), ["tailscale funnel status --json"]);
    assert_eq!(support::tree(scratch.root()), before, "no file was written, changed or made");
    let calls = fake.calls.borrow();
    assert_eq!(calls[0].limit, std::time::Duration::from_secs(30));
}

// ---------------------------------------------------------------------------
// A port 443 that others use: the hand-made set of three lines under `/tenawa`.
//
// The person made these three lines by hand on 2026-11-21 (each forwards to
// tenawa's port with the path repeated at the end of the target). Setup knows
// them as one unit, uses them when all three are there, and otherwise only
// reads the status and shows the lines that are missing. It never runs
// anything but the status question; the fake panics on any other command.

const PLACE: &str = "/tenawa";
const PROTECTED: &str = "/.well-known/oauth-protected-resource/tenawa";
const AUTHORIZATION: &str = "/.well-known/oauth-authorization-server/tenawa";
const SET: [&str; 3] = [PLACE, PROTECTED, AUTHORIZATION];

/// `tailscale funnel status --json` on a port 443 that serves the person's own site
/// under `/`, plus `lines` as (path, target) handlers. `funnel` is what `AllowFunnel`
/// says for the host; `https` whether 443 is served as HTTPS.
fn shared_status(lines: &[(&str, String)], funnel: bool, https: bool) -> String {
    let mut handlers = serde_json::json!({ "/": { "Proxy": "http://127.0.0.1:3000" } });
    for (path, target) in lines {
        handlers[*path] = serde_json::json!({ "Proxy": target });
    }
    serde_json::json!({
        "TCP": { "443": { "HTTPS": https } },
        "Web": { "box.tail1234.ts.net:443": { "Handlers": handlers } },
        "AllowFunnel": { "box.tail1234.ts.net:443": funnel },
    })
    .to_string()
}

/// A line of the set whose target repeats its path, as made by hand.
fn repeated(path: &str) -> (&str, String) {
    (path, format!("http://127.0.0.1:8362{path}"))
}

/// The command that adds the line for `path`, in the form that worked by hand once.
fn add_command(path: &str) -> String {
    format!("tailscale funnel --bg --set-path {path} http://127.0.0.1:8362{path}")
}

/// A fake `tailscale` that says `status` and panics on anything else.
fn says_only(status: &str) -> Fake<'_> {
    Fake::new(move |line, _| match line {
        "tailscale funnel status --json" => Ok(said(status)),
        other => panic!("only the status may be asked, but `{other}` was run"),
    })
}

#[test]
fn the_three_hand_made_lines_are_used_as_they_are_and_the_address_is_the_place_only() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    // The guide's two lines sort before `/tenawa` in what Tailscale says; the address must still
    // be the place's, and `localhost` in a target counts as `127.0.0.1` does.
    for host in ["127.0.0.1", "localhost"] {
        let lines: Vec<_> = SET.iter().map(|path| (*path, format!("http://{host}:8362{path}"))).collect();
        let status = shared_status(&lines, true, true);
        let fake = says_only(&status);
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        let made = tailscale_on(&place, PORT).unwrap();
        assert_eq!(made.address, "https://box.tail1234.ts.net/tenawa", "{host}");
        assert_eq!(
            (made.made_by, made.turned_on, made.setups, made.hand_made_set),
            (AddressSource::Tailscale, false, false, true),
            "{host}"
        );
        // Not setup's: nothing is recorded, and no command but the status was asked.
        assert_eq!(fake.runs(), ["tailscale funnel status --json"], "{host}");
        assert!(recorded(&place).is_empty(), "{host}");
        assert!(!scratch.dirs().data.join("setup-made").exists(), "{host}");
    }
}

#[test]
fn the_hand_made_lines_stay_on_when_the_address_is_turned_off_or_setup_is_removed() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let lines: Vec<_> = SET.iter().map(|path| repeated(path)).collect();
    let status = shared_status(&lines, true, true);
    let fake = says_only(&status);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let made = tailscale_on(&place, PORT).unwrap();
    fake.clear();
    // `--address none` and `uninstall` both turn the address off by these calls: no command at
    // all reaches Tailscale (not even the status).
    let turned = turn_off(&place, &made.as_setting(), PORT);
    assert!(matches!(turned, TurnedOff::NotSetups { .. }), "{turned:?}");
    assert_eq!(turn_off_recorded(&place, AddressSource::Tailscale, PORT), TurnedOff::NothingOfOurs);
    assert_eq!(fake.runs(), Vec::<String>::new());
    // How the person turns them off is all three lines, with the port of the address.
    assert_eq!(
        hand_made_off_by_hand(&made.address),
        [
            "tailscale funnel --https=443 --set-path=/tenawa off",
            "tailscale funnel --https=443 --set-path=/.well-known/oauth-protected-resource/tenawa off",
            "tailscale funnel --https=443 --set-path=/.well-known/oauth-authorization-server/tenawa off",
        ]
    );
    assert_eq!(
        hand_made_off_by_hand("https://box.tail1234.ts.net:8443/tenawa")[0],
        "tailscale funnel --https=8443 --set-path=/tenawa off"
    );
    // That the lines behind the address are the set is read from the status, once.
    assert!(behind_hand_made_set(&place, &made.as_setting(), PORT));
    assert_eq!(fake.runs(), ["tailscale funnel status --json"]);
}

#[test]
fn one_or_two_of_the_three_lines_are_no_set_so_no_address_and_the_missing_lines_are_shown() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    // Every one and every pair of the three.
    let mut kept: Vec<Vec<&str>> = SET.iter().map(|path| vec![*path]).collect();
    kept.extend([vec![PLACE, PROTECTED], vec![PLACE, AUTHORIZATION], vec![PROTECTED, AUTHORIZATION]]);
    for present in kept {
        let lines: Vec<_> = present.iter().map(|path| repeated(path)).collect();
        let status = shared_status(&lines, true, true);
        let fake = says_only(&status);
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        // The step ends as it ends for a busy 443, the same failure; 443 still counts as taken.
        assert_eq!(tailscale_on(&place, PORT), Err(NoAddress::TailscaleBusy), "{present:?}");
        assert_eq!(port_443_taken(&place, PORT), Ok(true), "{present:?}");
        // Exactly the lines that are missing are shown, filled in with this computer's port.
        let missing: Vec<String> =
            SET.iter().filter(|path| !present.contains(path)).map(|path| add_command(path)).collect();
        assert_eq!(
            shared_443(&place, PORT),
            Ok(Shared443::Lines {
                host: "box.tail1234.ts.net".to_string(),
                present: present.iter().map(|path| path.to_string()).collect(),
                commands: missing,
            }),
            "{present:?}"
        );
        // Three questions, all of them the status.
        assert_eq!(fake.runs(), vec!["tailscale funnel status --json"; 3], "{present:?}");
    }
}

#[test]
fn with_none_of_the_lines_and_443_open_to_the_internet_the_three_commands_are_shown_with_this_port() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let status = shared_status(&[], true, true);
    let fake = says_only(&status);
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    assert_eq!(tailscale_on(&place, PORT), Err(NoAddress::TailscaleBusy));
    assert_eq!(
        shared_443(&place, PORT),
        Ok(Shared443::Lines {
            host: "box.tail1234.ts.net".to_string(),
            present: Vec::new(),
            commands: vec![
                "tailscale funnel --bg --set-path /tenawa http://127.0.0.1:8362/tenawa".to_string(),
                "tailscale funnel --bg --set-path /.well-known/oauth-protected-resource/tenawa http://127.0.0.1:8362/.well-known/oauth-protected-resource/tenawa".to_string(),
                "tailscale funnel --bg --set-path /.well-known/oauth-authorization-server/tenawa http://127.0.0.1:8362/.well-known/oauth-authorization-server/tenawa".to_string(),
            ],
        })
    );
    // The port is this computer's, not a fixed one.
    assert!(matches!(
        shared_443(&place, 9100),
        Ok(Shared443::Lines { commands, .. }) if commands.iter().all(|command| command.contains(":9100/"))
    ));
    assert!(fake.runs().iter().all(|run| run == "tailscale funnel status --json"));
}

#[test]
fn lines_are_shown_only_where_443_is_already_open_to_the_internet() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let asked = |status: &str| {
        let fake = says_only(status);
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        let shared = shared_443(&place, PORT);
        assert_eq!(fake.runs(), ["tailscale funnel status --json"], "{status}");
        shared
    };
    // Used inside the tailnet only: a line would open everything on 443 to the internet.
    assert_eq!(
        asked(&shared_status(&[], false, true)),
        Ok(Shared443::Withheld(Withheld::NotPublic { host: "box.tail1234.ts.net".to_string() }))
    );
    // Not HTTPS (a plain TCP forward, say).
    assert_eq!(asked(&shared_status(&[], true, false)), Ok(Shared443::Withheld(Withheld::NotHttps)));
    // Two hosts on 443: which one is meant is not known, so the host cannot be taken from the status.
    let two = serde_json::json!({
        "TCP": { "443": { "HTTPS": true } },
        "Web": {
            "box.tail1234.ts.net:443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:3000" } } },
            "other.tail1234.ts.net:443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:3001" } } },
        },
        "AllowFunnel": { "box.tail1234.ts.net:443": true, "other.tail1234.ts.net:443": true },
    })
    .to_string();
    assert_eq!(asked(&two), Ok(Shared443::Withheld(Withheld::SeveralHosts(2))));
    // A path of the set that serves something else already: the line would replace it.
    let taken = shared_status(&[(PROTECTED, "http://127.0.0.1:3000".to_string())], true, true);
    assert_eq!(
        asked(&taken),
        Ok(Shared443::Withheld(Withheld::Taken {
            host: "box.tail1234.ts.net".to_string(),
            paths: vec![PROTECTED.to_string()],
        }))
    );
    // Nothing served on 443, or tenawa's own lines there: nothing to add.
    assert_eq!(asked("{}\n"), Ok(Shared443::NothingToAdd));
    let lines: Vec<_> = SET.iter().map(|path| repeated(path)).collect();
    assert_eq!(asked(&shared_status(&lines, true, true)), Ok(Shared443::NothingToAdd));
}

#[test]
fn a_line_to_the_bare_port_is_used_as_before_whatever_else_is_there() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    // The single `/tenawa` line with the bare port as its target is `funnels_of_ours`, as before,
    // alone or with the guide's two lines: the mixed set is decided by the plain line, so the set
    // rule does not apply to it.
    let plain = (PLACE, "http://127.0.0.1:8362".to_string());
    for others in [Vec::new(), vec![repeated(PROTECTED), repeated(AUTHORIZATION)]] {
        let mut lines = vec![plain.clone()];
        lines.extend(others);
        let status = shared_status(&lines, true, true);
        let fake = says_only(&status);
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        let made = tailscale_on(&place, PORT).unwrap();
        assert_eq!(
            (made.address.as_str(), made.turned_on, made.setups, made.hand_made_set),
            ("https://box.tail1234.ts.net/tenawa", false, false, false),
            "{lines:?}"
        );
        // Its way off is the one command of the address, and it is no hand-made set.
        assert_eq!(
            turn_off(&place, &made.as_setting(), PORT),
            TurnedOff::NotSetups { how: "tailscale funnel --https=443 --set-path=/tenawa off".to_string() }
        );
        assert!(!behind_hand_made_set(&place, &made.as_setting(), PORT));
        assert_eq!(shared_443(&place, PORT), Ok(Shared443::NothingToAdd));
    }
}

#[test]
fn a_root_line_with_a_trailing_slash_is_not_the_root_funnel_and_not_part_of_the_set() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    // `/` forwarding to `http://127.0.0.1:8362/` repeats its path, but only the three paths of
    // the set count: it is not the person's tenawa funnel, as before, and none of the set is there.
    let mut status: serde_json::Value = serde_json::from_str(&shared_status(&[], true, true)).unwrap();
    status["Web"]["box.tail1234.ts.net:443"]["Handlers"]["/"]["Proxy"] = "http://127.0.0.1:8362/".into();
    let status = status.to_string();
    let fake = says_only(&status);
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    assert_eq!(tailscale_on(&place, PORT), Err(NoAddress::TailscaleBusy));
    assert_eq!(port_443_taken(&place, PORT), Ok(true));
    assert!(matches!(
        shared_443(&place, PORT),
        Ok(Shared443::Lines { present, commands, .. }) if present.is_empty() && commands.len() == 3
    ));
}

#[test]
fn a_set_of_a_funnel_that_is_not_switched_on_is_no_outside_address() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    // All three lines, served inside the tailnet only: no outside address (as for any line).
    let lines: Vec<_> = SET.iter().map(|path| repeated(path)).collect();
    let status = shared_status(&lines, false, true);
    let fake = says_only(&status);
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    assert_eq!(tailscale_on(&place, PORT), Err(NoAddress::TailscaleBusy));
    assert_eq!(port_443_taken(&place, PORT), Ok(true));
}

#[test]
fn the_look_before_the_address_question_does_not_find_a_complete_set_busy() {
    // (That one or two of the three still leave 443 taken is asserted with the lines that are
    // missing, above.)
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let all: Vec<_> = SET.iter().map(|path| repeated(path)).collect();
    let (taken, runs) = looked_at_443(&scratch, &shared_status(&all, true, true), PORT);
    assert_eq!((taken, runs), (Ok(false), vec!["tailscale funnel status --json".to_string()]));
}

#[test]
fn no_lines_are_shown_for_a_443_without_one_usable_host_name() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let handlers = serde_json::json!({ "/": { "Proxy": "http://127.0.0.1:3000" } });
    // 443 is served as HTTPS and Funnel is on, but whichever name stands under `Web`, it is no host
    // name that the lines could be for.
    let status_of = |names: &[&str]| {
        let web: serde_json::Map<String, serde_json::Value> = names
            .iter()
            .map(|name| (name.to_string(), serde_json::json!({ "Handlers": handlers })))
            .collect();
        let allowed: serde_json::Map<String, serde_json::Value> =
            names.iter().map(|name| (name.to_string(), serde_json::json!(true))).collect();
        serde_json::json!({ "TCP": { "443": { "HTTPS": true } }, "Web": web, "AllowFunnel": allowed })
            .to_string()
    };
    for (names, why) in [
        // Nothing under `Web` ends in `:443` (only another port is there): no host to take.
        (&["box.tail1234.ts.net:8443"][..], "no `:443` name"),
        // The one name on 443 is no host name: it must never be shown, nor put in an address.
        (&["bad host/x:443"][..], "a name that is no host name"),
    ] {
        let status = status_of(names);
        let fake = says_only(&status);
        let place = scratch.place(&lookup, &fake, Os::MacOs);
        assert_eq!(shared_443(&place, PORT), Ok(Shared443::Withheld(Withheld::NoHost)), "{why}");
        assert_eq!(fake.runs(), ["tailscale funnel status --json"], "{why}");
    }
}

#[test]
fn the_set_is_asked_for_only_by_the_address_it_gives() {
    let scratch = Scratch::new();
    scratch.stand_in("tailscale");
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let lines: Vec<_> = SET.iter().map(|path| repeated(path)).collect();
    let status = shared_status(&lines, true, true);
    let fake = says_only(&status);
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    let at = |address: &str, made_by| outside(address, made_by);
    // The address of the set; the same host without the path, and another host; and an address that
    // is not a Tailscale one is not even asked about.
    assert!(behind_hand_made_set(
        &place,
        &at("https://box.tail1234.ts.net/tenawa", AddressSource::Tailscale),
        PORT
    ));
    for address in ["https://box.tail1234.ts.net", "https://other.tail1234.ts.net/tenawa"] {
        assert!(!behind_hand_made_set(&place, &at(address, AddressSource::Tailscale), PORT), "{address}");
    }
    fake.clear();
    assert!(!behind_hand_made_set(
        &place,
        &at("https://box.tail1234.ts.net/tenawa", AddressSource::Manual),
        PORT
    ));
    assert_eq!(fake.runs(), Vec::<String>::new());
}

#[test]
fn how_a_funnel_is_turned_off_by_hand_names_no_query_or_fragment_of_the_address() {
    // A hand-edited settings file can hold an address with a user part, a query and a fragment
    // (they can carry a secret; the words are fake). A funnel's path has neither.
    let scratch = Scratch::new();
    let fake = Fake::new(|line, _| panic!("unexpected: {line}"));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let place = scratch.place(&lookup, &fake, Os::MacOs);
    for address in [
        "https://user:fake-pass-word@box.tail1234.ts.net/tenawa?key=fake-key-word",
        "https://box.tail1234.ts.net/tenawa#fake-key-word",
        "https://box.tail1234.ts.net/tenawa?a=b#c",
    ] {
        let commands = off_by_hand(&place, &outside(address, AddressSource::Tailscale));
        assert_eq!(commands, ["tailscale funnel --https=443 --set-path=/tenawa off"], "{address}");
    }
    assert_eq!(
        off_by_hand(&place, &outside("https://box.tail1234.ts.net:8443?fake=1", AddressSource::Tailscale)),
        ["tailscale funnel --https=8443 --set-path=/ off"]
    );
}
