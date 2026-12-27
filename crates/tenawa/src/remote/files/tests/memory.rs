//! Tests of the memory of the links: what a link is and when, how many may be alive, and
//! what is kept of an upload that is over.

use super::*;

// ---- the memory: what a link is, and when ----

#[test]
fn a_link_shows_a_page_until_its_time_is_over_and_is_taken_once() {
    let links = FileLinks::new();
    let ends_at = make_one(&links, "f", "c1", at(0)).unwrap();
    assert_eq!(ends_at, at(life()));

    // For a page: up to the moment it ends, and as often as asked.
    for _ in 0..2 {
        let found = links.peek("f", at(life() - 1)).unwrap();
        assert_eq!((found.session.as_str(), found.kind), ("t1", download(1)));
        assert_eq!(found.made_at, at(0));
    }
    assert_eq!(links.peek("f", at(life())), None, "at the moment it ends it is over");
    assert_eq!(links.peek("other", at(0)), None);

    // A link whose time is over is not taken.
    assert!(links.claim("f", at(life()), Direction::Download).is_none());
    // A waiting link is taken once.
    assert!(links.claim("f", at(life() - 1), Direction::Download).is_some());
    assert_eq!(links.state_of_form("f"), Some(State::Claimed));
    assert!(links.claim("f", at(life() - 1), Direction::Download).is_none(), "taken once");
}

#[test]
fn of_two_claims_at_the_same_moment_the_second_waits_and_finds_the_link_taken() {
    // The first claim is held between its look and its change (by a hook
    // that only a test has) while a second one is started: the second
    // must not get in until the first is done.
    let links = FileLinks::new();
    make_one(&links, "f", "c1", at(0)).unwrap();
    let second: Rc<RefCell<Option<std::thread::JoinHandle<Option<Found>>>>> = Rc::default();
    let got_in: Rc<Cell<bool>> = Rc::default();
    let (for_second, second_in_hook, got_in_hook) = (links.clone(), second.clone(), got_in.clone());
    BETWEEN_THE_LOOK_AND_THE_CHANGE.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            let started = std::thread::spawn(move || for_second.claim("f", at(1), Direction::Download));
            // Bounded: a second claim that is let in answers within a few
            // of these; one that waits for the lock does not.
            for _ in 0..200 {
                if started.is_finished() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            got_in_hook.set(started.is_finished());
            *second_in_hook.borrow_mut() = Some(started);
        }));
    });
    assert!(links.claim("f", at(1), Direction::Download).is_some(), "the first one takes it");
    let started = second.borrow_mut().take().expect("the hook ran inside the first claim");
    assert!(!got_in.get(), "the second claim was let in between the look and the change of the first");
    assert!(started.join().unwrap().is_none(), "and when it was let in it found the link taken");
}

#[test]
fn the_end_of_a_transfer_marks_a_link_that_is_in_use_and_no_other() {
    let links = FileLinks::new();
    fill(&links, 3, at(0));
    // A link nobody took is left as it is by an end that is told.
    links.finish("f0", End::Whole, at(2));
    links.finish("f0", End::Failed, at(2));
    assert_eq!(links.state_of_form("f0"), Some(State::Waiting));
    assert!(links.peek("f0", at(1)).is_some());

    for form in ["f1", "f2"] {
        assert!(links.claim(form, at(1), Direction::Download).is_some());
    }
    links.finish("f1", End::Whole, at(2));
    links.finish("f2", End::Failed, at(2));
    assert_eq!(links.state_of_form("f1"), Some(State::Done));
    assert_eq!(links.state_of_form("f2"), Some(State::Failed));
    // What is over is not used again, whatever is told afterwards.
    links.finish("f1", End::Failed, at(3));
    links.finish("f2", End::Whole, at(3));
    assert_eq!(links.state_of_form("f1"), Some(State::Done));
    assert_eq!(links.state_of_form("f2"), Some(State::Failed));
}

#[test]
fn links_that_are_over_make_room_for_new_ones_and_links_in_use_do_not() {
    // What counts as alive. (How many may be alive is the bound, and the
    // test of the seventeenth link stands on it.)
    let links = FileLinks::new();
    fill(&links, 4, at(0));
    assert_eq!(links.alive(at(1)), 4);
    assert_eq!(links.alive(at(life())), 0, "waiting links whose time is over do not count");
    assert!(links.claim("f0", at(1), Direction::Download).is_some());
    assert!(links.claim("f1", at(1), Direction::Download).is_some());
    // Links that are done, or failed, do not count.
    links.finish("f0", End::Whole, at(2));
    links.finish("f1", End::Failed, at(2));
    assert_eq!(links.alive(at(2)), 2, "the two that still wait");
    assert_eq!(links.alive(at(life() + 100)), 0);
    // A new link finds room where the old ones are over.
    assert!(make_one(&links, "later", "c1", at(life())).is_ok());
}

#[test]
fn links_in_use_count_toward_the_sixteen_when_a_link_is_made() {
    let links = FileLinks::new();
    fill(&links, MAX_FILE_LINKS, at(0));
    for number in 0..MAX_FILE_LINKS {
        assert!(links.claim(&format!("f{number}"), at(1), Direction::Download).is_some());
    }
    // All of them are being used, and each holds a place.
    assert!(make_one(&links, "one-too-many", "c1", at(2)).is_err());
    // Also when their own time is over while they are still being used (a
    // transfer may outlive the ten minutes of its link).
    let after = at(life() + 100);
    assert_eq!(links.alive(after), MAX_FILE_LINKS);
    assert!(make_one(&links, "still-too-many", "c1", after).is_err());
}

#[test]
fn the_links_of_a_connection_that_is_gone_are_gone_with_it() {
    let links = FileLinks::new();
    make_one(&links, "mine", "c1", at(0)).unwrap();
    make_one(&links, "also mine", "c1", at(0)).unwrap();
    make_one(&links, "theirs", "c2", at(0)).unwrap();
    assert!(links.claim("also mine", at(1), Direction::Download).is_some(), "even one that is in use");
    links.connection_gone("c1");
    assert_eq!(links.kept(), 1);
    assert!(links.peek("theirs", at(1)).is_some());
    assert!(
        links.peek("mine", at(1)).is_none() && links.claim("also mine", at(1), Direction::Download).is_none()
    );
}

// ---- the memory of uploads ----

fn make_up(
    links: &FileLinks,
    form: &str,
    request: &str,
    maker: &str,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, Full> {
    links.make_upload(
        form.to_string(),
        request.to_string(),
        maker,
        "t1",
        PathBuf::from("/nowhere/tenawa-received"),
        now,
    )
}

#[test]
fn an_upload_link_counts_toward_the_same_sixteen_and_lives_the_same_ten_minutes() {
    let links = FileLinks::new();
    for number in 0..MAX_FILE_LINKS / 2 {
        make_one(&links, &format!("d{number}"), "c1", at(0)).unwrap();
    }
    for number in 0..MAX_FILE_LINKS / 2 - 1 {
        assert_eq!(
            make_up(&links, &format!("u{number}"), &format!("r{number}"), "c1", at(0)),
            Ok(at(life()))
        );
    }
    // The sixteenth is the last, whichever way it goes; the next is turned away.
    assert!(make_up(&links, "last", "rl", "c1", at(0)).is_ok());
    let refused = make_up(&links, "one-too-many", "rm", "c1", at(1)).unwrap_err();
    assert_eq!(refused.retry_after_s, u64::try_from(life() - 1).unwrap());
    assert!(make_one(&links, "also-too-many", "c1", at(1)).is_err());
}

#[test]
fn a_claim_takes_a_link_only_in_its_own_direction_and_leaves_the_other_as_it_is() {
    let links = FileLinks::new();
    make_one(&links, "down", "c1", at(0)).unwrap();
    make_up(&links, "up", "r1", "c1", at(0)).unwrap();
    // A press on an upload link and a put on a download link find nothing.
    assert!(links.claim("up", at(1), Direction::Download).is_none());
    assert!(links.claim("down", at(1), Direction::Upload).is_none());
    assert_eq!(links.state_of_form("up"), Some(State::Waiting));
    assert_eq!(links.state_of_form("down"), Some(State::Waiting));
    // Each in its own direction, once.
    assert!(links.claim("up", at(1), Direction::Upload).is_some());
    assert!(links.claim("up", at(1), Direction::Upload).is_none());
    assert!(links.claim("down", at(1), Direction::Download).is_some());
}

#[test]
fn the_record_of_an_upload_is_kept_ten_minutes_after_its_end_and_then_forgotten() {
    let links = FileLinks::new();
    make_up(&links, "done", "r-done", "c1", at(0)).unwrap();
    assert!(links.claim("done", at(1), Direction::Upload).is_some());
    links.finish("done", End::Received(received("20260301-100000-a.txt")), at(100));
    // Unused: its time runs out at 600 s.
    make_up(&links, "unused", "r-unused", "c1", at(0)).unwrap();

    // For the result of the upload.
    let ask = |request: &str, now: i64| links.status(request, "c1", at(now)).map(|status| status.state);
    links.sweep(at(life() - 1));
    assert_eq!((ask("r-done", life() - 1), ask("r-unused", life() - 1)), (Some("received"), Some("waiting")));
    links.sweep(at(life() + 1));
    assert_eq!(ask("r-unused", life() + 1), Some("expired"));
    // 600 s after the end of the transfer (at 100), and 600 s after the end of the time (at 600).
    links.sweep(at(100 + RESULT_KEPT_S - 1));
    assert_eq!(ask("r-done", 100 + RESULT_KEPT_S - 1), Some("received"), "kept until its time after its end");
    links.sweep(at(100 + RESULT_KEPT_S));
    assert_eq!(ask("r-done", 100 + RESULT_KEPT_S), None, "forgotten that long after the end of its transfer");
    assert_eq!(
        ask("r-unused", life() + RESULT_KEPT_S - 1),
        Some("expired"),
        "kept until that long after its time"
    );
    links.sweep(at(life() + RESULT_KEPT_S));
    assert_eq!(
        ask("r-unused", life() + RESULT_KEPT_S),
        None,
        "forgotten that long after the end of its time"
    );
    assert_eq!(links.kept(), 0);
}

#[test]
fn records_kept_only_for_their_result_do_not_count_toward_the_sixteen() {
    let links = FileLinks::new();
    for number in 0..MAX_FILE_LINKS {
        let form = format!("u{number}");
        make_up(&links, &form, &format!("r{number}"), "c1", at(0)).unwrap();
        assert!(links.claim(&form, at(1), Direction::Upload).is_some());
        links.finish(&form, End::Received(received("a")), at(2));
    }
    // Sixteen results are kept, and sixteen more links may be made.
    assert_eq!((links.kept(), links.alive(at(3))), (MAX_FILE_LINKS, 0));
    for number in 0..MAX_FILE_LINKS {
        assert!(make_up(&links, &format!("v{number}"), &format!("s{number}"), "c1", at(3)).is_ok());
    }
    assert_eq!(links.kept(), 2 * MAX_FILE_LINKS);
}

#[test]
fn at_most_sixty_four_records_are_kept_only_for_their_result_and_the_oldest_go_first() {
    let links = FileLinks::new();
    // 65 uploads, each over one second after the last.
    for number in 0..=MAX_RESULTS {
        let (form, moment) = (format!("u{number}"), i64::try_from(number).unwrap());
        make_up(&links, &form, &format!("r{number}"), "c1", at(moment)).unwrap();
        assert!(links.claim(&form, at(moment), Direction::Upload).is_some());
        links.finish(&form, End::Received(received("a")), at(moment));
    }
    assert_eq!(links.kept(), MAX_RESULTS, "the sixty-fifth pushed the oldest out");
    let now = at(i64::try_from(MAX_RESULTS).unwrap());
    // The links that are alive are not results: they stay, and are not counted.
    for number in 0..MAX_FILE_LINKS {
        make_up(&links, &format!("w{number}"), &format!("q{number}"), "c1", now).unwrap();
    }
    assert_eq!(links.kept(), MAX_RESULTS + MAX_FILE_LINKS);
    assert!(links.status("r1", "c1", now).is_some(), "making links forgot no result that fits");
}

/// The links of a memory in which 64 uploads were received first (made at
/// the seconds 1 to 64, each ended at the very end of its own time: the
/// seconds 601 to 664) and 8 uploads were made after them, at the second 0,
/// and run out unused at 600: the order in the memory is not the order of
/// age (the 8 later in it are the oldest). At 600, 72 records are kept only
/// for their result.
fn more_results_than_may_be_kept() -> FileLinks {
    let links = FileLinks::new();
    for number in 0..MAX_RESULTS {
        let (form, moment) = (format!("f{number}"), i64::try_from(number).unwrap() + 1);
        make_up(&links, &form, &format!("r{number}"), "c1", at(moment)).unwrap();
        assert!(links.claim(&form, at(moment), Direction::Upload).is_some());
        links.finish(&form, End::Received(received("a")), at(moment + life()));
    }
    for number in 0..8 {
        make_up(&links, &format!("unused{number}"), &format!("u{number}"), "c1", at(0)).unwrap();
    }
    assert_eq!(
        links.kept(),
        8 + MAX_RESULTS,
        "the 64 received ones are results, the 8 are alive until their time"
    );
    links
}

#[test]
fn results_that_come_from_time_are_trimmed_at_the_sweep() {
    let links = more_results_than_may_be_kept();
    // At the very moment the time of the unused ones is over.
    let now = at(life());
    links.sweep(now);
    assert_eq!(links.kept(), MAX_RESULTS, "the sweep forgot the oldest 8");
    // The oldest are the 8 unused ones, which ran out at 600 and are the last in the memory.
    assert!(links.status("u0", "c1", now).is_none() && links.status("u7", "c1", now).is_none());
    assert!(links.status("r0", "c1", now).is_some() && links.status("r63", "c1", now).is_some());
}

#[test]
fn results_that_come_from_time_are_trimmed_when_a_link_is_made() {
    let links = more_results_than_may_be_kept();
    // A second after the time of the unused ones is over.
    let now = at(life() + 1);
    make_up(&links, "new", "r-new", "c1", now).unwrap();
    assert_eq!(links.kept(), MAX_RESULTS + 1, "the results are at their bound, and the new link is alive");
    assert!(links.status("r-new", "c1", now).is_some());
}

#[test]
fn the_records_of_downloads_are_no_results_and_are_never_trimmed() {
    let links = FileLinks::new();
    for number in 0..=MAX_RESULTS {
        let form = format!("d{number}");
        make_one(&links, &form, "c1", at(0)).unwrap();
        assert!(links.claim(&form, at(1), Direction::Download).is_some());
        links.finish(&form, End::Whole, at(1));
    }
    assert_eq!(links.kept(), MAX_RESULTS + 1, "all of them stay until their time");
}

#[test]
fn a_request_is_the_key_of_what_is_told_and_a_ticket_is_not_one() {
    let links = FileLinks::new();
    make_up(&links, "mine", "r-mine", "c1", at(0)).unwrap();
    assert_eq!(links.status("r-mine", "c1", at(1)).map(|status| status.state), Some("waiting"));
    assert!(links.status("nothing", "c1", at(1)).is_none(), "no such request");
    // A download link has no request: its ticket is not one.
    make_one(&links, "down", "c1", at(0)).unwrap();
    assert!(links.status("down", "c1", at(1)).is_none());
}

#[test]
fn the_states_of_an_upload_are_told_as_they_are() {
    let links = FileLinks::new();
    for number in 0..3 {
        make_up(&links, &format!("u{number}"), &format!("r{number}"), "c1", at(0)).unwrap();
    }
    let state = |number: i32| links.status(&format!("r{number}"), "c1", at(5)).map(|status| status.state);
    assert_eq!((state(0), state(1), state(2)), (Some("waiting"), Some("waiting"), Some("waiting")));
    for form in ["u0", "u1", "u2"] {
        assert!(links.claim(form, at(1), Direction::Upload).is_some());
    }
    assert_eq!(state(0), Some("receiving"));
    links.finish("u1", End::Received(received("20260301-100000-x.bin")), at(2));
    links.finish("u2", End::Failed, at(2));
    assert_eq!((state(1), state(2)), (Some("received"), Some("failed")));
    // Only what was received tells where it is.
    assert!(links.status("r2", "c1", at(5)).unwrap().received.is_none());
    assert!(links.status("r0", "c1", at(5)).unwrap().received.is_none());
    // A link whose time ran out unused: at the very moment it ends, and after it.
    make_up(&links, "late", "r-late", "c1", at(0)).unwrap();
    let late = |now: i64| links.status("r-late", "c1", at(now)).map(|status| status.state);
    assert_eq!(
        (late(life() - 1), late(life()), late(life() + 1)),
        (Some("waiting"), Some("expired"), Some("expired"))
    );
}

#[test]
fn the_upload_links_of_a_connection_that_is_gone_and_what_became_of_them_are_gone_with_it() {
    let links = FileLinks::new();
    make_up(&links, "mine", "r-mine", "c1", at(0)).unwrap();
    make_up(&links, "ended", "r-ended", "c1", at(0)).unwrap();
    assert!(links.claim("ended", at(1), Direction::Upload).is_some());
    links.finish("ended", End::Received(received("a")), at(2));
    make_up(&links, "theirs", "r-theirs", "c2", at(0)).unwrap();
    links.connection_gone("c1");
    assert!(links.status("r-mine", "c1", at(3)).is_none() && links.status("r-ended", "c1", at(3)).is_none());
    assert!(links.status("r-theirs", "c2", at(3)).is_some());
}
