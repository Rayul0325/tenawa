#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! File links with the real program: a `full` connection asks for a
//! one-time address, a browser opens it (a page) and presses its button (the
//! file, as a stream) or sends a file into a session's folder (`PUT`).
//!
//! Everything here happens in an isolated engine space: the folders and the
//! files are made in its scratch home, the sessions are its own terminals,
//! the entrance listens on a port the system chooses, and the outside
//! address is a name nothing ever connects to (the requests name it in
//! `Host`, as a tunnel in front of the service would).
//!
//! The time an upload takes to end, and what the clock does to a link
//! (ten minutes), are not waited for here: they are held with the clock moved
//! by hand, in the unit tests of `remote::files`. What the harness does not
//! reach: a computer joined to a main one (its
//! entrance is closed, so no connection can ask it for a link), a computer
//! whose outside address is a real tunnel (the limits of a tunnel on the size
//! and the time of a request are not known), and a browser: what a browser
//! does with the page, the button and the headers was not tried.

mod common;
mod remote_support;

use common::{Service, cli, cli_json, engine, eventually, program, write_settings};
use remote_support::{Answer, Http, Mcp, assert_nowhere, entrance, outside_settings, tenawa_folders};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tenawa::remote::limits::{MAX_FILE_BYTES, WRONG_TICKETS_PER_MINUTE};
use tenawa_engine::EngineExt;
use tenawa_testkit::EngineSpace;

/// The origin the page of a link is served from, which the browser names in
/// the request that its button makes.
const OWN_ORIGIN: &str = "https://tenawa.test";

/// An address that no link has.
const NOBODYS: &str = "/file?ticket=00000000000000000000000000000000";

/// The bytes of the file of the tests: not one repeated byte.
fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|index| u8::try_from(index * 31 % 251).unwrap()).collect()
}

struct World {
    space: EngineSpace,
    service: Service,
    http: Http,
    /// The folder the session was started in.
    work: PathBuf,
    /// A folder next to it that is not the session's.
    elsewhere: PathBuf,
    session: String,
    mcp: Mcp,
    /// The id of the connection `mcp` is.
    connection: String,
}

/// Issue a key: `(connection id, key)`.
fn new_key(space: &EngineSpace, name: &str, level: &str) -> (String, String) {
    let (code, answer) = cli_json(space, &["keys", "new", "--name", name, "--level", level, "--json"]);
    assert_eq!(code, 0, "{answer}");
    (answer["connection"]["id"].as_str().unwrap().to_string(), answer["key"].as_str().unwrap().to_string())
}

/// A session of the space that runs `script` in `folder`.
async fn session_in(space: &EngineSpace, name: &str, folder: &Path, script: &str) -> String {
    let mut request = program(space, name, &["/bin/sh", "-c", script]);
    request.cwd = Some(folder.display().to_string());
    engine(space).run(&request).await.unwrap().address.clone()
}

async fn world() -> World {
    world_with("").await
}

/// A world whose settings have `more` before the outside address.
async fn world_with(more: &str) -> World {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, &outside_settings(more));
    let service = Service::start(&space);
    let http = Http::through_tunnel(entrance(&space));
    let work = space.home().join("work");
    let elsewhere = space.home().join("elsewhere");
    std::fs::create_dir_all(work.join("out")).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(work.join("out/chart.png"), pattern(120 * 1024)).unwrap();
    std::fs::write(elsewhere.join("secret.txt"), b"not the session's").unwrap();
    let session = session_in(&space, "agent", &work, "echo ready; exec cat").await;
    let (connection, key) = new_key(&space, "bot", "full");
    let mcp = Mcp::new(&http, &key);
    World { space, service, http, work, elsewhere, session, mcp, connection }
}

impl World {
    /// `file_link download` for `path` of the session: `(failed, answer)`.
    fn ask(&self, path: &str) -> (bool, Value) {
        self.mcp.call("file_link", json!({"action": "download", "id": self.session, "path": path}))
    }

    /// The address of a link to `out/chart.png`.
    fn link(&self) -> String {
        let (failed, answer) = self.ask("out/chart.png");
        assert!(!failed, "{answer}");
        answer["url"].as_str().unwrap().to_string()
    }

    fn path_of(&self, url: &str) -> String {
        self.http.path_of(url)
    }

    fn get(&self, url: &str) -> Answer {
        self.http.get(&self.path_of(url))
    }

    /// The press of the button: what a browser sends from the page.
    fn press(&self, url: &str) -> Answer {
        self.http.request("POST", &self.path_of(url), &[("Origin", OWN_ORIGIN)], b"")
    }
}

fn ticket_of(url: &str) -> String {
    remote_support::query_value(url, "ticket").unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_connection_gets_an_address_and_a_browser_fetches_the_file_of_the_session_folder() {
    let world = world().await;
    let (failed, answer) = world.ask("out/chart.png");
    assert!(!failed, "{answer}");
    let url = answer["url"].as_str().unwrap().to_string();
    let ticket = ticket_of(&url);
    // What came through the connection's redaction is the address the tool
    // made, with its ticket whole: it is the address of the entrance and it works.
    assert_eq!(url, format!("{OWN_ORIGIN}/file?ticket={ticket}"));
    assert!(!url.contains("[redacted]"), "{url}");

    // Opening the address shows a page and uses nothing up.
    let page = world.get(&url);
    assert_eq!(page.status, 200, "{}", page.text());
    let html = page.text();
    assert!(html.contains("chart.png") && html.contains("120.0 KiB"), "{html}");
    assert_eq!(world.get(&url).status, 200, "looked at twice");

    // The button: the browser names the page's own origin.
    let file = world.press(&url);
    assert_eq!(file.status, 200, "{}", file.text());
    assert_eq!(file.body, pattern(120 * 1024));
    assert_eq!(file.header("content-length"), Some("122880"));
    assert_eq!(file.header("content-type"), Some("application/octet-stream"));
    assert_eq!(file.header("content-disposition"), Some("attachment; filename*=UTF-8''chart.png"));
    assert_eq!(file.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(file.header("cache-control"), Some("no-store"));

    // The address was used by the press: pressing again finds an address that opens nothing.
    let again = world.press(&url);
    assert_eq!((again.status, &again.body), (404, &world.http.get(NOBODYS).body));

    // One line when the transfer ended, and nothing in the log that names
    // the address or the file.
    world.service.wait_for_log(" 122880 bytes");
    let log = world.service.log();
    assert!(!log.contains(&ticket) && !log.contains("chart.png"), "{log}");
    assert_nowhere(&[("the ticket of the link", &ticket)], &tenawa_folders(&world.space), &log);
    // The call that made the link is in the history; the transfer is not.
    let (_, history) = cli_json(&world.space, &["history", "--limit", "50"]);
    let lines = history["entries"].as_array().unwrap();
    let made: Vec<&Value> = lines.iter().filter(|line| line["tool"] == "file_link").collect();
    assert_eq!(made.len(), 1, "{history}");
    assert_eq!((&made[0]["caller"], &made[0]["ok"]), (&json!("bot"), &json!(true)));
    assert_eq!(lines.len(), 1, "no line for the transfer: {history}");
    assert!(!history.to_string().contains(&ticket), "{history}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_requests_at_the_same_moment_one_gets_the_file_and_the_other_the_page_of_an_unknown_address() {
    let world = world().await;
    let url = world.link();
    let unknown = world.http.get(NOBODYS);
    assert_eq!(unknown.status, 404);

    // Both leave together.
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let sends: Vec<_> = (0..2)
        .map(|_| {
            let (http, path, barrier) = (world.http.clone(), world.path_of(&url), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                http.request("POST", &path, &[("Origin", OWN_ORIGIN)], b"")
            })
        })
        .collect();
    let answers: Vec<Answer> = sends.into_iter().map(|send| send.join().unwrap()).collect();
    let mut statuses: Vec<u16> = answers.iter().map(|answer| answer.status).collect();
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 404], "one of two gets the file");
    let (served, refused) =
        if answers[0].status == 200 { (&answers[0], &answers[1]) } else { (&answers[1], &answers[0]) };
    assert_eq!(served.body, pattern(120 * 1024));
    // The one that did not get it was told what an address that opens
    // nothing is told, byte for byte; and so is every later request.
    assert_eq!(refused.body, unknown.body);
    let later = world.press(&url);
    assert_eq!((later.status, &later.body), (404, &unknown.body));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_regular_file_of_the_folder_the_session_was_started_in_gets_a_link() {
    let world = world().await;
    // A file outside the folder by a link, and files of the limit's size.
    std::os::unix::fs::symlink(world.elsewhere.join("secret.txt"), world.work.join("leak.txt")).unwrap();
    std::os::unix::fs::symlink(world.work.join("out/chart.png"), world.work.join("inside.png")).unwrap();
    for (name, size) in [("exactly.bin", MAX_FILE_BYTES), ("over.bin", MAX_FILE_BYTES + 1)] {
        std::fs::File::create(world.work.join(name)).unwrap().set_len(size).unwrap();
    }
    let outside_by_full_path = world.elsewhere.join("secret.txt").display().to_string();
    let refused = [
        "../elsewhere/secret.txt",
        outside_by_full_path.as_str(),
        "leak.txt",
        "out",
        ".",
        "over.bin",
        "missing.txt",
        "out/../../elsewhere/secret.txt",
    ];
    for path in refused {
        let (failed, answer) = world.ask(path);
        assert!(failed, "{path}: {answer}");
        assert_eq!(answer["error"], "invalid_input", "{path}: {answer}");
    }
    // What is the folder's: by a relative path, by a full path, by a link
    // that stays inside, and a file of exactly the limit.
    let full = world.work.join("out/chart.png").display().to_string();
    for path in ["out/chart.png", "./out/../out/chart.png", full.as_str(), "inside.png", "exactly.bin"] {
        let (failed, answer) = world.ask(path);
        assert!(!failed, "{path}: {answer}");
    }

    // The folder the session was started in is gone.
    std::fs::remove_dir_all(&world.work).unwrap();
    let (failed, answer) = world.ask("out/chart.png");
    assert!(failed);
    assert_eq!(answer["error"], "invalid_input", "{answer}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_changed_folder_is_measured_from_the_folder_it_was_started_in() {
    let world = world().await;
    let wandering = format!("cd '{}'; echo moved; exec cat", world.elsewhere.display());
    let wanderer = session_in(&world.space, "wanderer", &world.work, &wandering).await;
    // Wait until the row says where it is now.
    eventually("the session to be known where it went", || {
        let (_, overview) = world.mcp.call("overview", json!({"scope": "all"}));
        let rows = overview["sessions"].as_array().unwrap().clone();
        let row = rows.iter().find(|row| row["id"] == json!(wanderer))?;
        row["folder"].as_str().is_some_and(|folder| folder.ends_with("elsewhere")).then_some(())
    });
    let ask =
        |path: &str| world.mcp.call("file_link", json!({"action": "download", "id": wanderer, "path": path}));
    let (failed, answer) = ask("out/chart.png");
    assert!(!failed, "the start folder is the base: {answer}");
    let (failed, answer) = ask("secret.txt");
    assert!(failed, "the folder it is in now is not: {answer}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_view_connection_may_not_make_a_link() {
    let world = world().await;
    let (_, key) = new_key(&world.space, "reader", "view");
    let reader = Mcp::new(&world.http, &key);
    assert!(!reader.tools().contains(&"file_link".to_string()));
    assert!(world.mcp.tools().contains(&"file_link".to_string()));
    let (failed, answer) =
        reader.call("file_link", json!({"action": "download", "id": world.session, "path": "out/chart.png"}));
    assert!(failed);
    assert_eq!(answer["error"], "forbidden_level", "{answer}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_command_line_has_the_tool_and_it_is_not_for_it() {
    let world = world().await;
    let input = json!({"action": "download", "id": world.session, "path": "out/chart.png"}).to_string();
    let (code, answer) = cli_json(&world.space, &["file_link", "--json", &input]);
    assert_eq!((code, &answer["error"]), (1, &json!("unsupported")), "{answer}");
    // Nothing was made: the same call by a connection makes the first link.
    let (failed, made) = world.ask("out/chart.png");
    assert!(!failed, "{made}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_session_has_no_file_before_the_link_and_none_after_it() {
    let world = world().await;
    let unknown = world.http.get(NOBODYS);

    // Hidden before: it does not exist for the connection.
    assert_eq!(cli(&world.space, &["hide", "agent"]).0, 0);
    let (failed, answer) = world.ask("out/chart.png");
    assert!(failed);
    assert_eq!(answer["error"], "not_found", "{answer}");
    assert_eq!(cli(&world.space, &["unhide", "agent"]).0, 0);

    // Hidden after: the page and the file are the page of an address that
    // opens nothing.
    let (burnt, waiting) = (world.link(), world.link());
    assert_eq!(cli(&world.space, &["hide", "agent"]).0, 0);
    let page = world.get(&burnt);
    assert_eq!((page.status, &page.body), (404, &unknown.body), "{}", page.text());
    let file = world.press(&burnt);
    assert_eq!((file.status, &file.body), (404, &unknown.body), "{}", file.text());
    // One nobody pressed is only out of sight for as long as the session is.
    assert_eq!(cli(&world.space, &["unhide", "agent"]).0, 0);
    assert_eq!(world.press(&waiting).status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoked_connection_takes_its_links_with_it_and_leaves_those_of_others() {
    let world = world().await;
    let (_, other_key) = new_key(&world.space, "other", "full");
    let other = Mcp::new(&world.http, &other_key);
    let mine = world.link();
    let (failed, theirs) =
        other.call("file_link", json!({"action": "download", "id": world.session, "path": "out/chart.png"}));
    assert!(!failed, "{theirs}");
    let theirs = theirs["url"].as_str().unwrap().to_string();

    let (code, _, err) = cli(&world.space, &["connections", "revoke", &world.connection]);
    assert_eq!(code, 0, "{err}");
    let (page, file) = (world.get(&mine), world.press(&mine));
    assert_eq!((page.status, file.status), (404, 404));
    assert_eq!(world.press(&theirs).status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_addresses_are_counted_and_an_address_that_works_still_works_when_they_are_refused() {
    let world = world().await;
    let (url, to_look_at) = (world.link(), world.link());
    let wrong = |number: u32| format!("/file?ticket={number:032x}");
    for number in 0..WRONG_TICKETS_PER_MINUTE {
        assert_eq!(world.http.get(&wrong(number)).status, 404, "wrong address {number}");
    }
    let refused = world.http.get(&wrong(WRONG_TICKETS_PER_MINUTE));
    // Told to wait: not the page of an address that opens nothing.
    assert!(refused.status >= 400 && refused.status != 404, "{}", refused.text());
    let by_press = world.http.request("POST", &wrong(1), &[("Origin", OWN_ORIGIN)], b"");
    assert!(by_press.status >= 400 && by_press.status != 404, "the same count for the button");
    // The right one is not counted, and it still works while the wrong ones
    // are refused: its page (of a link nobody presses) and its button.
    assert_eq!(world.get(&to_look_at).status, 200);
    let file = world.press(&url);
    assert_eq!((file.status, file.body.len()), (200, 120 * 1024));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_method_the_address_does_not_take_is_refused_with_what_it_takes() {
    let world = world().await;
    let url = world.link();
    for method in ["DELETE", "HEAD", "OPTIONS", "PATCH"] {
        let answer = world.http.request(method, &world.path_of(&url), &[("Origin", OWN_ORIGIN)], b"");
        assert_eq!(answer.status, 405, "{method}");
        assert_eq!(answer.header("allow"), Some("GET, POST, PUT"), "{method}");
    }
    assert_eq!(world.get(&url).status, 200, "none of them used it up");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_entrances_own_rule_about_where_a_request_comes_from_holds_for_the_button_too() {
    let world = world().await;
    let url = world.link();
    let path = world.path_of(&url);
    let press = |origin: &str| world.http.request("POST", &path, &[("Origin", origin)], b"");
    // A page that sent no origin (`Origin: null`), and a page of another site.
    assert_eq!(press("null").status, 403);
    assert_eq!(press("https://evil.example").status, 403);
    // They did not use the link up. The page's own origin is taken.
    let taken = press(OWN_ORIGIN);
    assert_eq!((taken.status, taken.body.len()), (200, 120 * 1024));
}

// ---------------------------------------------------------------- uploads

/// The mode bits of a file or a folder.
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// What `encodeURIComponent` writes of a name.
fn encoded(name: &str) -> String {
    name.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => char::from(byte).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// The folder that received files go into, for the session of the world.
fn received_in(world: &World) -> PathBuf {
    world.work.join("tenawa-received")
}

/// The names in a folder, sorted.
fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

impl World {
    /// `file_link upload` for the session: `(failed, answer)`.
    fn ask_upload(&self) -> (bool, Value) {
        self.mcp.call("file_link", json!({"action": "upload", "id": self.session}))
    }

    /// Send a file with `PUT` and wait until `status` says it was received (the
    /// number of the answer is the business of the acceptance scene).
    fn put_received(&self, url: &str, request: &str, name: &str, body: &[u8]) {
        self.put(url, name, body);
        eventually("the upload to be received", || (self.state_of(request) == "received").then_some(()));
    }

    /// An upload link: `(its address, its request)`.
    fn upload_link(&self) -> (String, String) {
        let (failed, answer) = self.ask_upload();
        assert!(!failed, "{answer}");
        (answer["url"].as_str().unwrap().to_string(), answer["request"].as_str().unwrap().to_string())
    }

    /// `file_link status` of a request: `(failed, answer)`.
    fn status(&self, request: &str) -> (bool, Value) {
        self.mcp.call("file_link", json!({"action": "status", "request": request}))
    }

    /// The state `status` tells of a request.
    fn state_of(&self, request: &str) -> String {
        let (failed, answer) = self.status(request);
        assert!(!failed, "{answer}");
        answer["state"].as_str().unwrap().to_string()
    }

    /// What a browser's script sends: a `PUT` with the page's own origin and the name
    /// written with `encodeURIComponent`.
    fn put(&self, url: &str, name: &str, body: &[u8]) -> Answer {
        let headers = [("Origin", OWN_ORIGIN), ("x-file-name", name)];
        self.http.request("PUT", &self.path_of(url), &headers, body)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_connection_gets_an_upload_address_and_a_browser_puts_a_file_into_the_session_folder() {
    let world = world().await;
    let (failed, answer) = world.ask_upload();
    assert!(!failed, "{answer}");
    let (url, request) =
        (answer["url"].as_str().unwrap().to_string(), answer["request"].as_str().unwrap().to_string());
    let ticket = ticket_of(&url);
    assert_eq!(url, format!("{OWN_ORIGIN}/file?ticket={ticket}"));
    assert!(!url.contains("[redacted]") && !request.contains("[redacted]"), "{answer}");
    assert_eq!(answer.as_object().unwrap().len(), 4, "{answer}");
    let folder = std::fs::canonicalize(&world.work).unwrap().join("tenawa-received");
    let told = PathBuf::from(answer["folder"].as_str().unwrap());
    assert_eq!(told.file_name().unwrap(), "tenawa-received", "an ordinary folder is not redacted");
    assert_eq!(std::fs::canonicalize(told.parent().unwrap()).unwrap(), folder.parent().unwrap());
    assert!(answer["expires_at"].as_str().unwrap().ends_with('Z'), "{answer}");
    assert_eq!(world.state_of(&request), "waiting");

    // The page: opening it uses nothing up, and nothing of the request is in it.
    let page = world.get(&url);
    assert_eq!(page.status, 200, "{}", page.text());
    assert_eq!(world.get(&url).status, 200, "looked at twice");
    assert_eq!(world.state_of(&request), "waiting");

    // The browser's script sends the file: three MiB, a name of Korean and a blank.
    let sent = pattern(3 * 1024 * 1024);
    let put = world.put(&url, &encoded("사진 1.jpg"), &sent);
    assert_eq!(put.status, 201, "{}", put.text());

    let (failed, told) = world.status(&request);
    assert!(!failed, "{told}");
    assert_eq!((told["state"].as_str(), told["bytes"].as_u64()), (Some("received"), Some(3 * 1024 * 1024)));
    let name = told["name"].as_str().unwrap();
    assert!(name.ends_with("-사진 1.jpg") && !name.contains('/'), "{told}");
    let path = PathBuf::from(told["path"].as_str().unwrap());
    assert_eq!(path, folder.join(name));
    assert_eq!(std::fs::read(&path).unwrap(), sent, "every byte");
    assert_eq!(mode_of(&path), 0o600, "the owner's, and nobody runs it");
    assert_eq!(mode_of(&received_in(&world)), 0o700);
    assert_eq!(names_in(&received_in(&world)), [name], "no piece is left");

    // The address was used: the page and a second put find an address that opens nothing.
    let unknown = world.http.get(NOBODYS);
    let (page, again) = (world.get(&url), world.put(&url, "second.txt", b"again"));
    assert_eq!((page.status, &page.body), (404, &unknown.body));
    assert_eq!((again.status, &again.body), (404, &unknown.body));
    assert_eq!(names_in(&received_in(&world)).len(), 1);

    // One line when the transfer ended, and nothing that names the address, the file or the folder.
    world.service.wait_for_log("file transfer ended: ");
    let log = world.service.log();
    for hidden in [ticket.as_str(), request.as_str(), "사진", "tenawa-received"] {
        assert!(!log.contains(hidden), "{log}");
    }
    assert_nowhere(&[("the ticket of the link", &ticket)], &tenawa_folders(&world.space), &log);
    // The calls that made the link and asked its state are in the history; the transfer is not.
    let (_, history) = cli_json(&world.space, &["history", "--limit", "50"]);
    let lines = history["entries"].as_array().unwrap();
    assert!(lines.iter().all(|line| line["tool"] == "file_link"), "{history}");
    assert_eq!(
        lines.len(),
        4,
        "the making and three looks at the state, no line for the transfer: {history}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_with_slashes_is_cleaned_and_the_file_cannot_leave_the_folder_or_take_the_place_of_claude_md()
{
    let world = world().await;
    let (url, request) = world.upload_link();
    world.put_received(&url, &request, &encoded("../../CLAUDE.md"), b"# not for the agent\n");
    let (_, told) = world.status(&request);
    let name = told["name"].as_str().unwrap();
    assert!(!name.contains('/') && !name.contains('\\'), "{told}");
    assert!(
        name.chars().take(8).all(|digit| digit.is_ascii_digit()) && name.ends_with("CLAUDE.md"),
        "{name}"
    );
    assert_ne!(name, "CLAUDE.md", "never a name an agent reads by itself");
    assert!(received_in(&world).join(name).is_file());
    assert!(!world.work.join("CLAUDE.md").exists());
    assert!(!world.space.home().join("CLAUDE.md").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_headers_of_the_page_of_an_upload_allow_its_script_by_its_hash_in_both_languages_and_the_other_headers_are_those_of_a_file_page()
 {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    for language in ["", "language = \"ko\"\n"] {
        let world = world_with(language).await;
        let (url, _) = world.upload_link();
        let page = world.get(&url);
        assert_eq!(page.status, 200);
        let html = page.text();
        // The script is inline, and the header names the hash of exactly that text.
        let script = html.split("<script>").nth(1).and_then(|rest| rest.split("</script>").next()).unwrap();
        let policy = page.header("content-security-policy").unwrap();
        let source = policy
            .split("; ")
            .find_map(|directive| directive.strip_prefix("script-src "))
            .unwrap_or_else(|| panic!("no script-src in `{policy}`"));
        let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(script.as_bytes()));
        assert_eq!(source, format!("'sha256-{hash}'"), "{language}: {policy}");
        // The other headers are those of the pages of a file link.
        assert_eq!(page.header("referrer-policy"), Some("same-origin"));
        assert_eq!(page.header("x-frame-options"), Some("DENY"));
        assert_eq!(page.header("cache-control"), Some("no-store"));
        // Nothing of the request, the folder or the computer is in the page or the script.
        let ticket = ticket_of(&url);
        let folder = world.work.display().to_string();
        for inside in [ticket.as_str(), "tenawa-received", folder.as_str(), "tenawa.test", "127.0.0.1"] {
            assert!(!html.contains(inside), "`{inside}` is in the page");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_puts_at_the_same_moment_one_is_received_and_the_other_finds_an_address_that_opens_nothing() {
    let world = world().await;
    let (url, request) = world.upload_link();
    let unknown = world.http.get(NOBODYS);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let sends: Vec<_> = (0..2)
        .map(|number| {
            let (http, path, barrier) = (world.http.clone(), world.path_of(&url), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                let name = format!("from-{number}.txt");
                http.request(
                    "PUT",
                    &path,
                    &[("Origin", OWN_ORIGIN), ("x-file-name", &name)],
                    &pattern(256 * 1024),
                )
            })
        })
        .collect();
    let answers: Vec<Answer> = sends.into_iter().map(|send| send.join().unwrap()).collect();
    let mut statuses: Vec<u16> = answers.iter().map(|answer| answer.status).collect();
    statuses.sort_unstable();
    assert_eq!(statuses.iter().filter(|status| **status == 404).count(), 1, "one of two is received");
    let refused = answers.iter().find(|answer| answer.status == 404).unwrap();
    assert_eq!(refused.body, unknown.body);
    assert_eq!(world.state_of(&request), "received");
    assert_eq!(names_in(&received_in(&world)).len(), 1, "one file, and no piece");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_entrances_own_rule_about_where_a_request_comes_from_holds_for_a_put_too() {
    let world = world().await;
    let (url, request) = world.upload_link();
    let path = world.path_of(&url);
    let put = |origin: &str| {
        world.http.request("PUT", &path, &[("Origin", origin), ("x-file-name", "a.txt")], b"data")
    };
    // A page that sent no origin, and a page of another site: refused before the link is looked at.
    assert_eq!(put("null").status, 403);
    assert_eq!(put("https://evil.example").status, 403);
    assert_eq!(world.state_of(&request), "waiting", "the link was not used up");
    assert!(names_in(&received_in(&world)).is_empty());
    // The page's own origin is taken.
    put(OWN_ORIGIN);
    eventually("the upload to be received", || (world.state_of(&request) == "received").then_some(()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_length_above_the_bound_is_refused_and_the_link_waits() {
    let world = world().await;
    let (url, request) = world.upload_link();
    let path = world.path_of(&url);
    let declared = |length: &str| {
        world.http.request("PUT", &path, &[("Origin", OWN_ORIGIN), ("Content-Length", length)], b"")
    };
    let too_big = declared(&(65 * 1024 * 1024).to_string());
    assert_eq!(too_big.status, 413, "{}", too_big.text());
    assert_eq!(world.state_of(&request), "waiting");
    assert!(names_in(&received_in(&world)).is_empty(), "nothing was written");
    // It still works.
    world.put_received(&url, &request, "a.txt", b"data");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_post_on_an_upload_link_and_a_put_on_a_download_link_open_nothing_and_leave_the_link_as_it_is() {
    let world = world().await;
    let unknown = world.http.get(NOBODYS);
    let (up_url, up_request) = world.upload_link();
    let post = world.press(&up_url);
    assert_eq!((post.status, &post.body), (404, &unknown.body));
    assert_eq!(world.state_of(&up_request), "waiting");
    let down_url = world.link();
    let put = world.put(&down_url, "a.txt", b"data");
    assert_eq!((put.status, &put.body), (404, &unknown.body));
    // Both still work the way they are for.
    world.put_received(&up_url, &up_request, "a.txt", b"data");
    assert_eq!(world.press(&down_url).status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_view_connection_may_not_make_an_upload_link_or_ask_what_became_of_one() {
    let world = world().await;
    let (_, key) = new_key(&world.space, "reader", "view");
    let reader = Mcp::new(&world.http, &key);
    let (_, request) = world.upload_link();
    for input in
        [json!({"action": "upload", "id": world.session}), json!({"action": "status", "request": request})]
    {
        let (failed, answer) = reader.call("file_link", input.clone());
        assert!(failed, "{input}");
        assert_eq!(answer["error"], "forbidden_level", "{answer}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_command_line_has_upload_and_status_and_they_are_not_for_it() {
    let world = world().await;
    let inputs = [
        // (A session that is not there: who asks comes before anything is said about a session.)
        json!({"action": "upload", "id": "no-such-session"}).to_string(),
        json!({"action": "status", "request": "0123456789abcdef0123456789abcdef"}).to_string(),
    ];
    for input in inputs {
        let (code, answer) = cli_json(&world.space, &["file_link", "--json", &input]);
        assert_eq!((code, &answer["error"]), (1, &json!("unsupported")), "{input}: {answer}");
    }
    assert!(names_in(&received_in(&world)).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_status_is_told_to_the_connection_that_made_the_link_and_to_no_other() {
    let world = world().await;
    let (_, request) = world.upload_link();
    let (_, key) = new_key(&world.space, "other", "full");
    let other = Mcp::new(&world.http, &key);
    let (failed, answer) = other.call("file_link", json!({"action": "status", "request": request}));
    assert!(failed);
    assert_eq!(answer["error"], "not_found", "{answer}");
    let (failed, unknown) =
        other.call("file_link", json!({"action": "status", "request": "0123456789abcdef0123456789abcdef"}));
    assert!(failed);
    assert_eq!(answer, unknown, "the one answer");
    assert_eq!(world.state_of(&request), "waiting");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_session_has_no_upload_before_the_link_after_it_and_not_under_way() {
    let world = world().await;
    let unknown = world.http.get(NOBODYS);

    // Hidden before: it does not exist for the connection.
    assert_eq!(cli(&world.space, &["hide", "agent"]).0, 0);
    let (failed, answer) = world.ask_upload();
    assert!(failed);
    assert_eq!(answer["error"], "not_found", "{answer}");
    assert_eq!(cli(&world.space, &["unhide", "agent"]).0, 0);

    // Hidden after: the page and the put are the page of an address that opens nothing, and
    // what became of the upload is not told.
    let (burnt, request) = world.upload_link();
    assert_eq!(cli(&world.space, &["hide", "agent"]).0, 0);
    let page = world.get(&burnt);
    assert_eq!((page.status, &page.body), (404, &unknown.body), "{}", page.text());
    // The put that finds the session hidden is counted like an address that opens nothing: it
    // is the last that is answered (two were counted above; this brings the count to 59 first).
    for _ in 0..(WRONG_TICKETS_PER_MINUTE - 3) {
        assert_eq!(world.http.get(NOBODYS).status, 404);
    }
    let put = world.put(&burnt, "a.txt", b"data");
    assert_eq!((put.status, &put.body), (404, &unknown.body), "{}", put.text());
    assert_ne!(world.http.get(NOBODYS).status, 404, "the put was counted: the next one is told to wait");
    assert!(names_in(&received_in(&world)).is_empty(), "nothing was received into a hidden session's folder");
    assert_eq!(cli(&world.space, &["unhide", "agent"]).0, 0);
    // The put that was refused used the address up.
    assert_eq!(world.state_of(&request), "failed");

    // Hidden under way: the sender starts, the session is hidden, and the upload is cut.
    let (slow, request) = world.upload_link();
    let mut sender = std::net::TcpStream::connect(world.http.address).unwrap();
    sender.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let head = format!(
        "PUT {} HTTP/1.1\r\nHost: tenawa.test\r\nOrigin: {OWN_ORIGIN}\r\nx-file-name: slow.bin\r\nContent-Length: 100000\r\n\r\n",
        world.path_of(&slow)
    );
    sender.write_all(head.as_bytes()).unwrap();
    sender.write_all(&pattern(5000)).unwrap();
    eventually("the upload to be under way", || (world.state_of(&request) == "receiving").then_some(()));
    eventually("a piece to be written", || (!names_in(&received_in(&world)).is_empty()).then_some(()));
    assert_eq!(cli(&world.space, &["hide", "agent"]).0, 0);
    // Cut within the check interval; what became of it is not told while the session is hidden.
    std::thread::sleep(Duration::from_secs(5));
    let (failed, answer) = world.status(&request);
    assert!(failed);
    assert_eq!(answer["error"], "not_found", "{answer}");
    assert_eq!(cli(&world.space, &["unhide", "agent"]).0, 0);
    assert_eq!(world.state_of(&request), "failed");
    drop(sender);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sender_that_goes_away_under_way_fails_the_upload_and_leaves_no_piece() {
    let world = world().await;
    let (url, request) = world.upload_link();
    let mut sender = std::net::TcpStream::connect(world.http.address).unwrap();
    let head = format!(
        "PUT {} HTTP/1.1\r\nHost: tenawa.test\r\nOrigin: {OWN_ORIGIN}\r\nContent-Length: 100000\r\n\r\n",
        world.path_of(&url)
    );
    sender.write_all(head.as_bytes()).unwrap();
    sender.write_all(&pattern(5000)).unwrap();
    eventually("the upload to be under way", || (world.state_of(&request) == "receiving").then_some(()));
    drop(sender);
    eventually("the upload to be failed", || (world.state_of(&request) == "failed").then_some(()));
    world.service.wait_for_log("file transfer ended: ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_tenawa_received_that_is_a_link_or_a_file_refuses_the_link() {
    let world = world().await;
    let folder = received_in(&world);
    // A link to a folder, a link that leads nowhere, a file.
    std::os::unix::fs::symlink(&world.elsewhere, &folder).unwrap();
    let (failed, answer) = world.ask_upload();
    assert!(failed);
    assert_eq!(answer["error"], "invalid_input", "{answer}");
    std::fs::remove_file(&folder).unwrap();
    std::os::unix::fs::symlink(world.space.home().join("nowhere"), &folder).unwrap();
    assert_eq!(world.ask_upload().1["error"], "invalid_input");
    std::fs::remove_file(&folder).unwrap();
    std::fs::write(&folder, b"a file").unwrap();
    assert_eq!(world.ask_upload().1["error"], "invalid_input");
    std::fs::remove_file(&folder).unwrap();
    // Nothing there: a link is made.
    assert!(!world.ask_upload().0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_redaction_does_to_an_upload_answer_is_nothing_unless_the_folder_looks_like_a_secret() {
    let world = world().await;
    // An ordinary folder is whole (the first test of the uploads looks at that); a start folder
    // whose name looks like a key is masked, and the address still works: only the path cannot be used.
    let keyed = world.space.home().join("sk-0123456789abcdef");
    std::fs::create_dir_all(&keyed).unwrap();
    let session = session_in(&world.space, "keyed", &keyed, "echo ready; exec cat").await;
    let (failed, answer) = world.mcp.call("file_link", json!({"action": "upload", "id": session}));
    assert!(!failed, "{answer}");
    let (folder, url, request) = (
        answer["folder"].as_str().unwrap().to_string(),
        answer["url"].as_str().unwrap().to_string(),
        answer["request"].as_str().unwrap().to_string(),
    );
    assert!(folder.contains("[redacted]") && !folder.contains("sk-0123"), "{folder}");
    assert!(url.starts_with(OWN_ORIGIN) && !url.contains("[redacted]"), "{url}");
    assert!(!request.contains("[redacted]"), "{request}");
    world.put_received(&url, &request, "a.txt", b"data");
    // The file is where the session was started, whatever is told.
    assert_eq!(names_in(&keyed.join("tenawa-received")).len(), 1);
}
