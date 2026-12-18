#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! File links of a session on a computer that joined the main one, with the
//! real program: two services in two isolated engine spaces, joined through
//! the test-only encrypted front, and a `full` connection of the main
//! computer that asks for a one-time address of a file below the folder a
//! session of the joined computer was started in. A browser (this test) then
//! opens the address and presses its button.
//!
//! The session is started in a folder of the joined computer's scratch home;
//! the files are made there, and what is uploaded into the session is looked
//! for there. The browser talks to the entrance of the main
//! computer and names the front's address in `Host` and `Origin`, as a tunnel
//! in front of the service would.
//!
//! What this does not reach: the front does not record what passes through it
//! (so what crossed the line is looked for in what both computers wrote down:
//! their folders, their logs and their call records, and not in the bytes of
//! the line itself; the unit tests of `remote::files` look through every
//! message and the request of every stream), a tunnel of a real outside
//! address (its limits on the size and the time of a request are not known),
//! and a browser. These tests need `openssl`: without it they skip and say so.

mod common;
mod fleet;
mod remote_support;

use common::{cli, engine, program};
use fleet::{Fleet, LINE_PATIENCE, MEMBER, can_run, in_time};
use remote_support::{Answer, Http, Mcp, assert_nowhere, entrance, files_under, tenawa_folders};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Instant;
use tenawa_engine::EngineExt;

/// The bytes of the files of the tests: not one repeated byte.
fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|index| u8::try_from(index * 31 % 251).unwrap()).collect()
}

/// An address that no link has.
const NOBODYS: &str = "/file?ticket=00000000000000000000000000000000";

/// Two joined computers, a session on the joined one, and a `full` connection of
/// the main one.
struct Far {
    fleet: Fleet,
    /// What a browser is: the entrance of the main computer, named by the front's address.
    browser: Http,
    /// The folder the session of the joined computer was started in (on its scratch home).
    work: PathBuf,
    /// The address of the session on the joined computer.
    address: String,
    /// A `full` connection of the main computer.
    app: Mcp,
    /// The folder of a session of the main computer itself, which the refused upload must not touch.
    own_work: PathBuf,
}

/// The fleet joined, with a session of the joined computer started in `work`, which
/// holds `out/chart.png` (120 KiB) and `out/big.bin` (5 MiB); `None` where `openssl` is not there.
async fn far(test: &str) -> Option<Far> {
    if !can_run(test) {
        return None;
    }
    let fleet = Fleet::new("");
    fleet.join();
    let work = fleet.member.home().join("work");
    std::fs::create_dir_all(work.join("out")).unwrap();
    std::fs::write(work.join("out/chart.png"), pattern(120 * 1024)).unwrap();
    std::fs::write(work.join("out/big.bin"), pattern(5 * 1024 * 1024)).unwrap();
    let mut request = program(&fleet.member, "agent", &["/bin/sh", "-c", "echo ready; exec cat"]);
    request.cwd = Some(work.display().to_string());
    let address = engine(&fleet.member).run(&request).await.unwrap().address.clone();
    let browser = Http {
        address: entrance(&fleet.main),
        host: fleet.front.address().trim_start_matches("https://").to_string(),
    };
    let app = fleet.connection("bot", "full");
    let own_work = fleet.main.home().join("own-work");
    std::fs::create_dir_all(&own_work).unwrap();
    let mut own = program(&fleet.main, "own", &["/bin/sh", "-c", "echo ready; exec cat"]);
    own.cwd = Some(own_work.display().to_string());
    engine(&fleet.main).run(&own).await.unwrap();
    Some(Far { fleet, browser, work, address, app, own_work })
}

impl Far {
    fn id(&self) -> String {
        format!("{MEMBER}/{}", self.address)
    }

    /// `file_link download` of `path` of the session: `(failed, answer)`.
    fn ask(&self, path: &str) -> (bool, Value) {
        self.app.call("file_link", json!({"action": "download", "id": self.id(), "path": path}))
    }

    /// The address of a link for `path`.
    fn link(&self, path: &str) -> String {
        let (failed, answer) = self.ask(path);
        assert!(!failed, "{answer}");
        answer["url"].as_str().unwrap().to_string()
    }

    fn get(&self, url: &str) -> Answer {
        self.browser.get(&self.browser.path_of(url))
    }

    /// The press of the button: what a browser sends from the page.
    fn press(&self, url: &str) -> Answer {
        let origin = self.fleet.front.address();
        self.browser.request("POST", &self.browser.path_of(url), &[("Origin", &origin)], b"")
    }

    /// The page of an address that opens nothing.
    fn unknown(&self) -> Answer {
        self.browser.get(NOBODYS)
    }

    /// `file_link upload` for the session: `(failed, answer)`.
    fn ask_upload(&self) -> (bool, Value) {
        self.app.call("file_link", json!({"action": "upload", "id": self.id()}))
    }

    /// An upload link: `(its address, its request, the answer)`.
    fn upload_link(&self) -> (String, String, Value) {
        let (failed, answer) = self.ask_upload();
        assert!(!failed, "{answer}");
        let (url, request) = (answer["url"].as_str().unwrap(), answer["request"].as_str().unwrap());
        (url.to_string(), request.to_string(), answer.clone())
    }

    /// `file_link status` of a request: `(failed, answer)`.
    fn status(&self, request: &str) -> (bool, Value) {
        self.app.call("file_link", json!({"action": "status", "request": request}))
    }

    /// What a browser's script sends: a `PUT` with the page's origin and the name written with
    /// `encodeURIComponent`.
    fn put(&self, url: &str, name: &str, body: &[u8]) -> Answer {
        let origin = self.fleet.front.address();
        let headers = [("Origin", origin.as_str()), ("x-file-name", name)];
        self.browser.request("PUT", &self.browser.path_of(url), &headers, body)
    }

    /// The folder the joined computer receives into: the real path of the start folder of the session.
    fn received(&self) -> PathBuf {
        std::fs::canonicalize(&self.work).unwrap().join("tenawa-received")
    }
}

/// The names in a folder, sorted (a folder that is not there has none).
fn names_in(folder: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn mode_of(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Whether anything is named `name` anywhere below `folder`.
fn has_below(folder: &std::path::Path, name: &str) -> bool {
    let mut open = vec![folder.to_path_buf()];
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            if entry.file_name() == name {
                return true;
            }
            if entry.path().is_dir() {
                open.push(entry.path());
            }
        }
    }
    false
}

fn ticket_of(url: &str) -> String {
    remote_support::query_value(url, "ticket").unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_connection_downloads_a_file_of_a_session_on_a_joined_computer_once_and_with_equal_bytes() {
    let Some(far) =
        far("a_full_connection_downloads_a_file_of_a_session_on_a_joined_computer_once_and_with_equal_bytes")
            .await
    else {
        return;
    };
    // The address, the page (name and size, nothing used up), the file, once.
    let (failed, answer) = far.ask("out/chart.png");
    assert!(!failed, "{answer}");
    let url = answer["url"].as_str().unwrap().to_string();
    let ticket = ticket_of(&url);
    assert_eq!((&answer["name"], &answer["bytes"]), (&json!("chart.png"), &json!(120 * 1024)), "{answer}");
    assert!(!url.contains("[redacted]"), "{url}");
    let page = far.get(&url);
    assert_eq!(page.status, 200, "{}", page.text());
    assert!(page.text().contains("chart.png") && page.text().contains("120.0 KiB"), "{}", page.text());
    assert_eq!(far.get(&url).status, 200, "looking uses nothing up");
    let file = far.press(&url);
    assert_eq!(file.status, 200, "{}", file.text());
    assert!(file.body == pattern(120 * 1024), "equal bytes");
    assert_eq!(file.header("content-length"), Some("122880"));
    assert!(file.header("content-disposition").unwrap().contains("chart.png"));
    let again = far.press(&url);
    let unknown = far.unknown();
    assert_eq!((again.status, &again.body), (404, &unknown.body), "{}", again.text());
    assert_eq!(far.get(&url).status, 404);

    // More than one message of the line holds (4 MiB).
    let big = far.link("out/big.bin");
    let file = far.press(&big);
    assert_eq!(file.status, 200);
    assert!(file.body == pattern(5 * 1024 * 1024), "5 MiB with equal bytes");

    // What the session of the joined computer does not have is what its computer says.
    let (failed, nothing) = far.ask("out/nothing.png");
    assert!((failed, &nothing["error"]) == (true, &json!("invalid_input")), "{nothing}");

    // A view connection may not ask. (Uploads into a session of the joined computer are the business of the
    // tests below.)
    let viewer = far.fleet.connection("viewer", "view");
    let (failed, refused) =
        viewer.call("file_link", json!({"action": "download", "id": far.id(), "path": "out/chart.png"}));
    assert!(failed && refused["error"] == "forbidden_level", "{refused}");

    // The ticket and the SHA-256 of it are nowhere on either computer: not in a log, a call record or a stored file.
    let form = tenawa::remote::secret::form_of(&ticket);
    let (first, second) = (ticket_of(&big), tenawa::remote::secret::form_of(&ticket_of(&big)));
    let secrets = [
        ("the ticket", ticket.as_str()),
        ("its form", form.as_str()),
        ("the ticket of the big file", first.as_str()),
        ("its form", second.as_str()),
    ];
    let mut folders = tenawa_folders(&far.fleet.main);
    folders.extend(tenawa_folders(&far.fleet.member));
    assert!(!files_under(&folders).is_empty());
    assert_nowhere(&secrets, &folders, &far.fleet.logs());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_hidden_on_its_own_computer_has_no_file_before_the_link_and_none_after_it() {
    let Some(far) =
        far("a_session_hidden_on_its_own_computer_has_no_file_before_the_link_and_none_after_it").await
    else {
        return;
    };
    let unknown = far.unknown();
    // Hidden before, on the joined computer: it does not exist for the connection.
    assert_eq!(cli(&far.fleet.member, &["hide", &far.address]).0, 0);
    let (failed, answer) = far.ask("out/chart.png");
    assert!(failed);
    assert_eq!(answer["error"], "not_found", "{answer}");
    assert_eq!(cli(&far.fleet.member, &["unhide", &far.address]).0, 0);

    // Hidden after: the page and the file are the page of an address that opens nothing.
    let (burnt, waiting) = (far.link("out/chart.png"), far.link("out/chart.png"));
    assert_eq!(cli(&far.fleet.member, &["hide", &far.address]).0, 0);
    let page = far.get(&burnt);
    assert_eq!((page.status, &page.body), (404, &unknown.body), "{}", page.text());
    let file = far.press(&burnt);
    assert_eq!((file.status, &file.body), (404, &unknown.body), "{}", file.text());
    // One nobody pressed is only out of sight for as long as the session is.
    assert_eq!(cli(&far.fleet.member, &["unhide", &far.address]).0, 0);
    let opened = far.press(&waiting);
    assert_eq!(opened.status, 200, "{}", opened.text());
    assert!(opened.body == pattern(120 * 1024));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn while_the_joined_computer_is_out_of_reach_its_links_open_nothing_and_wait_for_it() {
    let Some(far) =
        far("while_the_joined_computer_is_out_of_reach_its_links_open_nothing_and_wait_for_it").await
    else {
        return;
    };
    let waiting = far.link("out/chart.png");
    let unknown = far.unknown();
    // The line is cut until the main computer knows that the computer is gone.
    far.fleet.front.cut(true);
    in_time("the main computer to see the joined one gone", || far.fleet.connected(false).then_some(()));
    // Making: what the search for the session says of a computer that is not there.
    let (failed, answer) = far.ask("out/chart.png");
    assert!(failed, "{answer}");
    let code = answer["error"].as_str().unwrap().to_string();
    assert_eq!(code, "host_unavailable", "the search for the session said {answer}");
    // The page and the button are the page of an address that opens nothing, and the link waits.
    let page = far.get(&waiting);
    assert_eq!((page.status, &page.body), (404, &unknown.body), "{}", page.text());
    let file = far.press(&waiting);
    assert_eq!((file.status, &file.body), (404, &unknown.body), "{}", file.text());
    // Joined again: the same address opens, with every byte.
    far.fleet.front.cut(false);
    far.fleet.wait_joined();
    let started = Instant::now();
    let page = in_time("the page of the same address to open again", || {
        let page = far.get(&waiting);
        (page.status == 200).then_some(page)
    });
    assert!(started.elapsed() < LINE_PATIENCE);
    assert!(page.text().contains("chart.png"), "{}", page.text());
    let file = far.press(&waiting);
    assert_eq!(file.status, 200, "{}", file.text());
    assert!(file.body == pattern(120 * 1024));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_connection_uploads_a_file_into_the_folder_of_a_session_on_a_joined_computer_and_asks_what_became_of_it()
 {
    let Some(far) = far(
        "a_full_connection_uploads_a_file_into_the_folder_of_a_session_on_a_joined_computer_and_asks_what_became_of_it",
    )
    .await
    else {
        return;
    };
    let (url, request, answer) = far.upload_link();
    let ticket = ticket_of(&url);
    assert_eq!(
        answer["folder"],
        far.received().to_str().unwrap(),
        "the folder is on the joined computer: {answer}"
    );
    assert!(answer["expires_at"].is_string() && answer.as_object().unwrap().len() == 4, "{answer}");
    assert!(!far.received().exists(), "making a link made nothing there");
    // The page, as often as asked; the state is told.
    let page = far.get(&url);
    assert_eq!(page.status, 200, "{}", page.text());
    assert_eq!(far.get(&url).status, 200, "looking uses nothing up");
    assert_eq!(far.status(&request), (false, json!({"state": "waiting"})));

    // A file of three mebibytes, named as a browser names it.
    let bytes = pattern(3 * 1024 * 1024);
    let sent = far.put(&url, "%EC%82%AC%EC%A7%84%201.jpg", &bytes);
    assert_eq!(sent.status, 201, "{}", sent.text());
    let (failed, told) = far.status(&request);
    assert!(!failed, "{told}");
    assert_eq!(told["state"], "received", "{told}");
    // On the JOINED computer: a name that begins with the time, the bytes, mode 0600 in a folder 0700.
    let folder = far.received();
    let names = names_in(&folder);
    assert_eq!(names.len(), 1, "{names:?}");
    let name = &names[0];
    let (time, rest) = name.split_at(16);
    assert!(
        time.bytes().enumerate().all(|(at, byte)| if at == 8 || at == 15 {
            byte == b'-'
        } else {
            byte.is_ascii_digit()
        }),
        "{name}"
    );
    assert_eq!(rest, "사진 1.jpg", "{name}");
    let stamp = tenawa_store::chrono::NaiveDateTime::parse_from_str(&time[..15], "%Y%m%d-%H%M%S").unwrap();
    let off = (tenawa_store::chrono::Utc::now().naive_utc() - stamp).num_seconds().abs();
    assert!(off < 300, "the time is this machine's clock, now: {name} ({off} s)");
    assert!(std::fs::read(folder.join(name)).unwrap() == bytes, "equal bytes");
    assert_eq!((mode_of(&folder.join(name)), mode_of(&folder)), (0o600, 0o700));
    assert_eq!(told["name"], json!(name), "{told}");
    assert_eq!(told["bytes"], bytes.len(), "{told}");
    assert_eq!(told["path"], folder.join(name).to_str().unwrap(), "{told}");
    // Once: the second button is the page of an address that opens nothing.
    let unknown = far.unknown();
    let again = far.put(&url, "again.txt", b"again");
    assert_eq!((again.status, &again.body), (404, &unknown.body), "{}", again.text());
    assert_eq!(names_in(&folder).len(), 1, "nothing more was written");

    // A name that leads out of the folder is cleaned, and a file above the bound is refused before anything is
    // done: no piece is left there, and the same link takes a file afterwards.
    let (url2, request2, _) = far.upload_link();
    let origin = far.fleet.front.address();
    let headers = [("Origin", origin.as_str()), ("x-file-name", "a.txt"), ("Content-Length", "68157440")];
    let too_big = far.browser.request("PUT", &far.browser.path_of(&url2), &headers, b"");
    assert_eq!(too_big.status, 413, "{}", too_big.text());
    assert_eq!(names_in(&folder).len(), 1, "no piece, no file");
    assert_eq!(far.status(&request2), (false, json!({"state": "waiting"})));
    let sent = far.put(&url2, "..%2F..%2FCLAUDE.md", b"not a name");
    assert_eq!(sent.status, 201, "{}", sent.text());
    let (_, told) = far.status(&request2);
    let saved = told["name"].as_str().unwrap();
    assert!(!saved.contains('/') && saved.ends_with("CLAUDE.md"), "{told}");
    assert!(folder.join(saved).is_file() && !far.work.join("CLAUDE.md").exists());
    assert!(!far.work.parent().unwrap().join("CLAUDE.md").exists());

    // A view connection may not ask.
    let viewer = far.fleet.connection("viewer", "view");
    let (failed, refused) = viewer.call("file_link", json!({"action": "upload", "id": far.id()}));
    assert!(failed && refused["error"] == "forbidden_level", "{refused}");

    // The main computer holds no file of it: nothing named `tenawa-received` anywhere in its folders,
    // the folder of its own session included.
    assert!(
        !far.own_work.join("tenawa-received").exists(),
        "nothing was made in the folder of its own session"
    );
    assert!(
        !has_below(&far.fleet.main.home(), "tenawa-received"),
        "nothing named so on the main computer's side"
    );

    // The ticket and the SHA-256 of it are nowhere on either computer: not in a log, a call record or a stored file.
    let (form, form2) =
        (tenawa::remote::secret::form_of(&ticket), tenawa::remote::secret::form_of(&ticket_of(&url2)));
    let second = ticket_of(&url2);
    let secrets = [
        ("the ticket", ticket.as_str()),
        ("its form", form.as_str()),
        ("the second ticket", second.as_str()),
        ("its form", form2.as_str()),
        ("the request", request.as_str()),
    ];
    let mut folders = tenawa_folders(&far.fleet.main);
    folders.extend(tenawa_folders(&far.fleet.member));
    assert!(!files_under(&folders).is_empty());
    assert_nowhere(&secrets, &folders, &far.fleet.logs());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_hidden_on_its_own_computer_takes_no_upload_before_the_link_and_none_after_it() {
    let Some(far) =
        far("a_session_hidden_on_its_own_computer_takes_no_upload_before_the_link_and_none_after_it").await
    else {
        return;
    };
    let unknown = far.unknown();
    // Hidden before, on the joined computer: it does not exist for the connection.
    assert_eq!(cli(&far.fleet.member, &["hide", &far.address]).0, 0);
    let (failed, answer) = far.ask_upload();
    assert!(failed);
    assert_eq!(answer["error"], "not_found", "{answer}");
    assert_eq!(cli(&far.fleet.member, &["unhide", &far.address]).0, 0);

    // Hidden after: the page, the button and the state are the page of an address that opens nothing, and the
    // answer that a request nobody made gets.
    let (burnt, burnt_request, _) = far.upload_link();
    let (waiting, waiting_request, _) = far.upload_link();
    let nobody = far.status("a request nobody made");
    assert_eq!(cli(&far.fleet.member, &["hide", &far.address]).0, 0);
    let page = far.get(&burnt);
    assert_eq!((page.status, &page.body), (404, &unknown.body), "{}", page.text());
    let put = far.put(&burnt, "a.txt", b"hello");
    assert_eq!((put.status, &put.body), (404, &unknown.body), "{}", put.text());
    assert_eq!(far.status(&burnt_request), nobody);
    assert!(!far.received().exists(), "nothing was put there");
    // One nobody used is only out of sight for as long as the session is.
    assert_eq!(cli(&far.fleet.member, &["unhide", &far.address]).0, 0);
    assert_eq!(far.status(&waiting_request), (false, json!({"state": "waiting"})));
    let put = far.put(&waiting, "a.txt", b"hello");
    assert_eq!(put.status, 201, "{}", put.text());
    assert_eq!(names_in(&far.received()).len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn while_the_joined_computer_is_out_of_reach_its_upload_links_open_nothing_and_the_same_link_takes_the_file_when_it_is_back()
 {
    let Some(far) = far(
        "while_the_joined_computer_is_out_of_reach_its_upload_links_open_nothing_and_the_same_link_takes_the_file_when_it_is_back",
    )
    .await
    else {
        return;
    };
    let (waiting, request, _) = far.upload_link();
    let unknown = far.unknown();
    // The line is cut until the main computer knows that the computer is gone.
    far.fleet.front.cut(true);
    in_time("the main computer to see the joined one gone", || far.fleet.connected(false).then_some(()));
    // Making: what the search for the session says of a computer that is not there.
    let (failed, answer) = far.ask_upload();
    assert!(failed, "{answer}");
    assert_eq!(answer["error"], "host_unavailable", "the search for the session said {answer}");
    // The page and the button are the page of an address that opens nothing; the state is not told.
    let page = far.get(&waiting);
    assert_eq!((page.status, &page.body), (404, &unknown.body), "{}", page.text());
    let put = far.put(&waiting, "a.txt", b"hello");
    assert_eq!((put.status, &put.body), (404, &unknown.body), "{}", put.text());
    assert_eq!(far.status(&request), far.status("a request nobody made"));
    // Joined again: the same address takes the file.
    far.fleet.front.cut(false);
    far.fleet.wait_joined();
    let started = Instant::now();
    let page = in_time("the page of the same address to open again", || {
        let page = far.get(&waiting);
        (page.status == 200).then_some(page)
    });
    assert!(started.elapsed() < LINE_PATIENCE);
    assert!(!page.text().is_empty());
    assert_eq!(far.status(&request), (false, json!({"state": "waiting"})), "the link was never claimed");
    let put = far.put(&waiting, "a.txt", b"hello");
    assert_eq!(put.status, 201, "{}", put.text());
    let (_, told) = far.status(&request);
    assert_eq!(told["state"], "received", "{told}");
    assert_eq!(names_in(&far.received()).len(), 1);
}
