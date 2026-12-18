# Contributing to tenawa

How to build tenawa, how to check a change, and what a change must not do.

한국어: [CONTRIBUTING.ko.md](CONTRIBUTING.ko.md)

To report a vulnerability, do not use an issue: see [SECURITY.md](SECURITY.md).

## Build and check

tenawa is a Rust workspace. `just check` is the gate every change must pass: format check, lint (a warning fails), all tests, and the license check of the packages tenawa is built from. A change is not finished until `just check` exits with code 0, and what it printed is kept as evidence.

```sh
just check
```

What it needs on your computer:

- **The Rust toolchain, at the version pinned in [rust-toolchain.toml](rust-toolchain.toml).** Install `rustup` (<https://www.rust-lang.org/tools/install>); it reads that file and fetches the pinned version with `rustfmt` and `clippy`. A check result from another toolchain does not count.
- **[just](https://github.com/casey/just)**, which runs the recipes (`just --list` shows them).
- **The engine, `hc` (`herdr-core`), in the version tenawa is tested against, on your `PATH`.** Some tests start a real engine, but only in an isolated space of their own. `cargo run -q -p xtask -- engine-version` prints the version. The check on GitHub ([.github/workflows/check.yml](.github/workflows/check.yml)) installs it with the engine's official installer; read that step before you copy it.
- **`fish` and `tmux`, and on Linux `zsh`** (macOS has `zsh`). The tests of terminal capture use them. Without `fish`, the tests that need it print a `SKIPPED:` line and are skipped; the check on GitHub installs `fish` so that they run there. The tests of joining a computer need `openssl` and are skipped the same way without it.
- **`git`**, which some tests run in scratch folders.

Run the tests that need the engine with `cargo test` or `just check`, not by starting a test binary yourself. If you work in several git worktrees, give each its own `target/` folder: a shared one makes `just check` pass or fail on code that is not the code in front of you.

When you change a dependency or a `Cargo.toml`, run `just package-check` as well; it is not part of `just check`.

## The rules

This page holds what a contributor needs. The maintainers' own working notes are not in this repository. The five absolute rules, in one line each:

1. **Never touch a person's real environment.** No real engine session, real home folder, shell start-up file, autostart registration, Tailscale or Cloudflare setting, and no real coding agent (it costs money) without its owner's permission. Setup and uninstall take away only what setup made.
2. **Use the engine as it is.** Do not copy or change engine code; talk to it through its public socket rules only. Run nothing that was downloaded before every check that belongs to it has passed.
3. **A hidden session never reaches an outside caller or an alert, and a secret is never printed** (not in a log, an error, a record, an output or a test output).
4. **No door opens by itself.** A connection exists only with a chosen level (`view` or `full`), the service listens only on `127.0.0.1`, joining goes over `https://` with certificate checks always on, and a computer joins only by an explicit approval.
5. **Nothing is finished without evidence.** `just check` exits 0 and its output is there. What you could not verify, you say you could not.

The code is checked by `just check` as well: the lints in [Cargo.toml](Cargo.toml) refuse `unwrap`, `expect`, `panic!`, `todo!`, `dbg!` and printing to the terminal in program code, and `unsafe` code is denied by default; it is allowed locally, call by call, in the few places that call the Windows system, each with a `// SAFETY:` comment. Names and comments in code are in English.

A comment in the code may cite a decision by number (`decision` and a four-digit number). Those numbers belong to the maintainers' internal records, which are not in this repository. The comment is meant to be understood without them, and a change does not need them.

## Tests never touch a real environment

This is the rule that matters most when you run the tests on your own computer. **A test never touches a real engine, real sessions, your real home folder, your shell start-up files, an autostart registration, or a tunnel** (Tailscale, Cloudflare). Do not write a test that gets around this.

- A real engine and real terminals are used only inside `tenawa_testkit::EngineSpace`. It gives each test its own short temporary folder (`/tmp/tnw-<8 hex digits>`, mode 0700) with its own engine session, home folder and tenawa folders, and removes them afterwards. A test writes nothing to a session you actually use (no text, no key, no ending, no mark), and does not start, stop or restart the engine of your default space.
- A small `hc` program placed first on the test's `PATH` sends every engine command to that space and refuses with exit code 97 one aimed at another session or at a socket outside it. A program that a test starts inside a test terminal gets the test home folder (`terminal_env()`), otherwise its login shell would read your own start-up files. The program under test is started with a cleared environment, not with the developer's.
- Tests of setup and uninstall run in a test home folder and against stand-in programs.
- A test that crashed can leave an isolated space behind; **`just sweep` stops and deletes those. Do not remove one with `rm -rf`**: its engine may still be running. `cargo run -q -p xtask -- sweep --all` removes every space, including those of tests that are running now, so do not use it while tests run.
- If `hc` is not found, a test that needs it fails; it is not skipped. Only the optional programs (a shell such as `fish`, `openssl`, `node`, `dash`, `ruby`) are skipped when they are missing, with a `SKIPPED: <name> is not installed` line.
- On a computer where `hc` is a wrapper script that refuses to run without certain variables, put the `<variable>=<value>` pairs it needs into `TENAWA_TEST_ENGINE_ENV` in the untracked `.cargo/config.toml` of your checkout (under `[env]`); the test shim passes them to the engine commands of an isolated space only. Such tests then run only through `cargo test`.

**A change that adds a guard comes with a test that fails without it.** A guard is a check, a condition or a limit. Take it out, or flip it, and exactly that test must fail: if no test fails, the guard is not tested; if several fail, the test does not isolate it.

## Documents

- The pages written for users come in pairs, English and Korean: `README.md` and `README.ko.md`, `CHANGELOG.md` and `CHANGELOG.ko.md`, `SECURITY.md` and `SECURITY.ko.md`, `CONTRIBUTING.md` and `CONTRIBUTING.ko.md`, `guide/overview.md` and `guide/overview.ko.md`, `guide/setup.md` and `guide/setup.ko.md`, `guide/tried.md` and `guide/tried.ko.md`, `guide/connect.md` and `guide/connect.ko.md`, `guide/security.md` and `guide/security.ko.md`. A change to one is made in its pair in the same change. (`guide/tools.md`, `guide/agent-guide.md` and `guide/install.md` are English only.)
- A change to a tool, a command, a setting or a known limit changes the user pages that describe it in the same change.

## How a change is proposed

- **Open an issue first for anything that changes what an outside caller sees:** a tool, an error code, a level, what is hidden or redacted, a setting, an alert. The 21 tools, the 27 error codes and the two levels are a promise to the people who use tenawa, so they are not changed without a decision of the project's owner.
- A small fix, a test, or a correction of a document needs no issue first.
- Send a pull request against `main`. Say what it changes and why, and show the `just check` result (exit code and the count of tests that passed).
- A commit title looks like `fix(capture): zsh leaves a shell alone that was started to run a script file`: a kind (`feat`, `fix`, `docs`, `test`, `refactor`, `build`, `chore`), an area in parentheses, and what is true after the change, in English, without a full stop.

Never put a key, a token, an outside address or the screen of a real session in an issue, a pull request or a test.
