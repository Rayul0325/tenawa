# tenawa reference

The 21 tools, the 27 error codes, the commands, the settings file, agent definition files and the files tenawa keeps. For the order in which to use the tools, see [agent-guide.md](agent-guide.md).

- [Calling a tool](#calling-a-tool)
- [The session row](#the-session-row)
- [Tools](#tools)
- [Error codes](#error-codes)
- [Commands](#commands)
- [The settings file](#the-settings-file)
- [Agent definition files](#agent-definition-files)
- [Files](#files)
- [Environment](#environment)

Sample output on this page comes from a test run in an isolated space: `demo` is a stand-in agent and the folders are the test's scratch folders.

## Calling a tool

The same 21 tools are reached three ways:

| Entrance | Caller | Level | Results |
|---|---|---|---|
| Remote MCP (streamable HTTP at the outside address) | a connection: an approved login or a key | `view` or `full` | redacted; hidden sessions do not exist |
| `tenawa mcp` (MCP over standard input and output) | inside caller `stdio` | none: everything | as they are |
| `tenawa <tool> --<key> <value> ...` | inside caller `cli` | none: everything | as they are |

- The input is one JSON object. A key the tool does not know is `invalid_input`. A key given as `null` counts as not given.
- The result is one JSON object. A failure is `{error, message, ...}`: `error` is one of the [27 codes](#error-codes), `message` one sentence (two for `engine_too_old`, whose second says how to upgrade the engine), and some codes carry more fields.
- Over MCP the result is the structured content of the answer (and its text); a failure has the MCP error flag set.
- There are two levels. `view` is the lower one; `full` includes everything `view` can do. A remote MCP connection is listed only the tools of its level.
- How a connection comes to exist, how a key is sent, and how `tenawa mcp` is registered in an agent: [connect.md](connect.md).
- Whether `tenawa <tool>` works from the shell of a client depends on that client's own sandbox, not on tenawa. Seen once per client: the shells of Antigravity IDE and app, Cursor editor, Grok Build, OpenCode and Cursor's terminal agent reached it (the last three after the client's own question); the shells of Codex in the terminal (until its owner allowed leaving the sandbox), of the Codex app and of Antigravity CLI in its default mode did not and answered `server_unreachable`. `tenawa mcp` reached tenawa from every client tried. Before an MCP call, Antigravity IDE, app and CLI, Grok Build and Cursor's terminal agent asked (the last with one approval in the run); Codex (terminal and app) and Cursor's editor did not. For Claude Code and OpenCode what they asked before an MCP call was not recorded. The table with versions and dates is in [agent-guide.md](agent-guide.md#when-the-command-line-is-closed-to-you).
- Every call takes the same path: the tool is found, the level is checked (connections only), the input is checked, the runaway guard counts it, it runs, and it is written to the history however it ends.
- Each call has a time limit (see the table under [Tools](#tools)). When it is reached the answer is `timeout`, and what was already asked of the engine may still happen.

On the command line:

| The key holds | Write |
|---|---|
| text, a word, a number | `--key value` or `--key=value` |
| a flag | `--key` for true, `--key=false` for false |
| a list of texts | the option once per item: `--keys enter --keys esc` |
| a JSON object | `--key '{"a": 1}'` |

A key may be written with `-` instead of `_` (`--screen-token`). `--json '{...}'` gives the whole input as one object; single options win over it. The command prints the JSON object on standard output and exits with `0` for a result and `1` for an error object. (`2` means the word after `tenawa` is neither a command nor a tool.) `tenawa <tool> --help` prints the tool's input.

```text
$ tenawa look --json '{"id": "api", "colour": "red"}'
{
  "error": "invalid_input",
  "message": "Unknown input key `colour`."
}
```

## The session row

Every tool that shows a session shows this row.

| Field | Meaning |
|---|---|
| `id` | The session's address (`t5`). For a session of another computer: `<host>/t5`. |
| `host` | The computer it runs on. |
| `name` | The terminal's name, or `null`. |
| `title` | The terminal's title. |
| `folder` | The program's folder now, or the folder it was started in. |
| `program` | File name of the program in the foreground. |
| `agent` | Name of the agent definition that matches the program, or `null`. |
| `state` | `working`, `blocked`, `error`, `done`, `idle`, `unknown` or `none` (see below). A session that has ended has no row. |
| `wait_kind` | `permission`, `question`, `auth` or `null`. Set only when `state` is `blocked`. |
| `msg` | The agent's one-line status message. |
| `turn` | The turn number: it goes up each time the agent finishes a piece of work. |
| `unseen` | `true` when `state` is `done`. |
| `muted` | Its batched alerts are switched off. |
| `kept` | It is marked to outlive its window. |
| `hidden` | Present only for inside callers: whether it is hidden from connections. |
| `origin` | `captured` (a terminal window that capture turned into a session, or one started with `tenawa run`), `opened` (opened by a tenawa tool), `engine` (already in the engine, for example from the Herdr app; a terminal that was started to show another one through the engine's `attach` is no session and has no row). |
| `parent` | The `id` of the session that started this one, or `null`. For a connection it is also `null` when that session is hidden or ended hidden. |
| `since` | When the service saw the session enter this state (RFC 3339, UTC), or `null` if it was already in it when first seen. |

`state` is what the session's program reported to the engine. The one exception is the first question of an agent that reports no state (below): then tenawa reads the screen.

| `state` | When |
|---|---|
| `working`, `blocked`, `error` | The agent reported it. `blocked` means it waits for a person's answer. |
| `done` | The agent reported that it finished, and nobody has answered since. |
| `idle` | The agent reported `idle`, or it finished and was answered. |
| `unknown` | Nothing is reported, but the program is one an agent definition names, and no first question is on its screen. |
| `none` | Nothing is reported and the program is no known agent (a plain shell, for example). |
| `exited` | The session has ended. It is in no list and nothing can be sent to it. |

A state word the engine sends that is not in this table is passed on as it is and causes no alert.

**An agent that asks its first question without saying so.** Some agents put their first question on the screen (a folder to trust, a login, a consent, a git repository to make) before they report any state. For the agents whose definition knows how that question looks (the built-in `codex`, `devin`, `gemini`, `goose`, `amp`, `aider`, `cline`, `auggie` and `cn`), tenawa reads the visible screen of a session that reports no state, and while the question is on it the row is `blocked`, with `wait_kind` `permission` (a folder to trust), `auth` (a login or a key) or `question` (a consent, or a git question). [`my_turn`](#my_turn) lists it, the alert "needs you" is made, and [`say`](#say) is refused with `needs_answer`, as for any wait. Rules: a state the agent reports always wins (`idle` included); the screen of a session that is hidden is never read; at most 8 screens are read per call, and a session that was not read keeps what was found last; nothing of the screen is kept. A question that stays on the screen after it was answered is not a wait: a pattern names the line that shows the question open (the selected choice, or the prompt as the last line of the screen), so once the program has drawn something else it no longer matches. That was checked against captured screens for Devin, Cline, Augment, Codex and Gemini, and against screens made up for Aider, Amp, `cn` and Goose, which no program was seen to print. Gemini CLI does not clear its screen when its trust question is answered: it restarts and draws its sign-in question below the old trust box, which stays (seen with the real program on 2026-12-21), so its two tables also say how near the end of the screen the question must be (`tail_lines`), and the sign-in question reads as `auth`, not as the answered trust question. The sign-in screens of `codex`, `devin` and `gemini` (a signed-out computer shows them before any trust question) are read as `auth` as well; what any of the three shows once a login is answered was not seen, so after a login the old screen can read as a wait for a while if the program prints little below it. The alert comes when the watcher next looks at the sessions, which is at most 30 seconds after the question appeared. While a person moves the selection in a full-screen question (the arrow on another choice, a toggle switched), the pattern does not match: for that time the session is shown as `unknown` and [`say`](#say) is not refused. What is not caught stays `unknown`: Claude Code's first-run notice, `droid` and `vibe` (no screen was seen), `cursor-agent`, `kiro` and `kilo` (what their screen looks like after the answer was not seen, so an answered question could not be told from an open one), and `copilot`, `crush` and `pi`, which report `idle` while they ask. So after you start such an agent in a new folder, `look` at the session, and if the screen asks, answer it with [`press`](#press). A login question is not one `press` can answer: the owner has to log in.

**A session that has ended.** What a tool answers for it depends on whether the engine still has its record: `not_running` while it has, `not_found` once the record is gone. The record of a captured window's session, and of one started with `tenawa run`, is removed from the engine when the session ends: by the process that held its window, within a second or a few, or else by the service's next round. So a tool that names such a session answers `not_found`. Records of other ended sessions stay as the engine keeps them. For a connection, a session that ended hidden answers `not_found` in either case, as a hidden one does.

**`id` as an input.** Give the address, `<host>/<address>`, or the session's name. An exact address is matched before names. Names are compared exactly; upper and lower case count. No match is `not_found`; a name that matches several sessions is `ambiguous`, with the matching rows in `candidates`.

**`screen_token`.** 16 hexadecimal characters made from the text of the visible screen (blank lines at the end and blanks at the ends of lines do not count) and from a secret key of the computer the session lives on (the file [`screen-key`](#files)). On that computer the same screen gives the same token, across calls, entrances and restarts of the service; one changed character gives another token, and so does the same screen on another computer. The token is made from the screen as it is, before redaction. Because of the key, nobody outside that computer can work a token out, also not from a guess at the redacted text: use the token you were given. When the key file holds no key, `look`, `press` and a `say` with a token answer `internal`, and `my_turn` lists the session with `screen` and `screen_token` as `null`.

## Tools

| Tool | Level | Counted by the runaway guard as | Time limit |
|---|---|---|---|
| [`overview`](#overview) | `view` | not counted | 30 s |
| [`my_turn`](#my_turn) | `view` | not counted (a call with `wait` is limited in number: see the tool) | 30 s; with `wait`: `wait` + 30 s |
| [`look`](#look) | `view` | not counted | 30 s |
| [`whats_new`](#whats_new) | `view` | not counted | 30 s |
| [`history`](#history) | `view` | not counted | 30 s |
| [`find_conversations`](#find_conversations) | `view` | not counted | 30 s |
| [`accounts`](#accounts) | `view` | not counted | 30 s |
| [`engine_functions`](#engine_functions) | `view` | not counted | 30 s |
| [`alert_targets`](#alert_targets) | `view` for `list`, `full` for `add`, `remove`, `test` | a change, except `list` | 120 s |
| [`say`](#say) | `full` | a change | 90 s |
| [`press`](#press) | `full` | a change | 90 s |
| [`stop_turn`](#stop_turn) | `full` | a change | 90 s |
| [`mute`](#mute) | `full` | a change | 30 s |
| [`keep_alive`](#keep_alive) | `full` | a change | 30 s |
| [`start_session`](#start_session) | `full` | a change and a launch | 60 s |
| [`open_terminal`](#open_terminal) | `full` | a change and a launch | 75 s |
| [`new_project`](#new_project) | `full` | a change and a launch | 60 s |
| [`new_branch`](#new_branch) | `full` | a change and a launch | 400 s |
| [`end_session`](#end_session) | `full` | a change | 90 s |
| [`engine_call`](#engine_call) | `full` | a change | 200 s |
| [`file_link`](#file_link) | `full` | a change | 30 s |

In the input tables, a key without "required" may be left out. Errors any tool can return are under [Error codes](#error-codes); each tool lists only its own.

**Hints in the tool list.** Every tool in the MCP tool list, at the remote address and over `tenawa mcp` alike, carries three hints: `readOnlyHint`, `destructiveHint` and `openWorldHint` (each true or false; no title and no idempotent hint). They are worked out for what the caller may do with the tool: a tool is read-only when every use that caller may make of it only reads. That is why `alert_targets` is read-only in the list of a `view` connection, which may only list, and not in the list of a `full` connection or over `tenawa mcp`.

| Tool | Read-only | May be hard to undo | May reach outside |
|---|---|---|---|
| `overview`, `my_turn`, `look`, `whats_new`, `history`, `find_conversations`, `engine_functions` | yes | no | no |
| `accounts` | yes | no | yes: it reads the address `limits_url` of the settings, when there is one |
| `alert_targets`, for a `view` connection (it may only list) | yes | no | no |
| `alert_targets`, for a `full` connection and over `tenawa mcp` | no | yes: `remove` deletes a target | yes: `add` and `test` may send to an outside address |
| `say`, `press`, `start_session`, `open_terminal`, `new_project`, `new_branch`, `engine_call` | no | yes | yes |
| `stop_turn` | no | yes: it cuts off what the agent was doing | no |
| `end_session` | no | yes | no |
| `keep_alive` | no | yes: turned off, it lets a captured session whose window is gone end at the next tidy | no |
| `mute` | no | no | no |
| `file_link` (a `view` connection is not offered it) | no | no | yes: it hands out an address from which a file leaves this computer or by which a file comes in |

"Read-only" means that no session, no engine state and no setting changes. The one line the call leaves in the history, and the place `whats_new` keeps for each connection, do not count. `engine_call` is marked hard to undo because it may call any function of the engine, and `open_terminal` because a shell, with or without a `command`, can do anything.

The hints are hints, no gate. Whether an app asks its user before it calls a tool is the app's choice; what stops a call is the level check, and a hidden session stays absent for every outside caller whatever an app does. A read-only hint can let an app call `look` and `my_turn`, which read the screens of your sessions, without asking each time. On 2026-11-21 three real apps were seen once each with a build that sends these hints, at the level `full`: Claude asked before every call, reads included; ChatGPT only before ending a session; Grok Bot before none. Whether an app asks is decided by the app. The hints themselves are covered by automatic tests.

The three tools that start an agent (`start_session`, `new_project`, `new_branch`) guess nothing: they answer `invalid_input` when no start mode is settled (no setting `start_mode`, and for `start_session` no `bypass`) or when no agent is settled (no `agent` and no setting `default_agent`). The message names the ways out: `agent` in the call (and `bypass`, which only `start_session` takes), or `tenawa setup --start-mode ask|bypass` and `tenawa setup --default-agent <name>`, which write the two settings.

**Which tools work on Windows, and the gate that keeps to them (on Windows only these can be used; built).** The service of Windows (`tenawa serve`, run in a window that stays open or started without one with `--detach`, at the ordinary integrity level only) serves this computer only. Its entrance for apps is the one of macOS and Linux, on `127.0.0.1` only; a connection made there is held to its level and to this table. An outside address there is one that `tenawa setup` turns on with Tailscale's Funnel, or one you write yourself (no Cloudflare tunnel); this was run with a stand-in for Tailscale only. (The entrance and the alerts there ran with the real program on a Windows runner, runs 51328963499, 51347531094 and 51374854756, 2026-12-23; the Windows job of the first failed in one unit test, the later two succeeded; `mute` and the `remove` and `test` actions of `alert_targets` there are shown by tests with a stand-in engine only. Not run on a person's Windows computer, and not with a real chat app.) Its tool calls go through a gate in the one path every call takes (the dispatcher of `tenawa-tools`): a table of tools and actions (`WINDOWS_TOOLS` in `crates/tenawa-core/src/tools.rs`: the reading ones `overview`, `my_turn`, `look`, `whats_new`, `history`, `find_conversations`, `engine_functions`, `alert_targets` with `list` and `file_link` with `status`, and, since 2026-12-22, the ones that write to a session that is there or end it: `say`, `press`, `stop_turn`, `keep_alive`, `end_session`, and the ones that start a session: `start_session`, `open_terminal`, `new_project`, `new_branch`, and, with the entrance and the alerts, `mute` and `alert_targets` with `add`, `remove` and `test`) lets those calls through, and every other call is refused with `unsupported` before the engine is asked anything. Not in the table: `accounts` (it sends a request to an outside address), `engine_call` (it calls any engine function by name) and the other actions of `file_link`. An `alert_targets` `add` of kind `channel` is refused too: there is no meeting on Windows for a `tenawa mcp --channel` to wait at. `hide` and `unhide` are commands, not tools, and work: they only change tenawa's own marks. The command line reaches the service over a pipe that only your account can open; the stdio MCP entrance (`tenawa mcp`) lists, on Windows, only the tools that the table allows whole (eighteen; `file_link` is not listed, because file transfer is not offered on Windows and over stdio nothing of `file_link` works on any system; there is no second list), and a tool that is not listed is refused with `unsupported` when it is called by name. The command line does not cut its commands: a tool that is not in the table is still a command there, and the service answers it with `unsupported`, in words that say it is Windows. On every other system the list is the whole list. What was seen before the five writing tools were added (those five have been run on a Windows runner of the check job, first in run 51018236696, 2026-12-22, against sessions of the test space; of them only `say` has been run on a person's Windows, once, 2026-12-27; the four tools that start a session, added after them, are described in the next part): on a Windows runner of the check job (run 50100158028, 2026-12-18) the service answered `overview`, `look` and `status` (`whats_new`, `history`, `find_conversations`, `engine_functions` and `my_turn` beyond its answer when no service runs were not run there), and `say` was refused with `unsupported` through the stdio server with the session's screen unchanged; in a second run (run 50113806096) `say` and `press` through the command line were refused with `unsupported` with the screen unchanged (`press` was given the screen token of a `look`, because the input check answers before the gate of Windows does). Macs and Linux computers are not affected.

**Starting a session on Windows** (built, and tested against a stand-in engine. The four tools were also run on a Windows runner of the check job, runs 51194727458, 2026-12-22, and 51205016144, 2026-12-23, by the real program with stand-in programs and sessions of the test space: `open_terminal` typed its command and it ran; a stand-in agent started as a `.exe` and as a batch file got no prompt at the start, and a prompt said afterwards arrived as typed text and was no command; `args` with a character of the command prompt were refused for a program and others arrived exact; a batch file that ended at once was a failed start and left no session; `new_project` and `new_branch` made their folders, and a name outside the root was refused; past conversations were found under the profile folder. In the first of the two the test of the session-folder rule for batch files did not reach its question; in the second it did: with the variable set, a program that the batch file called by name ran from the search path the batch file named, not from the session folder, where a program of the same name lay. On a person's Windows only `start_session` has run, once, with a `cmd.exe` definition and the real engine, 2026-12-27; none with a real agent):

- There is no launcher there. tenawa finds the program in the folders of the service's `PATH` (only folders written as full paths, never the current folder), in each folder as `.exe`, then `.cmd`, then `.bat`, and hands the engine the full path. A definition that names a program with a folder must name a full path. When nothing is found, nothing is started: `engine_error`, "it is not on the service's search path".
- What that program then calls by name itself (an npm command calls `node`) is looked for on the `PATH` of the terminal, which the engine decides: it may not hold every folder of the service's `PATH`, or even of the engine's own. On a Windows runner a folder that was on the engine's `PATH` was not on the terminal's (run 51205016144, one runner image). So put what an agent calls by name on the search path that Windows itself gives a new terminal (the `Path` variable of your account or of the system), not only on the path of the window that started the service or the engine; that this is enough has not been tried.
- **The prompt is never part of the command line**, for any program: `prompt_sent` is `false` for `start_session`, `new_project` and `new_branch`, as for an agent that takes no prompt at its start. Look at the screen and send it with `say`. The reason: an `.exe` can be a stand-in that hands its arguments to the command prompt, which would read your words as commands, and tenawa cannot see that from the file.
- **`args`** are refused (`invalid_input`, nothing is started) for an agent whose program is a `.cmd` or `.bat` file (as npm installs commands). For any other program they are refused when one of them holds `&`, `|`, `<`, `>`, `^`, `%`, `!`, a double quote or a line break, and are otherwise passed unchanged.
- A `.cmd` or `.bat` program whose definition's fixed arguments or whose path holds one of those characters is not started. Such a run gets the variable `NoDefaultCurrentDirectoryInExePath=1`, so that a name the file calls is not taken from the session's folder first; what it starts inherits the variable. A batch file that ends within two seconds with another code than 0 is a failed start. A limit: an `.exe` that is itself a stand-in in front of a script receives the definition's fixed arguments, and tenawa cannot see through it.
- **The path of the repository of `new_branch`**, and of the work folder it would get beside it, must hold none of those characters either (a space is fine), because git gets that path as an argument; otherwise nothing is made.
- When the engine refuses to start a program that tenawa found, words of the engine that name the program's folder are not passed on: the answer names the program only.
- **The `branch` of `new_branch`** is refused (`invalid_input`, nothing is run) when it holds one of the same characters (`&`, `|`, `<`, `>`, `^`, `%`, `!`, a double quote or a line break), because the name is an argument on git's command line.
- **Folders** you name (`folder`, `root`, `repo`) must start with a drive letter and `:\` or `:/`, or be `~` or `~/…`. A path that starts with two separators (`\\server\share`, `//server/share`, `\\?\…`, `\\.\…`), also after `~/`, is refused before it is looked at, because looking at a share of another computer can sign in to it with your account. This refuses only what is written as a share: a mapped drive letter, a link inside an accepted folder that leads to a share, and a share that is itself on the service's `PATH` are still looked at. `C:name` and paths without a drive are refused too.
- This is about starting a program. It is no barrier against a `full` connection, which can open a shell with `open_terminal` and type into it with `say`, as on macOS and Linux.
- `open_terminal` types its `command` into the engine's shell as `say` does; where that shell is PowerShell, the line is saved in PowerShell's history like a typed one.
- The home folder is `USERPROFILE`. A name of `new_project`, and what follows `~/`, must be folder names: no `:`, no device name (`NUL`, `CON`, `COM1` and the like), none ending in a dot or a space, and a `name` holds no `\` or `/`.
- `new_branch` runs the `git.exe` found on the service's `PATH`.
- The start mode and the default agent are lines of the settings file, written by `tenawa setup --start-mode` and `--default-agent` or by hand.
- An agent installed by npm may not be recognized as that agent: the engine names the interpreter (`node`) and the path of its script, and a definition has to list the script's file name in `programs`.

### overview

List the sessions with the state each one reports, say which computers answered, and count the sessions per state. When sessions are `blocked`, [`my_turn`](#my_turn) shows what each one asks.

| Input | Value |
|---|---|
| `host` | Only this computer. Left out: every computer. |
| `state` | Only sessions in this state: `working`, `blocked`, `error`, `done`, `idle`, `unknown` or `none`. |
| `query` | Only sessions whose name, folder, title or program contains this text (case is ignored). Up to 200 characters. |
| `scope` | `agents` (the default): sessions running an agent. `all`: every session, plain terminals too. |

Result: `{hosts: [{host, connected, message?}], sessions: [row], counts: {working, blocked, error, done, idle, unknown, none}}`. A computer that cannot be reached is in `hosts` with `connected: false` and a `message`; the rest of the answer is still there.

A terminal that was started to show another one through the engine's `attach` (`hc attach <address>`, as a viewing pane of the Herdr app is) is no session: it is in no list and no count, whatever `scope` says, and `look` answers `not_found` for it, also after it has ended. This follows how the terminal was started, so it holds as long as the terminal lives, and it holds after the viewing ends and a plain shell is left in the pane: a program started in that shell later is not seen either, and no alert comes. Open a new pane to work in. A pane in which you typed `hc attach` by hand is a shell session like any other.

Own errors: `host_unknown`.

### my_turn

Show what needs the owner now, and, with `wait`, keep the call open until something new does.

| Input | Value |
|---|---|
| `wait` | Keep watch for this many seconds, 1 to 50. The call answers as soon as a session starts to wait for the owner that `after` does not name, or when the time is over. Left out: the answer is the one of now, as ever. |
| `after` | The `mark` of an earlier answer, unchanged (up to 3401 characters). The sessions it names do not end the wait. Anything that is not a mark this tool wrote is `invalid_input`. |

Result: `{hosts, waiting: [row + screen + screen_token], finished: [row], mark}`, and `woke: [row]` when `wait` was given. `waiting` holds the sessions that are `blocked` or `error`, the longest wait first, each with the bottom 40 lines of its screen; `screen` and `screen_token` are `null` when the screen cannot be read at that moment. `finished` holds the sessions that are `done`. It covers every computer.

**Keeping watch.** With `wait` the call reads the sessions again every 2 seconds. If the connection is revoked while the call is held (or this computer becomes a joined one, or the entrance is switched off), the call is answered `unauthorized` (the entrance asks again every 2 seconds, and once more when the answer is ready), whatever a session did meanwhile; the call itself is not cut. It ends at once when a session waits for the owner that is new to the caller, and otherwise when the time is over, with the answer an ordinary call gives (`woke` is then `[]`, unless a session began to wait since the last reading: the reading made when the time is over names it in `woke`; that is no failure and no `timeout`). `woke` and `mark` always come from one reading, so every waiting session that `mark` names and `after` did not is in `woke`. A session is new when it is `blocked` or `error`, has no parent, is not hidden, and its mark is not in `after`: the rule of the alerts, judged on what an outside caller can see. The one difference: a session that a hidden session started has no parent for an outside caller, so it ends a watch (for every caller, an inside one too) although no alert is made for it. The mark of a session is made from its computer, its id and the moment its computer saw it enter its state. Marks are only compared for equality, never as times, so a joined computer whose clock is set differently is not missed, and a session that was already waiting when tenawa first saw it is reported once. A session that is answered and then stops at another question is reported again. After a restart of the service the sessions that already waited are reported once more. `mark` names the sessions that wait now (text like `m.0123456789abcdef`; `m` when none; at most 200 sessions are named, the first in the order of these hexadecimal names (not of the sessions' own names), the same ones from call to call while the same sessions wait; a waiting session beyond that bound is still in `waiting` but ends no watch, so while more than 200 sessions wait such a session may never be told by a watch); give it back as `after` to hear only about what is new. `woke` lists the sessions that ended the wait. A hidden session ends nobody's wait (an inside caller's `waiting` still lists it, but it is in neither `woke` nor `mark`), and neither does one whose computer cannot say right now whether it is hidden. A computer that cannot be reached while the call watches is not a failure: the call goes on and ends with what an ordinary call would then answer (`hosts` says which computers answered; when none does, that error). When no computer answers at the first reading, the call fails at once, as an ordinary call does.

What a watch costs: it is one call held open, so one step of the app's work for each call, and one line in the history for each call. Keep watching only as long as it is wanted. Over the remote address a connection may hold two such calls open at once, and all outside callers together sixteen; the next one answers `slow_down` with `retry_after_s` and does not wait. Inside callers are not counted. The longest call is `wait` + 30 s, and the answer after the wait is made within 25 s: a screen that could not be read by then is `null`. A call without `wait` takes at most 30 s, as before. On the command line this is `tenawa my_turn --wait 50 --after <mark>`.

Own errors: `invalid_input` (`wait` outside 1 to 50, an `after` that is not a mark), `slow_down`.

The bottom of the screen of a session that waits is where the session shows what it asks and which choices it offers. That is what an assistant is told to pass on: the instructions both entrances give a connected assistant (see [`agent-guide.md`](agent-guide.md#look-then-act)) say to use this tool when the owner asks what is running or whether anything waits, also without the name tenawa, and, when a session waits, to tell the owner without being asked which session asks what and which choices its screen offers, and to ask for their answer.

### look

Show one session: its row, the bottom lines of its screen and a `screen_token`. Looking does not mark the session as seen.

| Input | Value |
|---|---|
| `id` | Required. The session. |
| `lines` | How many lines from the bottom, 1 to 400 (default 80). More than the screen holds reaches into the history above it. |

Result: the row, plus `screen` and `screen_token`. The token always names the whole visible screen, however many lines were asked for.

### whats_new

Fetch alerts.

| Input | Value |
|---|---|
| `cursor` | The cursor a previous call returned. |
| `limit` | At most this many alerts, 1 to 200 (default 50). |

Result: `{alerts, cursor}`. With a cursor: the alerts after it, oldest first. Without one: the newest of the last 24 hours. An alert of a computer that could not be reached when it was due comes first in a later answer, so its `seq` can be below the cursor.

An alert is `{seq, at, kind, wait_kind, id, host, name, title, msg, turn, reminder, after_restart}`. `kind` is `needs_you`, `error`, `done` or `exited`; `seq` goes up by one per alert. `name` is one line: control characters in a session's name become blanks, it is cut at 300 characters, and it is `null` when nothing is left. An alert carries no screen text. Alerts are kept for 30 days. While a session is muted it makes no `done` and no `exited` (see [`mute`](#mute)), so none from that time is here. An alert made before the mute is here like any other.

An `exited` alert does not always mean that the session is gone. One is also made when a session that was working or waiting stops reporting any state while it is still there, as an agent does that ended and left its shell behind. Claude Code does that for a moment right after its question about trusting a folder is answered: the alert is written down, and the session goes on working. An alert target is sent only what still holds when the batch goes out; this tool gives every alert as it was written down. Before you take an `exited` for the end of a session, see whether [`overview`](#overview) still lists it.

`after_restart: true` marks an alert that was made again because the service started: every watched session that waits for an answer at that moment is alerted again, so one wait can be here more than once.

For a connection, the alerts about hidden sessions are left out, and so are the alerts about sessions that ended hidden. The alerts are the main computer's: on a joined computer this tool is answered by the main computer (`main_unreachable` when it cannot be reached). It reads tenawa's own files, so it answers while the engine is down.

### history

Show the recorded tool calls, newest first.

| Input | Value |
|---|---|
| `since` | Only calls at or after this time (like `2026-03-01T10:00:00Z`). |
| `limit` | At most this many calls, 1 to 500 (default 50). |
| `tool` | Only calls of this tool. |
| `caller` | Only calls by this caller: a connection's name, `cli` or `stdio`. |

Result: `{count, entries}`. An entry is `{at, caller, caller_kind, tool, host, session, ok, error, ms}`, and `kind` when there is one: when the call failed because the engine refused it and the engine gave a word for it (`blocked`, `not_found`, `status_mismatch`, ...), that word is on the line, only if it is 1 to 40 characters of lower-case letters, digits and underscore. It is a word of the engine's fixed vocabulary, or, for a start that failed before the engine ran the program, one of three fixed words of tenawa's own (`program_not_found`: the launcher ended with code 127, which means the program, or an interpreter it needs (the one named on its first line, such as `node`), was not found on the engine's search path, often because it is on the search path of the person's own shell only (a program that itself ends with 127 at once gives the same word); `program_not_runnable`: what it found cannot be run; `engine_answer_unreadable`: the engine's answer about a short program tenawa had it run could not be read). It is never a sentence (the history still holds no text), and it is on the line only; an error a caller gets never carries it. A call handed to another computer, and any other error tenawa made itself, have none. A caller sees the word on the lines it may see at all, so a line about a hidden session is as absent with its word as without: `caller_kind` is `connection`, `cli` or `stdio`; `caller` is the connection's name, or `cli` / `stdio` (from a joined computer: `<host>:cli`); `error` is the error code or `null`; `ms` is how long the call took, and a connection gets a number only on its own calls (`null` on every other line, the field stays; a line is the connection's own when its caller name and kind are the connection's). `session` is the session the call was aimed at, and it is there only when a session was found: a name or address that matched nothing is not written down. So a line of `engine_call` names a session only when the function takes a `terminal`, the argument was an address (not a name) and the engine answered. A line of an `alert_targets` `test` of a `terminal` target names one only when that session runs or its finished record is still in the engine. Such a line otherwise names the computer alone. The text that was sent, screen text and secrets are never in it.

The history is the one of the computer that received the call; a connection always gets the main computer's. For a connection, the lines about hidden sessions are left out, and so are the lines about sessions that ended hidden. Also left out are the lines of calls that your own command line, an agent on your own computer or a joined computer only read: `overview`, `my_turn`, `look`, `whats_new`, `history`, `find_conversations`, `accounts` and `engine_functions`. What those callers did (sent text, pressed keys, started or ended a session, called `engine_call`, used `alert_targets`) and the calls of the other connections stay, each of them with `ms` as `null`. `count`, `limit` and the filters count only the lines the connection may see. Your own command line, and any agent that runs on your own computers, read everything, with every `ms` a number. A removed connection's name that a new connection takes again makes the old lines of that name count as its own, so it gets their `ms`.

What this does not promise: that a connection gets the same answer whether a session is hidden or not. The time of a line is when its call started, and it is not changed. So when your own agent reads and then does something, the time of what it did includes how long the read took, hidden screens too, and it cannot be told from the time the agent or you spent thinking; how fast such lines come is shown in the same way. See [security.md](security.md).

It reads tenawa's own files, so it answers while the engine is down. Entries are kept for 30 days.

### find_conversations

Find past conversations of the agents in which a text was said by the user or by the agent, newest first.

| Input | Value |
|---|---|
| `query` | Required. The text to find, 1 to 200 characters. Case, Unicode form and the kind of whitespace are ignored. |
| `host` | Only this computer. Left out: every computer. |
| `agent` | Only conversations of this agent (`claude`, `codex`, or a user-defined one). Left out: every agent that keeps logs. |
| `since` | Only conversations that went on after this: a span back from now like `7d` (`m`, `h`, `d`, `w`), a date like `2026-03-01` (UTC), or a time like `2026-03-01T10:00:00Z`. |
| `limit` | At most this many conversations, 1 to 100 (default 20). |

Result: `{results: [{host, agent, session_id, folder, started_at, updated_at, first_prompt, snippet}], hosts: [{host, ok, count?, partial?}]}`. A computer that could not be searched is listed with `ok: false`; one whose search is not complete has `partial: true`: it ran out of time, or the log folder of one of its agents could not be read and was passed over (what the other agents' logs held is in the result). The line does not say which of the two it was. A computer none of whose agents' log folders could be read is listed with `ok: false`. The account folder and the log file are never in a result.

What is searched is what was said: the user's prompts and the agent's replies, not tool calls or their output, and not what the agent's program wrote into the conversation by itself (the instruction files Codex reads, for example). `first_prompt` is the first thing the user said, not such a text. tenawa knows these texts by their shape (a text that opens with a tag and ends by closing one, or Codex's block of instruction files), so a shape that a later version of an agent writes can slip through, and a text that you typed in that shape is left out. A text that opens with a tag but does not end by closing one (`<div> does not close`) is what a person said. Hiding does not apply here: what was said in a session that is hidden now is found like the rest. The search reads the agents' log files, so it answers while the engine is down.

**Give `agent` and `since` when you can.** Each computer has 20 seconds for a search. It puts the log files of all agents in one line, last written first, and reads that line until it has `limit` results, so the file written last is read first, whichever agent it belongs to. Without `agent` and `since`, on a computer with 8.5 GB of agent logs, it used the 20 seconds every time and answered `partial: true`; with both, the same search took 11 ms. `partial: true` means that older conversations were not reached, or that the logs of one agent could not be read, not that the search failed.

Own errors: `search_failed` (every computer failed), `unknown_agent`, `unsupported` (the definition of `agent` names no log format tenawa can read).

### accounts

Show the account limits of the agents.

| Input | Value |
|---|---|
| `host` | Only this computer. Left out: every computer. |

Result, without the setting `limits_url`: `{accounts: [{host, agent, account?, limits?, status}], as_of, source: "direct"}`, one row per computer and agent whose definition names a way to read limits; `status` is `ok` when limits could be read and `unknown` when not. Limits are read for Codex only (the last values it wrote to its own logs); for Claude Code the status is always `unknown`.

Result, with `limits_url` set: `{accounts: <the JSON that address returned, unchanged>, as_of, source: "url"}`, whatever `host` says.

It answers while the engine is down.

Own errors: `limits_unavailable` (the address did not answer, or not with JSON).

### engine_functions

List the functions of the engine.

| Input | Value |
|---|---|
| `query` | Only functions whose name or description contains this text (case is ignored). |
| `host` | The computer whose engine to ask. Left out: the one that received the request. |

Result: `{host, functions: [{function, about, args: [{name, required}], changes, excluded?}]}`. `changes` says whether the function changes something (a function tenawa does not know counts as changing). `excluded`, when present, says why `engine_call` refuses the function.

### alert_targets

Where alerts are sent.

| Input | Value |
|---|---|
| `action` | Required. `list`, `add`, `remove` or `test`. |
| `kind` | For `add`: `webhook`, `terminal` or `channel`. |
| `value` | For `add`: the webhook address (`http://` or `https://`), the session alerts are typed into (its id, `<host>/<id>` or its name), or the name of a channel (up to 32 letters, digits, `-` and `_`, the first a letter or a digit; it is shown in full, so a value that looks like a key is refused). |
| `key` | For `add` of a webhook: sent as `Authorization: Bearer`. It is stored and never shown again. A `key` is taken only for an `https://` address, or for an `http://` address on this computer (`localhost`, `127.0.0.0/8`, `::1`); for any other `http://` address the call is `invalid_input`, because the key would travel unencrypted. |
| `kinds` | For `add`: the alert kinds this target gets: `needs_you`, `error`, `done`, `exited`. Left out for a new target: `needs_you` and `error` (the setting `default_kinds`). A `channel` target takes only `needs_you` and `error`: `done` or `exited` is `invalid_input`, and a new one gets those two whatever `default_kinds` says. |
| `target_id` | For `remove` and `test`: the target. |

Results:

- `list`: `{targets: [target]}`.
- `add`: `{target, created, note}`. `note` says which kinds are on and how to change them. Adding the same kind and value again changes only `kinds` and `key`, and `created` is `false`.
- `remove`: `{removed}`.
- `test`: `{target_id, ok, error?}`. It sends one message marked as a test; nothing goes into the alert ledger.

A target is `{target_id, kind, value_shown, kinds, has_key, added_at, added_by, last_ok_at, last_error}`. `value_shown` is, for a webhook, its host name, `…` and the last 4 characters, with `http://` in front when the address is not encrypted (`http://hooks.example…abcd`); for a terminal, the session's id; for a channel, its name. `last_error` is `refused`, `http_4xx`, `http_5xx`, `timeout`, `unreachable`, `blocked`, `gone`, `failed` or `null`.

A webhook gets each delivery as an HTTP POST with a JSON body of this shape: `{source: "tenawa", sent_at, alerts: [alert], text, connect}`. `alerts` holds alerts as `whats_new` returns them, `text` one line per alert in the language of the settings, and `connect` the remote MCP address or `null`. The body is redacted like every result that leaves the computer.

Parse `alerts`, not `text`: `text` is written for a person. Its line is `<kind> (<wait kind>) · <name> · <host>/<id>: <msg>`, and the kind in it is a reading word, not the wire word: `needs you`, `error`, `done`, `exited`, and with the language `ko` `답 필요`, `오류`, `끝남`, `꺼짐` (wait kinds `권한`, `질문`, `로그인`, with no space before the bracket). A line can start with the mark `[reminder] ` or `[after restart] ` (`[다시 알림] `, `[재시작 뒤] `). The line typed into a `terminal` target is the same line behind the tag `[tenawa alert]` (`[tenawa 알림]`). The test message is `[tenawa test] This is a test message. Nothing needs you.` (`[tenawa 시험] 시험 알림입니다. 답할 것은 없습니다.`). An answer with a 2xx status within 10 seconds (setting `webhook_timeout_s`) counts as delivered.

A new target gets the alerts made after it was added. A session that already waits at that moment is not told to it.

A `channel` target is handed the same lines as a `terminal` target (see [agent-guide.md](agent-guide.md)), through the `tenawa mcp --channel <name>` that waits under its name on the main computer (an agent started outside the engine; see [connect.md](connect.md)). The line carries the alert kind, the wait kind, the name, `<host>/<id>` and the one-line message the session reported, not the session's title, and it is not redacted. For this kind `last_ok_at` says that the text was written to the agent, not that anyone read it, and the same alert can arrive twice, with nothing in the line to tell the repeat (it has no `seq`). Alerts about hidden sessions are not handed over, as for every target. With no bridge attached under the name, or an attached bridge that did not ask again within the wait (at most 5 seconds), a delivery, a `test` as well, fails as `unreachable`; a text that was handed over and not confirmed within 10 seconds fails as `timeout`; an alert for it is tried again in both cases. An agent that was not started to take such events drops them without a sound, and the bridge still counts the write as done: send a `test` and keep another target beside this one. Seen with Claude Code 2.1.332 (a preview feature of it) on one Mac on 2026-11-26 and 2026-11-27, in a separate test instance: the line showed as `← <server name>: <line>` and started a turn; it did not work, and the target still said `ok`, when the maker's option was missing or `DISABLE_TELEMETRY=1` was set in Claude Code's environment. What was seen and what was not tried is in [connect.md](connect.md).

The targets are the main computer's: on a joined computer this tool is answered by the main computer. For a connection, a `terminal` target whose session is hidden, or ended hidden, does not exist. `list` answers while the engine is down.

Own errors: `not_found` (`test` with a `target_id` that does not exist).

### say

Send text to a session, followed by Enter. The text goes in exactly as given. It is typed into the program like a line of yours, so a shell may keep it in its history: on Windows, a line sent into a PowerShell session was seen saved in PowerShell's history file (once, Windows PowerShell on a GitHub runner). Do not send a secret this way.

| Input | Value |
|---|---|
| `id` | Required. The session. |
| `text` | Required. 1 to 20,000 characters. |
| `force` | Send even though the session is `blocked` (it waits for an answer). A `screen_token` is then required. |
| `screen_token` | The token of the screen you saw. Nothing is sent when the screen is another one now. |

The first rule that applies decides:

1. The session has ended: `not_running`, or `not_found` when its record has left the engine ([the session row](#the-session-row)).
2. It is `blocked` and `force` is not set: `needs_answer`.
3. It is `blocked`, `force` is set, and there is no `screen_token`: `invalid_input`.
4. A `screen_token` was given (for any state) and the screen is another one now: `screen_changed`. Nothing is sent.
5. Otherwise the text and Enter are sent.

Result: `{ok, id, state_after, seen_marked}`. `state_after` is the state read right after the sending, or `null` when the state could not be read at that moment. `seen_marked` is `false` when the session could not be marked as seen. In both cases the sending still happened: look at the session before you send anything again.

How long it takes is the engine's doing: tenawa's own steps take tens of milliseconds, and the rest is the engine's send, which answers only once it knows whether the program started to work. The two figures that follow were measured in the tests, with stand-in programs, not with real agents. A program that reports no state, or that starts to work, was answered within about a second. A stand-in that reports a state and then does not start to work was answered after about 5 seconds.

Own errors: `needs_answer`, `screen_changed` (with `screen` and a new `screen_token`), `not_running`.

### press

Press keys in a session, in the given order.

| Input | Value |
|---|---|
| `id` | Required. The session. |
| `keys` | Required. 1 to 20 keys: `enter`, `esc`, `up`, `down`, `left`, `right`, `tab`, `shift+tab`, `space`, `backspace`, `ctrl+c`, `ctrl+u`, or one character that a single key types: a letter, a digit, or one of `` ` - = [ ] \ ; ' , . / ``. |
| `screen_token` | Required. The token of the screen you saw (from `look` or `my_turn`). |

The screen is read again right before pressing. If it is not the one the token names, the answer is `screen_changed` and no key is pressed. While a spinner or a clock is animating on the screen, the token changes with every frame, so `press` can answer `screen_changed` for that reason alone (seen once, on the spinner screen of Qwen Code 0.22.0, 2026-12-17, in terminal output only): read the screen in the refusal and press again with its new token. A capital letter is pressed as that capital. A character that no single key types (`?`, `:`) and a name outside the list are `invalid_input`.

Result: as for `say`.

Own errors: `screen_changed` (with `screen` and a new `screen_token`), `not_running`.

### stop_turn

Stop what a session is doing right now, without ending it. The engine presses its stop key once; nothing harder is tried.

| Input | Value |
|---|---|
| `id` | Required. The session. |

Result: as for `say`, plus `outcome`: the engine's word for what it then saw, such as `stopped`, `exited`, `still_working` or `unknown`.

Own errors: `not_running`.

### mute

Switch the batched alerts (`done`, `exited`) of one session off or on. `needs_you` and `error` are not affected. A mute ends with the session.

While a session is muted its `done` and `exited` are not made at all: nothing is sent, nothing enters the alert ledger, and `whats_new` shows nothing of them. A session that is muted when it ends leaves no `exited`. When the mute ends, alerts start again with what happens from then on; nothing is made up for the time before. An alert that was made before the mute and is still waiting to be sent is left out of what is sent, and stays in the ledger.

| Input | Value |
|---|---|
| `id` | Required. The session. |
| `on` | Required. `true` mutes, `false` ends the mute. |

Result: `{id, muted}`. Own errors: `not_running`.

### keep_alive

Keep a captured session when its terminal window goes away, or let it end with its window again. For a session that was not captured this changes only the `kept` it shows.

| Input | Value |
|---|---|
| `id` | Required. The session. |
| `on` | Required. `true` keeps the session, `false` ends the keeping. |

Result: `{id, kept}`. Own errors: `not_running`.

### start_session

Start an agent in a folder.

| Input | Value |
|---|---|
| `host` | The computer to start it on. Left out: the one that received the request. |
| `folder` | Required. A full path, or `~/…` for the home folder of that computer. It must exist. |
| `agent` | The agent definition's name. Left out: the setting `default_agent`. |
| `prompt` | The first instruction for the agent, up to 100,000 characters. It is handed over at the start only when the agent's definition takes it there: then as one argument, unchanged, and no shell reads it. The built-ins `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` take only a prompt of two or more words there, and not one whose first word is the name of one of its program's subcommands or starts with `-`; `goose`, `amp`, `aider` and `crush` take none. An agent whose definition does not take the prompt is started without it: see `prompt_sent` below. |
| `bypass` | `true`: tenawa adds the agent's own no-permission option (the start mode `bypass`). `false`: it adds none (the start mode `ask`). Left out: the setting `start_mode`. |
| `args` | Up to 20 extra arguments for the agent's program, passed on unchanged. |
| `name` | A name for the session, unique among running sessions: 1 to 32 characters, each a lowercase letter `a`-`z`, a digit, `-`, `_` or `.`, the first a letter or a digit, and not an address like `t7`. For example `site-link-check`. A name of another form is refused, for instance one with a space or a capital letter: by tenawa when it is empty or longer than 32 characters (`invalid_input`), otherwise by the engine, whose refusal comes back as `engine_error` in the engine's words. Which names exactly count as an address is not known: `t7` and `t12345` were refused, `t0`, `t7a` and `tx` were taken. This is the rule of the engine as seen with herdr-core 0.1.22 (its own description of `terminal.run`, `hc schema`, and a test against an isolated engine of that version); 0.1.21, the version tenawa is tested with, was not tried, and another version may differ. |

Result: `{id, host, folder, agent, bypass, prompt_sent}`. `bypass` says only whether tenawa added the agent's no-permission option (`bypass_args` of its definition): `true` when the start mode was `bypass` and the definition has such an option. It does not say what the agent does, because tenawa does not read the agent's own settings. For the built-ins `qwen`, `goose`, `amp`, `droid`, `auggie` and `pi`, whose help shows no such option, it is always `false`: the session starts as in the mode `ask`. So it is for `cline`, though its program has the option: the `--auto-approve=false` of its asking mode is in every start, a definition can only add arguments, and adding `--auto-approve=true` would put two contradicting values of one option on the command line (which one wins is not documented and was not seen). `prompt_sent` says whether the prompt was handed to the agent's program at its start. It is `false` when you gave none, when the agent's definition has no prompt arguments, and when the definition hands over only a prompt that cannot be read as a command name and yours could be. The built-ins `goose`, `amp`, `aider` and `crush` are of the second kind: they take no prompt at their start at all, so `prompt_sent` is always `false` for them. The built-ins `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` are of the last kind: Claude Code runs a first argument that is the name of one of its subcommands (`update`, `install`, `purge`) instead of reading it as a prompt, also after `--`, and Cursor's agent was seen to do the same where its environment holds the variable `CURSOR_CLI` (see "A prompt is never run" below); what Devin CLI, Cline CLI, Droid, Mistral Vibe, Augment CLI, Continue CLI and pi do with such an argument was not probed, and their definitions assume the worst. So tenawa puts your prompt on its command line only when it has two or more words, its first word is not the name of one of the program's subcommands, and its first word does not start with `-`. With any other prompt the session runs without it: `look` at it, answer what it asks first (its folder trust question), and send the prompt with `say`.

The session is `opened`, has no parent and is watched for alerts.

The usual mode (`bypass: false`, the start mode `ask`) means only that tenawa adds none of the arguments of the agent's no-permission mode: an agent whose own settings tell it not to ask does not ask. Two built-ins differ, by their own documents: `pi` asks nothing before a tool call in any mode, and `vibe` by default accepts file edits without asking (its default policy is `accept-edits`). Devin CLI reads its permission mode from its config file and from the environment variable `DEVIN_PERMISSION_MODE` (its help shows both), so in the start mode `ask`, where tenawa adds no option, those decide. In a folder it has not worked in before, Codex first asks on its screen whether it trusts the folder, and reports no state meanwhile: see the note under the state table in [The session row](#the-session-row).

Own errors: `folder_missing`, `unknown_agent`. When the agent's program cannot be started (it, or an interpreter it needs, was not found on the search path, for example), the answer is `engine_error` and the terminal that was opened for it is ended again. When the program was not found (the message ends "was not found on the engine's search path."), the call named an agent, and the settings have a default agent with another name, the message carries one more sentence: "This computer has a default agent: a call that leaves `agent` out asks for that one." The default's name is not in it. `new_project` and `new_branch` do the same.

### open_terminal

Open a shell. With `command`, that command is typed into the shell and run; the shell stays open afterwards.

| Input | Value |
|---|---|
| `host` | The computer to open it on. Left out: the one that received the request. |
| `folder` | A full path, or `~/…`. Left out: the home folder. |
| `command` | A command, up to 10,000 characters: typed into the shell as given, then Enter. |
| `name` | A name for the session, unique among running sessions: 1 to 32 characters, each a lowercase letter `a`-`z`, a digit, `-`, `_` or `.`, the first a letter or a digit, and not an address like `t7`. For example `site-link-check`. A name of another form is refused, for instance one with a space or a capital letter: by tenawa when it is empty or longer than 32 characters (`invalid_input`), otherwise by the engine, whose refusal comes back as `engine_error` in the engine's words. Which names exactly count as an address is not known: `t7` and `t12345` were refused, `t0`, `t7a` and `tx` were taken. This is the rule of the engine as seen with herdr-core 0.1.22; 0.1.21, the version tenawa is tested with, was not tried, and another version may differ. |

Result: `{id, host, folder}`. Own errors: `folder_missing`.

### new_project

Make a new folder and start an agent in it.

| Input | Value |
|---|---|
| `host` | The computer to make it on. Left out: the one that received the request. |
| `name` | Required. The new folder's name: one folder name, not a path, without control characters (a line break, a tab or an escape is refused as `invalid_input`; Korean and spaces are fine). |
| `root` | The existing folder to make it in: a full path, or `~/…`. Left out: the setting `projects_dir`. |
| `agent` | The agent definition's name. Left out: the setting `default_agent`. |
| `prompt` | The first instruction for the agent. It is handed over unchanged at the start only when the agent's definition takes it there: `session.prompt_sent` in the result says whether it was. When that is false (the built-ins `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` take only a prompt of several words, and `goose`, `amp`, `aider` and `crush` none: see `start_session`), send the prompt with `say` once the session is ready. |

Result: `{folder, session}`; `session` is the same object `start_session` returns, so `session.prompt_sent` says whether the prompt was handed to the agent at its start. The start mode is the setting `start_mode`. The session gets no name (`name` here is the folder's): use the `id` in the result.

Own errors: `folder_exists` (nothing is made), `folder_missing` (`root` is not there), `unknown_agent`, `invalid_input` (neither `root` nor `projects_dir`).

### new_branch

Make a work folder (git worktree) for a branch next to a repository, named `<repository folder>-<branch>`, and start an agent in it.

| Input | Value |
|---|---|
| `host` | The computer to make it on. Left out: the one that received the request. |
| `repo` | Required. A folder of the git repository: a full path, or `~/…`. |
| `branch` | Required. The branch, up to 200 characters. In the folder's name every `/` becomes `-`. |
| `agent` | The agent definition's name. Left out: the setting `default_agent`. |
| `prompt` | The first instruction for the agent. It is handed over unchanged at the start only when the agent's definition takes it there: `session.prompt_sent` in the result says whether it was. When that is false (the built-ins `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` take only a prompt of several words, and `goose`, `amp`, `aider` and `crush` none: see `start_session`), send the prompt with `say` once the session is ready. |

A branch that exists is used as it is. One that does not exist yet is made from the commit `repo` is on. When the agent cannot be started, the work folder is removed again, and so is a branch this call made.

Calls of `new_branch` on one computer run one after the other, whatever repository they are about: a call waits until the call before it has made its work folder (or, when git refused, has taken it back). A second call for the same branch, or for a branch whose folder gets the same name (`feature/x` and `feature-x`), finds the folder the first one made and answers `folder_exists`; it removes nothing of the first one's. Starting the agent does not hold the others up. Behind a very slow repository a call can wait so long that the whole call ends in `timeout` (400 s). Somebody else, a person or another program, making the same work folder at the same moment is not covered.

Result: `{folder, branch, session}`; `session` is the same object `start_session` returns, so `session.prompt_sent` says whether the prompt was handed to the agent at its start. The session gets no name: use the `id` in the result.

Own errors: `folder_missing` (`repo` is no folder), `not_git`, `folder_exists`, `unknown_agent`, `invalid_input` (a branch name git does not take, or git refused to make the work folder; the message has git's words).

### end_session

End a session: its program is ended the engine's way (hangup, then terminate, then kill) and the session is removed.

| Input | Value |
|---|---|
| `id` | Required. The session. |

Result: `{ok, id, exit: {code, signal, reason}}`.

```text
$ tenawa end_session --id scratch
{
  "exit": {
    "code": null,
    "reason": "killed",
    "signal": 1
  },
  "id": "t5",
  "ok": true
}
```

Own errors: `not_running`.

### engine_call

Call a function of the engine directly: `args` go to it as given and its answer comes back as given.

| Input | Value |
|---|---|
| `function` | Required. The engine function's name, like `terminal.get`. |
| `args` | The function's arguments by name: a JSON object. |
| `host` | The computer whose engine to call. Left out: the one that received the request. |

Result: `{function, result}`.

Refused: `server.stop` and `server.restart` (they stop the engine and every terminal with it), `terminal.attach` and `events.subscribe` (streams, not one question and one answer). For a connection, a hidden session does not exist here either: an argument that names one is answered `not_found`, however it is spelled (its address, its name, or either behind a computer's name and `/`), and records of hidden sessions are taken out of the answer. This holds for a session that is hidden while the call is open (the engine may be waited for up to 190 seconds): when the engine has answered, the hidden marks are read again, and the call is answered `not_found` even when the engine has already done what it was asked (a text typed, say; that stays done) and even when the engine refused it (its words about the session are not passed on; a refusal about a session that is not hidden is). Your own history records such a call, when the engine answered it, aimed at that session, with the answer `not_found`; it does not record that the engine carried the call out, and a connection is not shown the line. A call the engine refused is recorded aimed at no session. If the hidden marks cannot be read again, the call fails with that error and nothing the engine answered is given. A session that ended hidden is treated the same way, whether the engine still holds a record of it or not: an argument that names its address is answered `not_found` in the words the engine has for an address that never was (`no terminal "<address>"`), and no record in an answer names it as the session that started another. For as long as tenawa remembers that end, its address behind any name and `/` (`<anything>/<address>`) is answered `not_found` too, so a connection cannot name a terminal with the same number on another machine the engine knows. One limit: for an address that names no hidden session, the engine itself answers a spelling it does not know with its own words (`unknown machine "<x>"`), so the difference between the two answers can tell a `full` connection that an address is hidden.

Own errors: `unknown_function`, `excluded`, `engine_error`.

### file_link

Make a one-time address by which a browser moves one file between a person and a session's folder, or ask what became of one. For an app connected from outside at the `full` level. The file's contents never pass through the chat: the answers hold only addresses and facts about the file.

| Input | Value |
|---|---|
| `action` | Required. `download` (an address from which one file of the session's folder is fetched), `upload` (an address by which one file is put into the folder `tenawa-received` of that folder), or `status` (what became of an upload). |
| `id` | Required for `download` and `upload`; not for `status`. The session: its id, `<host>/<id>` or its name. |
| `path` | Required for `download` only. The file, relative to the folder the session was **started** in (not the folder it is in now: a `cd` changes nothing), or a full path inside that folder. Not a folder, not a link that leads out of it, at most 64 MiB. |
| `request` | Required for `status` only. The `request` an `upload` answered with. |

An input that belongs to another action is refused with `invalid_input`, not ignored (`path` for an `upload`, `id` for a `status`, `request` for a `download`).

Result of `download`: `{url, name, bytes, expires_at}`. `url` is `<outside address>/file?ticket=<32 hexadecimal characters>`, `name` the file's name, `bytes` its size, `expires_at` the end of the address (ten minutes after it was made).

Result of `upload`: `{url, request, folder, expires_at}`. `url` is an address of the same shape. `request` is another random value (32 hexadecimal characters) that opens nothing: it is what you ask `status` with. `folder` is the folder the file will go into, `<the folder the session was started in>/tenawa-received` (on the computer the session lives on: for a joined computer, the path as that computer said it). The folder is not made when the address is made (an address nobody uses leaves nothing behind); it is made, with mode 0700, when a file begins to arrive, unless it is there already (then its mode is left alone). If something called `tenawa-received` is there that is a link or not a folder, no address is made (`invalid_input`). The call types nothing into the session: tell the session that a file arrived with `say`.

Result of `status`: `{state}`, and when the state is `received` also `path` (the file's full path), `name` (the name it was saved under) and `bytes`. `state` is `waiting` (nobody used the address yet and its time is not over), `receiving`, `received`, `failed` or `expired` (the time ran out unused). Only the connection that made the address gets an answer; another connection, an unknown `request` and a session that is hidden are all `not_found`. The record is kept for ten minutes after the end of the upload (of the address's time when nobody used it) and then forgotten (`not_found`); at most 64 such records are kept, the oldest forgotten first, and they do not count toward the 16 addresses alive.

**The address is its own key.** Whoever holds it can use it once until it ends: a person, an app, a program that opens addresses in advance. Opening it (`GET`) shows a page and uses nothing up. For a download the page shows the file's name and size and one button, and pressing the button (`POST`) sends the file. For an upload the page has a place to choose one file and a button, and its one script sends the file with `PUT` to the address the page was loaded from. A `POST` on an upload address and a `PUT` on a download address open nothing. A second request, an expired address, an address of a session that is hidden (it counts like any wrong address; it opens again if you show the session within its ten minutes, unless its button was pressed meanwhile), an address whose connection was revoked, a file that is no longer the one the address was made for, and an address nobody made all get the same "does not open a file" page. A transfer that was cut cannot be used again: ask for a new address. Share the address only with the person who should have or give the file.

Where an uploaded file goes: `<start folder>/tenawa-received/<the time its upload ended, UTC, as YYYYMMDD-HHMMSS>-<its name>`, mode 0600, never replacing a file (when the name is taken: `<time>-2-<name>`, `-3-`, ... up to the twentieth, then the upload fails). The name is what the browser sent, cleaned: no `/` or `\`, no control characters, none of the characters that turn a name around or cannot be seen, no blanks at its ends, at most 120 characters and 200 bytes; a name that is missing, cannot be read or has nothing left is `upload`. The time in front means that nothing uploaded can be called `CLAUDE.md`, `AGENTS.md` or a dot file, which an agent reads by itself. The bytes first go into `.part-<random>` in that folder and are put under their name when the last one is there; a failed upload leaves no piece (a service that dies under way does). Nothing is received into a session that is hidden. An upload under way is cut within two seconds after its session is hidden, its connection is revoked, the remote entrance is switched off, or this computer joins another. (An upload into a session of another computer is cut that way until this computer has told that computer to put the file in place; after that, a revoke, a switched-off entrance or this computer joining another is not seen by it, and only that computer's own hide marks are looked at, right before the name is given.)

The browser is told to save a downloaded file under its name without the characters that turn a name around or cannot be seen (the page shows the name the same way); a name with nothing left is saved as `download`.

Limits: 16 addresses alive at once, downloads and uploads together (the 17th is `slow_down` with `retry_after_s`), 64 MiB, 300 seconds for one transfer (counted from the button or the first byte, also when nobody reads or nobody sends), 4 transfers at once (a fifth is answered 503 and its address keeps waiting), 60 requests a minute with addresses that open nothing (then 429; an address that works is not counted). An upload whose declared length is 0 or above 64 MiB is refused (400, 413) before anything is written and its address keeps waiting. The contents of a file, downloaded or uploaded, are **not redacted** and not looked at. What the redaction does to the answers: the fields `url`, `request`, `folder` and `expires_at` come out unchanged for an ordinary folder; a folder or a file name that looks like a secret (a part that starts with `sk-`, for example) comes out as `[redacted]` in `folder` or `path`, and that path cannot then be used. This is a limit that is not worked around.

The folder check is a guard against mistakes and no wall: a `full` connection can start a session in any folder, a terminal opened in your home folder makes everything under it downloadable, and what is uploaded into it goes into `~/tenawa-received/`. A download and an upload work for a session of any computer. For a session of a joined computer (`id` like `<host>/t5`) the joined computer does the work on its own disk, by its own rules and its own hidden marks, and its line carries the file to or from the main computer: the contents go through the main computer's memory and never its disk. For a `download`, `path` is a path on that computer: it looks at the file and, when the button is pressed, sends it. For an `upload` the file goes into the folder `tenawa-received` of the folder the session was started in **on that computer** (`folder` in the answer is what it said; nothing is made on the main computer), and the time in front of the saved name is that computer's clock. The main computer tells the joined computer to put the file under its name only when the whole body came, the joined computer holds as many bytes as were sent, and the address and its connection are still there; otherwise the piece is removed. What the joined computer answers when it is over is what `status` tells: `received` with the `path`, `name` and `bytes` it said, or `failed` (an error, or no answer within the time the transfer had left and a short question): when the last answer was lost, a `failed` upload can have a file that **is** there, the main computer was only not told so. An upload whose end reaches the main computer in the last round trip of its 300 seconds is dropped. Both computers must run a tenawa version that can do this: a joined computer that does not say that it can carry files (an earlier version, or one that is not ready yet) makes the action `unsupported`, and one that is out of reach, or that the main computer has not heard from since it joined, makes it `host_unavailable`; in both cases nothing was sent to it. The joined computer judges the session by its own marks: a session that is hidden there now, or ended hidden since the address was made, has no file here either (a session that was hidden and shown again before the button is pressed is served). The page of an address whose computer is out of reach, does not answer or hides the session is the page of an address that opens nothing (counted like any wrong address) and uses nothing up. The button is the same, and leaves the address waiting in two cases only: while the main computer already knows that the computer cannot carry files (out of reach, not heard from since it joined, or without the word), and when the computer was replaced under its name (an address is of the joined computer it was made for: if that computer is removed and another joins under the same name, the address never opens, and nothing is asked of the new one). Otherwise pressing it uses the address up for good: when the session is hidden there, or when the order to the joined computer does not get through, is not answered, or no stream comes. `status` of an upload into a session of a joined computer asks that computer too: a computer that is out of reach, that does not say that it can carry files or does not answer whether the session is hidden, a session that is hidden now or ended hidden since the address was made, and a computer that was replaced under the name all get the same `not_found` as a request nobody made. The addresses are kept in memory only: they are gone when the service is put together anew (joining, leaving, renaming) or stops. The command line has a command `tenawa file_link` too, and it always answers `unsupported`: addresses are for outside connections.

Own errors: `unsupported`, `invalid_input` (a required input is missing or belongs to another action; the file is outside the folder, not there, not a regular file or too large; the folder is gone; `tenawa-received` is a link or not a folder), `not_found` (no such session, a hidden one, one that has ended; for `status`: no such request, another connection's, or a session out of sight), `slow_down`, `engine_error` (the engine does not say where the session was started).

## Error codes

There are 27 codes and the set is fixed. What to do after each one is in [agent-guide.md](agent-guide.md#when-a-call-is-refused).

Which tools can return what:

- Any tool: `invalid_input`, `engine_down`, `engine_too_old`, `slow_down`, `timeout`, `internal`, `engine_error`.
- `file_link`: see its own errors.
- Any tool that takes an `id`: `not_found`, `ambiguous`.
- Any tool that takes a `host` or a `<host>/<id>`: `host_unknown`, `host_unavailable`.
- A connection: `unauthorized`, `forbidden_level`.
- On a joined computer, a call that has to go through the main computer (a session of another computer, `alert_targets`, `whats_new`): `main_unreachable`.
- The command line and `tenawa mcp`: `server_unreachable`. When the service refused the request because it was stopping or starting over, the error object also has `service` (`stopping` or `starting_over`): the request was not run, so ask again shortly. Without `service` the service could not be reached or went away before it answered, and the request may have run.

| Code | Meaning |
|---|---|
| `engine_down` | The engine of that computer is not running. Five tools read only tenawa's own files and answer all the same: `whats_new`, `history`, `find_conversations`, `accounts` and `alert_targets` with `list`. |
| `engine_too_old` | The engine is older than 0.1.21, the lowest version tenawa works with. The message has two sentences, and the second says how to upgrade: ``The engine is version 0.1.2; version 0.1.21 or newer is needed. Upgrade the engine with `hc update`.`` |
| `host_unavailable` | The computer is joined but not connected right now. Its sessions have not ended. The call was not handed to it, so nothing was done. For `file_link download` or `upload` of a session of that computer the same holds when the computer has not been heard from yet, or did not answer in time the question about the file or the folder (these only read). |
| `host_unknown` | No computer has that name. |
| `main_unreachable` | The call has to go through the main computer, and it cannot be reached. The call was not sent, so nothing was done. |
| `not_found` | Nothing matches: no session with that `id` (for a connection also a hidden one and one that ended hidden; for everyone also an ended session whose record has left the engine), no such target, connection or request. |
| `ambiguous` | A name matches several sessions. `candidates` holds their rows. |
| `not_running` | The session has ended and the engine still has its record. Nothing can be sent to it. (A captured window's session leaves the engine when it ends: `not_found`.) |
| `invalid_input` | A key the tool does not know, a missing or out-of-range value, or a choice that has not been made (start mode, default agent). The message names it. |
| `needs_answer` | `say` to a session that waits for an answer, without `force`. Nothing was sent. |
| `screen_changed` | The screen is not the one `screen_token` names. Nothing was sent. Carries the current `screen` and its `screen_token`. |
| `folder_missing` | A folder that must exist is not there. |
| `folder_exists` | The folder to make is already there. Nothing was made. |
| `not_git` | `repo` is not inside a git repository. |
| `unknown_agent` | No agent definition has that name. The message lists the names that exist. |
| `unknown_function` | The engine lists no function of that name. |
| `excluded` | The function cannot be called through `engine_call`. |
| `engine_error` | The engine refused. Its reason is in `message`, unchanged. Also an answer of the engine that tenawa cannot use, such as a list of sessions that holds no list. |
| `unsupported` | Not available here: past conversations of an agent whose log format tenawa cannot read; approving, keys and connections on a joined computer; `file_link` (all three actions) for an inside caller (the command line, a session on this computer), on a computer that joined another, with the entrance closed or not listening, without an outside address, and for a `download` or an `upload` of a session of a joined computer that does not say that it can carry files (an earlier version, or not ready yet). |
| `limits_unavailable` | The address in `limits_url` did not answer, or not with JSON. |
| `search_failed` | The search of past conversations failed on every computer. |
| `slow_down` | The runaway guard: too many changing calls in a minute or launches in an hour by this caller; or 16 file links alive already (`file_link`). Carries `retry_after_s`, the seconds to wait. |
| `timeout` | The call reached its time limit, or it had already crossed to another computer when the line to that computer broke. Either way it may have been carried out: look before you repeat it (`look` at the session; `overview` for a session or terminal a tool was to create). |
| `unauthorized` | The key or token of a connection is not valid: never issued, revoked or run out. |
| `forbidden_level` | A `view` connection called something that needs `full`. |
| `server_unreachable` | The tenawa service on this computer cannot be reached. From the shell of a client that runs its commands in a sandbox it can also mean that the sandbox keeps the command from the service's socket while the service runs ([agent-guide.md](agent-guide.md#when-the-command-line-is-closed-to-you)). |
| `internal` | Something failed inside tenawa. A connection gets one general sentence instead of the detail. Every tool answers it while the settings file has a mistake. |

## Commands

`tenawa <command> --help` shows a command's options, in the language of the settings. Exit codes: `0` success, `1` the command failed, `2` the command line was not understood.

A time in the text a command writes for a person is in this computer's local time, to the second, with its offset from UTC behind it: `2026-11-20 12:58:49 +09:00`. That is since when the service runs and when a delivery last arrived at an alert target whose last delivery failed (`tenawa status`), until when a request waits (`tenawa pending`, `tenawa join`), and when a connection was made and last used (`tenawa connections`). With `--json`, in every tool result and in the service log, a time stays RFC 3339 in UTC (`2026-11-20T03:58:49.519235Z`).

### The service and looking

| Command | What it does |
|---|---|
| `tenawa serve` | Run the tenawa service in the foreground (Ctrl+C stops it). This is what the auto-start entry of `tenawa setup` runs. On Windows only: `--detach` starts the service without a window and returns once it answers (its log goes to `service.log`), and `--stop` stops a service that was started that way. On macOS and Linux both are refused with a sentence. One service runs per data folder: a second one says that a service is already running and ends with exit code `0`. Every line the service writes to standard error starts with the time (UTC). It never stops or restarts an engine. |
| `tenawa status [--json]` | Show the engine (state, version, `engine_start`), the service, the role, the outside address (an address that is not a plain `https://host[:port][/path]` address, one with a user part, a query or a fragment, is not printed: the text says `not usable` and `outside_address` is `null`; likewise a main computer's address that `tenawa join` would not take: the text says `an address that is not shown` and `main.address` is `null`; so too for one that holds a control character), capture, the start mode, the number of connections, the alert targets and the last error. What is not chosen yet is `none`. It works while the service is down. `--json` prints `{version, engine: {state, version, engine_start}, service: {running, ...}, role, main, computers, outside_address, capture, start_mode, connections, alert_targets, unrecorded_calls, last_outside_request, last_error}`: `engine.state` is `running`, `down`, `too_old` or `unknown`, `capture` is `true` or `false`, `unrecorded_calls` is a number while the service runs and `null` when it does not, `last_outside_request` is the time (UTC) of the last request of any kind that came in by the outside address's host name since the service started, and `null` when the service said none came in, when a running service did not say (its answer has no such key), and when the service is not running or could not be asked (`service.running` is `false`; a `null` with `true` cannot tell the first two apart), and what is not chosen is `null`. On a computer that has not joined another, with a usable outside address and a service that says it, the text has a line `Last request by the address's name` with that time in local time, or `none since the service started`. More under the table. |
| `tenawa doctor [--json]` | Say what works on this computer, what has to be fixed and how, and what is not decided or cannot be known from here, one line per check ([below](#tenawa-doctor)). Exit code `1` when at least one check is `fix`, else `0`. It works while the service is down. `--json` prints `{checks: [{check, state, text, fix?}], connections: [{name, kind, level, last_used_at}], to_fix, next}`. |
| `tenawa ls [--json] [--agents] [--host <NAME>]` | List the sessions. `--agents`: only sessions that run an agent. `--host`: only this computer. `--json`: the session rows as JSON. |
| `tenawa attach <ID>` | Show a session in this terminal and type into it. Ctrl+\ leaves; the session keeps running. |
| `tenawa run <COMMAND>...` | Start a command as an engine session and show it in this terminal. For programs that an app starts without a shell, which capture cannot see. The session ends with its window unless it is kept. A program named without a folder (`claude`) is started through `/usr/bin/env`, as the tools that start an agent do, so that an engine template of that name cannot take its place; one that does not exist is then said by `env` inside the window and the command ends with exit code 127 (tried once by hand on 2026-12-01 in a real window against a test engine space: `env: <name>: No such file or directory` and 127; not kept as a test). A name without a folder that starts with `-` or holds `=` is refused before the engine is asked, because `env` would read it as an option or a setting: give the program's full path. (That a name with a folder is handed over as it is is read in the code, not tried with the command itself.) A program that ends before the window is attached to it (a quick one) is not a failure: the window ends with the program's exit code and the text it left on its screen is written to standard output, which is the window unless you redirected it. |
| `tenawa agents [--json]` | Show the agent definitions in use and the files that were skipped, with the reason. |
| `tenawa mcp [--channel NAME]` | Speak MCP on standard input and output, for an agent on this computer. With `--channel NAME` it is also a channel (a Claude Code preview feature) for the `channel` target of that name: see the end of `alert_targets` below and [connect.md](connect.md). Without the option nothing about it is different. |
| `tenawa hide [ID]` | Hide a session from every connection and every alert. Left out: the session this terminal is. |
| `tenawa unhide [ID]` | Show a hidden session again. |

`attach` and `run` talk to the engine directly: they are not tools, are not written to the call history, and do not start an engine. Unlike capture, they do not need the service.

Three lines of `tenawa status` say when something is wrong:

- **`Unrecorded calls`** appears only when calls could not be written to the call history since the service started, as in `Unrecorded calls:  3 (not written to the call history since the service started)`. The calls themselves were carried out.
- **`Last error`** keeps showing a problem for as long as it lasts. These stand until they are over: a settings file with a mistake; an engine that `engine_start = self` could not start (`The engine could not be started: ...`, until the engine answers again); a background job of the service that ended or broke (``The background job `<name>` ended while the service runs: what it looks after is not looked after until the service is started again.``); and what keeps alerts from being made or sent, as `Alerts: <what>.`: the alert ledger cannot be written, the alert targets cannot be read, an alert target is of a kind this version of tenawa does not know (it is left in the file and gets no alert; the others work), the marks of this computer cannot be read (then no session is looked at and nothing is alerted), or a redaction pattern in the settings is not valid (then no webhook is sent). One more stands while tenawa cannot bring its file [`ended-hidden.json`](#files) up to date, and it ends in one of two ways. `What is kept about the sessions that ended hidden could not be brought up to date (...): until it can, more stays out of outside view than has to.` is shown when the file cannot be read, or when tenawa cannot write into it that an id has gone to another session. `What is kept about the sessions that ended hidden could not be brought up to date (...): until it can, the record the engine still holds of such a session is not removed.` is shown when tenawa is about to remove such a record from the engine and cannot write the moment into the file first.
- **`Alert targets`** says of a target whose last delivery failed that it did, as in `1: http://127.0.0.1…ook2 (key present, last delivery failed: refused, no delivery succeeded yet)`. The word after `failed:` is the one `alert_targets` lists as `last_error`. After it stands when a delivery last arrived (`last success 2026-11-20 12:58:49 +09:00`), or that none has yet. A delivery that arrives, of an alert or of a test message (`alert_targets` with `test`), takes all of this away again; when the failed delivery was is not recorded and not shown. A target without a failure on record shows only whether it has a key. `Last error` does not show a failed delivery, and `--json` lists the targets as before: `{target_id, kind, value_shown, has_key}`.

```text
$ tenawa ls
ID  STATE                 AGENT  MARKS   NAME     FOLDER
t1  blocked (permission)  demo   hidden  api      /private/tmp/tnw-d0efa5c5/home/projects/api
t2  idle                  demo   muted   web      /private/tmp/tnw-d0efa5c5/home/projects/web
t3  idle                  demo   -       boss     /private/tmp/tnw-d0efa5c5/home
t4  none                  cat    kept    notes    /private/tmp/tnw-d0efa5c5/home
t5  unknown               demo   -       scratch  /private/tmp/tnw-d0efa5c5/home/projects/api
```

#### tenawa doctor

`tenawa doctor [--json]` answers three questions in a few lines: what works here, what has to be fixed and how, and what is not decided or cannot be known from this computer. It measures nothing of its own. It reads what `tenawa status` shows, the list of connections, and the most recent `start_session` line of the call history that it counts (how it ended, with its error code, and when). It starts no program, opens no terminal and asks nobody outside this computer, and it works while the service is down, as `status` does. It shows no session: no names, no folders, no screen text. The `start_session` check is about starts on this computer: a call aimed at another computer is not counted, whether it names a session or not (whether a session of another computer is hidden is that computer's to say), and neither is a call about a hidden session of this computer or one that ended hidden. When no call can be counted, whether the history is empty, holds only calls for other computers, or holds only calls about hidden sessions, doctor says the same one sentence, which is true in all three and does not say whether anything is hidden. A line of the call history that is not a valid line is skipped, as everywhere the history is read. Nothing secret is shown. The outside address is shown as `tenawa status` shows it, except that an address which is not a plain `https://host[:port][/path]` address (it has a user part, a query or a fragment, or is not `https`; it may carry a secret) is printed nowhere: the line says `not usable` and how to write a good one. The same holds for the main computer's address on a joined computer: one that `tenawa join` would not take (it can only be there through a hand-edited settings file) is replaced by the fixed words `an address that is not shown`, and the check still says whether the main computer is reached. In the text, a control character in a name or a sentence that came from a file or from another program is shown as `?`; `--json` is escaped as JSON always is.

Where the service runs and the outside address is a plain one, the `outside_address` line also says, in a sentence under it (at the end of `text` in `--json`), when a request last came in by the address's host name since the service started: `The last request under this address's name since the service started: <time>`, or that none has come in yet. It counts a request of any kind (an app's, a joined computer's, anybody's, also one that is refused afterwards for its `Origin`), but not a request whose `Host` is not accepted, and not a request by `127.0.0.1`, `localhost` or `[::1]`, and the service keeps nothing of it but the time, in memory. This sentence never changes the state of the line or the exit code, and it does not say that the address works: when none has come in and an app has already tried to connect, see [connect.md](connect.md#when-no-request-has-come-in-by-the-addresss-name). With no outside address, or with the service down, the sentence is not there.

Every check is in one of three states, and one rule says which. `ok` (`✔`): what the check is about works. `fix` (`✘`): only where the program itself knows that something is broken; the line carries one line that says how to fix it. `unknown` (`?`): what is undecided, or what this computer cannot know; it may carry a note, and it never changes the exit code.

| Check (`check` in `--json`) | What it looks at | `ok` | `fix` | `unknown` |
|---|---|---|---|---|
| `engine` | The engine, as `status` asks it | It answers, with its version | It does not answer, or its version is too old (the line says only what the program knows: who starts the engine and whether the service runs, how the service tries again, or how to upgrade it: `hc update`, and on Windows that a newer Windows build of the engine has to be put in place by hand) | It could not be asked, or what it answered cannot be understood |
| `service` | The service of this computer | It answers | It does not (the line gives the two ways to start it that `status` gives) | |
| `registration` (only where it is broken) | The registration of the service that setup made (macOS and Linux; read only) | | The registration file names a program that is not there (the line says the path, and the fix is to run `tenawa setup` again). It is said only when setup's record says that setup registered the service and the file is the one setup writes; otherwise the line is not there | |
| `outside_address` (not on a joined computer) | The outside address and its port | A plain address on port 443 (an address with no port is on 443; a path after the host is fine) | | No address yet; an address on another port (with the note that some chat apps do not take one, and where [the guide](connect.md#get-an-outside-address) says more); a port that cannot be read; an address that is not a plain `https://host[:port][/path]` address (not printed) |
| `start_session` | The most recent `start_session` call in the call history that is counted (for this computer, not about a hidden session) | It succeeded (with its time) | | It failed (with its error code and its time; the history has no agent name and no reason, so the note says only that, and that a definition file naming the program's full path is what helps when the engine did not find the program, see [Agent definition files](#agent-definition-files)); no call that can be counted (one sentence); the history could not be read (nor the store opened) |
| `joined_computers` (only where computers joined) | Whether each joined computer is connected | All are | At least one is not (the line says to run `tenawa doctor` on that computer) | Nobody can tell: the service does not run, or it runs and does not say (the two are told apart) |
| `main_computer` (only on a joined computer) | Whether the main computer is reached | It is | It is not, or it removed this computer (the line says how to join again) | Nobody can tell: the service does not run, or it runs and does not say |
| `start_mode` | The setting `start_mode` | One is chosen | | None is chosen (the note gives `tenawa setup --start-mode ask\|bypass`) |
| `last_error` | The last error the service recorded (as `status` shows it) | None | | One is recorded (shown as it is) |

Below the checks come the connections, each with its name, how it came to be (`login`, `key`, or a joined computer), its level and when it was last used (no id, no key), and then the last line, `Next:`. It says how many things there are to fix. When there is none, it says the one step that follows from the state: on a computer that is not joined, how to get an outside address when there is none; then, when there is an address but no `login` connection, the command that connects a chat app (`tenawa connect`); otherwise that nothing is left to fix. A key is no chat app's login.

The exit code is `1` when at least one check is `fix`, else `0`. A failed `start_session`, an address on another port and a start mode not chosen are `unknown`, not `fix`: the program cannot tell that they are broken. `--json` prints one object: `checks` (each `{check, state, text, fix?}`, `fix` only on a `fix` check, the note of an `unknown` check at the end of its `text`), `connections`, `to_fix` (a number) and `next` (the sentence of the last line, without `Next:`). The words are in the language of the settings. A time in the text is in this computer's local time, to the second; in the sentences of `--json` it is in UTC (RFC 3339), as every time in JSON is.

### Outside access (main computer only)

| Command | What it does |
|---|---|
| `tenawa pending [--json]` | Show the requests that wait for approval: logins of apps and computers that ask to join. |
| `tenawa approve <NUMBER> [--level view\|full] [--name <NAME>] [--join] [--json]` | Approve a waiting request by its confirmation number (`123-456`). It shows what is asked first. `--level`: what the connection may do; left out, it is asked on the terminal, and no answer approves nothing. `--name`: what the connection is called instead of the name the app gave itself. A computer that asks to join takes no level and is approved only as a join. At a terminal the command says what a join grants and asks, and only the word `yes` approves. Without a terminal, or with `--json`, it needs `--join`. `--level` for a join and `--join` for a login are refused, and nothing is approved. |
| `tenawa deny <NUMBER> [--json]` | Refuse a waiting request. |
| `tenawa connect [--name <NAME>] [--json]` | Connect one chat app, start to end ([below](#tenawa-connect)). At a terminal it shows the outside address to give the app, asks for the number the app's page shows, shows the request, and asks what to allow: `view`, `full` or `deny`. Without a terminal, or with `--json`, it asks nothing, approves nothing and prints the address and the next step. |
| `tenawa keys new --name <NAME> --level view\|full [--json]` | Issue a key. It is printed once, alone on standard output. `--json` prints `{connection, key, address}` instead. |
| `tenawa connections [--json]` | List the connections: `{id, name, kind, level, created_at, last_used_at}`. `kind` is `login`, `key` or `member`; a `member` (a joined computer) has no level. |
| `tenawa connections level <ID> view\|full` | Change a connection's level. It holds from its next request on. Raising it to `full` adds one line: if the app still shows the old list of tools, refresh the list of tools in the app. |
| `tenawa connections revoke <ID>` | Remove a connection. Its next request is refused. A call of it that is running finishes and is recorded, but its answer is not given to the connection any more (`unauthorized`). |

On a joined computer these commands refuse and say to run them on the main computer. A refusal is one line on standard error, `tenawa: <code>: <sentence>`, with exit code `1`, also when `--json` was given. With the language `ko`, the refusals a person usually meets are said in Korean (a number that is not one, no such request, a name that is taken or empty, no such connection, a joined computer); the code stays the same.

#### tenawa connect

`tenawa connect [--name <NAME>] [--json]` takes you from "tenawa runs here" to "my chat app is connected". It adds no way to approve: the approval is still made on the main computer, for the number you type, at the level you choose, by the same code `tenawa approve` uses (it names the request that was shown, so a number that stands for another request by then approves nothing).

At a terminal (standard input is one, and no `--json`):

1. It checks that something can be connected here: the settings can be read, this is not a joined computer, there is a plain outside address, the service answers and says that its entrance listens. If not, it says what is wrong and the way forward, approves nothing and ends with exit code `1`.
2. It shows the outside address to add in the app as a custom connector (MCP server), and where the menu names of each app are written ([guide/connect.md](connect.md#the-way-through-each-apps-menus)). It also says what to do when a browser on this computer cannot open the app's page: replace the start of the address, `https://<host>`, with `http://127.0.0.1:<port>` and press Enter, again each time a page does not open, because the address the app opens and the page with the number (when it reloads itself) send the browser on to the outside address again; after you approve, load that page through the local port once more and it goes back to the app.
3. It asks for the number the app's page shows. An empty line cancels: nothing is approved, and the request keeps waiting (exit code `1`). Dashes and blanks in the number are accepted as in `tenawa approve`.
4. It looks up that one number and shows the request (app name, return address, asked address). A number that nobody waits under is asked for again, three times at most. The number of a computer's request to join is refused: this command connects apps only, and `tenawa approve <number> --join` is the command for a join. Nothing is shown, asked or approved then.
5. It asks what to allow: `view` (`v`), `full` (`f`) or `deny` (`n`). There is no default: an empty line cancels (exit code `1`), a word that is none of them is asked again, three times at most.
6. `view` and `full` approve the request that was shown and print what `tenawa approve` prints for an approval (`Approved: connection <id> "<name>" (<level>). The page that showed the number continues by itself.`, the connection being the one the service answered, not what was typed), one line on how to try it, and one line that an app may ask before every tool call and that this is changed in the app, not in tenawa (exit code `0`). `deny` refuses the request that waits under the number, as `tenawa deny` does, and prints `Denied: …` (exit code `0`). The denial goes by the number alone: unlike the approval it does not name the request that was shown, so if the number stands for another request by then, that one is denied, and `Denied: …` names the request the service answered.

Before you type a number, nothing about any waiting request is shown: no list, no count, no app name, no number. Anyone who can reach the outside address can open requests, and asking "is this yours?" of a list would let a tired person approve a stranger's.

Where nobody can be asked (standard input is no terminal, or `--json`) it asks nothing and approves nothing. It prints `Address for the chat app: <address>` and `Next: …` (the step is `tenawa approve <number> --level view|full`, and you choose the level), or with `--json` one object `{"address": "<address>", "next": "<sentence>"}`, and exits with `0`. When something cannot be connected here, the same object has `"address": null` and `next` says what is wrong, and the exit code is `1`. What it prints from the settings is the outside address when it is a plain `https://` address (else it says so and how to set one, and prints none). The texts of a request, a refusal of the service, and what is said after the approval or the denial have their control characters replaced by `?`.

### Several computers

| Command | What it does |
|---|---|
| `tenawa join <MAIN_ADDRESS> [--host <NAME>] [--ca-file <FILE>]` | Join this computer to a main computer. Only an `https://` address is taken. It prints a confirmation number and waits until the join is approved on the main computer (`tenawa approve <number>` at a terminal, or `tenawa approve <number> --join`). `--host`: the name this computer is known by (default: its own name). `--ca-file`: a PEM file with certificate authorities trusted for the main address in addition. |
| `tenawa leave` | Take this computer away from its main computer. |

### Preparation

`setup`, `capture on|off`, `address set` and `uninstall` are the commands that change things outside tenawa's two folders: a shell start-up file, an auto-start entry, a tunnel and, on a computer without one, the engine (`herdr-core`, the program `hc`, which keeps the terminals running). They work on the home folder and the `PATH` of the environment they are started in, and they find every other program (`hc`, `launchctl`, `systemctl`, `tailscale`, `cloudflared`, `tar`, `codesign`) through that `PATH` only. Run them with the `HOME` and the `PATH` of the owner's terminal: with a shorter `PATH`, these programs are reported as not found.

| Command | What it does |
|---|---|
| [`tenawa setup [OPTIONS]`](#tenawa-setup) | Prepare this computer in one run: engine, who starts the engine, auto-start, role, capture, start mode, default agent, outside address, language. At the end it lists what it did and how to undo each thing. |
| [`tenawa capture on\|off [--shell zsh\|bash\|fish]`](#tenawa-capture-onoff) | Put the capture line into the shell's start-up file, or take it out. It applies to terminal windows opened afterwards. |
| [`tenawa address set <ADDRESS>`](#tenawa-address-set) | Write the outside address of a tunnel you made yourself. |
| [`tenawa uninstall [--purge]`](#tenawa-uninstall) | Take away what setup made: the capture line, the auto-start entry, the outside address. The engine and tenawa's own files stay; `--purge` deletes those files too, never the engine. |

The samples in this section come from the real program, run in a scratch home folder with stand-ins for `hc`, `launchctl`, `tailscale`, `tar` and `codesign`, except the report of a whole run of `tenawa setup` below (and the one in the README): after the setup of this section was reworded, that report was written out by hand from the program's sentences and compared with its code line by line, not pasted from one run (the tests pin parts of most of its lines). The real launchd and the real Tailscale have each been used along one path, on one Mac: `tenawa setup` with an engine already there, capture off and no outside address, then `tenawa uninstall`, then setup again; and later `tenawa setup --address tailscale`, which turned a Funnel on, and `tenawa setup --address none`, which turned it off. On 2026-11-21 the same kind of setup (`--address none`, over SSH without a terminal) also registered the service with the real `launchctl` on a second Mac; uninstall was not run there. On 2026-12-14 the whole path of a first user (install, `tenawa setup` with the download and check of the engine, one session, `tenawa uninstall`, `tenawa uninstall --purge`) ran once on each of four kinds of GitHub's throwaway computers, with the real `systemctl --user` on two Linux ones and the real `launchctl` and `codesign` on two Macs (no outside address, capture off). No real Cloudflare tunnel has been run, and nobody has run these commands on a Linux computer of their own. No sample here comes from those runs or from a Linux computer: what this section says about Linux is read from the code, from the automatic tests (which use a stand-in `systemctl`) and from those runs.

With the language `ko` these commands write in Korean. What other programs and the operating system say is passed on as it came, in English: the words of `launchctl`, `systemctl`, `tailscale`, `cloudflared`, `codesign` and `tar`, file errors, and the mistake in a settings file.

#### tenawa setup

Setup works through the steps of this table in order. A step that fails is marked `FAILED` in the report, and the steps after it are still carried out.

| Step | What setup does | Option | Asked in a terminal |
|---|---|---|---|
| Engine | Uses the engine that is there, or installs version 0.1.21 ([below](#the-engine)). Without a usable engine setup stops here. | | no |
| Engine start | Writes `engine_start`: who starts the engine when it is not running ([below](#who-starts-the-engine)). | `--engine-start self\|external` | no |
| Auto-start | Registers the service to start when you log in ([below](#the-auto-start-entry)). | | no |
| Role | `main`: writes `role = "main"`. `member`: prints the `tenawa join` command to run; setup itself does not join. | `--role main\|member`, with `member` also `--main-address <ADDRESS>`, `--host <NAME>`, `--ca-file <FILE>` | yes |
| Capture | As `tenawa capture on` or `off` ([below](#tenawa-capture-onoff)). | `--capture on\|off`, `--shell zsh\|bash\|fish` | yes |
| Start mode | Writes `start_mode`. | `--start-mode ask\|bypass` | yes; Enter keeps what is there |
| Default agent | Writes `default_agent`: `claude`, `codex`, or the name of an agent definition of your own. A name tenawa does not know is refused before anything is changed. | `--default-agent <NAME>` | no |
| Outside address | Turns a tunnel on or off, or writes an address ([below](#the-outside-address)). Only on a main computer. | `--address auto\|tailscale\|cloudflare\|none\|<ADDRESS>`, `--cloudflare-hostname <NAME>` | yes |
| Language | Writes `language`: the one the settings hold, else the one of the locale setup was started in ([below](#the-language-of-setup)). | `--language en\|ko` | no |

- **Questions.** Setup asks only when its standard input is a terminal, and it asks everything before it changes anything. Before the first question it prints two blocks made from looks that run no program: what it found on this computer (an engine program, `tailscale`, `cloudflared`) and what it will do whatever you answer (download the tested engine build when no engine program was found, register the service to start by itself). The questions, in this order: *Is this the first computer you use tenawa on?* (`1` the first one, which becomes the main computer, `2` there is a main computer already and this one joins it; the older words `main` and `member` work too); with `member`, the main computer's address; on a main computer, *Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?* (its next line says that this is an address on the internet, the outside address, that anyone who reaches it can ask to connect, and that a request without an approved connection is refused) (`y` is `auto`: an address is made only when this computer has `tailscale` or `cloudflared`, with neither none is made; `n` is `none`; the older words and an `https://` address work too); when a new Cloudflare tunnel is to be made, its host name; capture (`y` or `n`); and the start mode (`1` starts the agent as you would yourself, so it asks for permission as its own settings say, `ask`; `2` adds the agent's own "do not ask for permission" option, when it has one, `bypass`; Enter keeps what is there, or leaves it not chosen). An empty answer to the role, the outside address or capture opens nothing: it is asked again, and after three tries setup stops and changes nothing. A question whose answer it does not understand is asked up to three times. One program is run before a question: right before the outside-address question of a main computer, when `tailscale` is there and the service's port is fixed, setup runs the read-only `tailscale funnel status --json` once. If Tailscale's port 443 already serves something else, setup says so and will not put an address there by itself; the way by hand is [An address under a path](connect.md#an-address-under-a-path-when-something-else-already-uses-port-443). If it cannot read what Tailscale serves, it says so and goes on.
- **Without a terminal** nothing is asked. To be sure of that, give setup no terminal as its standard input: `tenawa setup ... < /dev/null`. An answer comes from its option, else from what an earlier run left: the settings, and for the outside address also the answer `none`, which setup keeps in its record ([`setup-made`](#files)) until an address is made. The role, capture and (on a main computer) the outside address need an answer, and a new Cloudflare tunnel needs its host name: when one is missing, setup changes nothing, names the missing options and ends with exit code `2`. So after one complete run, `tenawa setup --<one option>` changes that one thing. The start mode and the default agent are never required: without an answer they stay as they are. `--shell` matters only with `--capture on`. The two blocks are not printed.
- **Running it again** gives the same result: one capture line, one auto-start entry, the same settings. An answer the settings already hold stays unless an option says otherwise.
- **A computer that is to join** has no role in the settings until the join is approved, and `tenawa status` shows `Role: none` until then. A run without a terminal in that time needs `--role member` again.
- **A joined computer** stays joined: setup does not join it again, `--role main` is refused until `tenawa leave`, and any `--address` except `none` is refused, because the outside address belongs to the main computer.
- **A settings file with a mistake** stops setup before anything is done. Setup never writes over such a file.

Exit codes: `0` every step was carried out. `1` a step failed, or setup stopped early (an engine that is too old, a settings file with a mistake, an address that is not `https://`). `2` nothing was changed because an answer is missing, `--default-agent` names an unknown agent, or the shell for capture cannot be told (give `--shell`).

The last line on standard output is `Next:`, one line, after the report: `tenawa doctor` when a step failed or the computer is joined, the `tenawa join` command shown above (and then `tenawa doctor`) for a computer that is to join, `tenawa connect` for a main computer whose outside address `tenawa status` would show, and `tenawa doctor` for any other main computer. A run that stopped early or for a missing answer has no `Next:` line: its sentence says what to do. The line is printed with and without a terminal.

The report goes to standard output. A refusal, and the line that says a step failed, go to standard error and start with `tenawa: `. So with exit code `1`, a report on standard output means that the steps marked `FAILED` failed and the others were done; no report means that setup stopped early, and standard error says why. Exit code `0` does not say that an outside address exists: read the `Outside address` line, or `outside_address` in `tenawa status --json`.

```text
$ tenawa setup
tenawa: setup is not attached to a terminal, so nobody can be asked, and there is no answer for: --role, --capture, --address. Give them as options (`tenawa setup --help`). Nothing was changed.
```

The report of a whole run is in [setup.md](setup.md#first-run). This run had no tunnel program on its `PATH` and left the start mode and the default agent open:

```text
$ tenawa setup --role main --capture off --address auto
What setup did, and how to undo each thing:
- Engine: version 0.1.21 is here (~/.local/bin/hc); nothing was installed.
- Engine start: external (the Herdr app is here: /Applications/Herdr.app). tenawa never starts the engine; until something else (the Herdr app) starts it, tenawa answers `engine_down`.
    undo: tenawa setup --engine-start self
- Auto-start: ~/Library/LaunchAgents/tenawa.service.plist written. It is loaded: the service (`tenawa serve`) starts when you log in, and was asked to start now. Whether it is running now: `tenawa status`.
    undo: launchctl bootout gui/501/tenawa.service; rm ~/Library/LaunchAgents/tenawa.service.plist
- Role: main: this is the main computer. Other computers join it with `tenawa join <its outside address>`.
- Capture: off. No start-up file holds the capture line.
    undo: tenawa capture on
- Start mode: not chosen. There is no built-in start mode: until one is chosen, `start_session` has to say `bypass` itself in each call, and `new_project` and `new_branch`, which have no such input, are refused.
    undo: tenawa setup --start-mode ask|bypass
- Default agent: not chosen. Until one is chosen, every call that starts an agent has to name it (`agent`).
    undo: tenawa setup --default-agent <name>
- Outside address: none was made (`tailscale` was not found on PATH; `cloudflared` was not found on PATH). To get one: install Tailscale and run `tenawa setup --address tailscale`; or install cloudflared, run `cloudflared tunnel login`, then `tenawa setup --address cloudflare --cloudflare-hostname <name>`; or make a tunnel of your own that forwards to http://127.0.0.1:8362 and run `tenawa address set https://<its address>`. Callers on this computer work without it. If the Tailscale app is installed on this Mac: the app does not put the `tailscale` command on PATH by itself. Its settings have a CLI integration section that installs it (the Standalone variant); with the App Store variant the command is inside the app, and guide/connect.md shows the two-line file that puts it on PATH.
- Language: en, taken from the locale this run was started in (`LC_ALL`, `LC_MESSAGES` or `LANG`) and written into the settings; the service, the pages and every later command read it from there. To change it: `tenawa setup --language en|ko`.
To take away everything setup made (the engine and tenawa's own files stay): tenawa uninstall
Next: `tenawa doctor` (it says what is left and how to fix it)
```

When the program is inside a folder named `node_modules` (a package manager put it there), one more line follows the "To take away everything setup made" line: "To take tenawa away later, run `tenawa uninstall` first, and only then remove the program with the package manager that installed it (with npm: `npm uninstall -g tenawa`): the program is inside a `node_modules` folder, where a package manager puts what it installs." (`tenawa uninstall` ends its "What stays" line with the same advice.)

##### The language of setup

Setup does not ask for the language. It decides it once, at the top of the run: `--language` if given; else the language the settings hold (the environment is not looked at then); else the one the environment it was started in names: the first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set and not empty, its language part (the text before the first `_`, `.`, `@` or `-`) compared without regard to case. Exactly `ko` is Korean; anything else (`C`, `POSIX`, `en_US.UTF-8`, `kok_IN`, or no variable) is English. Settings that cannot be read hold no language, so the environment decides then too. Every sentence setup itself writes in the run is in that language: its first screen, its questions, its refusals, its report and its failure sentences, also the failure that `HOME` is not set and the refusal of a settings file that cannot be read. The one thing setup does not translate, like every command, is the text of an error that is passed through: after its code (`tenawa: invalid_input: <message>`, for an unusable `--main-address` or `--host`, is English under a Korean locale) or after the colon of a sentence that carries one (`the settings cannot be used: <the store's error>`). This holds once setup runs: when either of tenawa's two folders (the settings folder, the data folder) cannot be named, for example with `HOME`, `TENAWA_DATA_DIR` and `XDG_DATA_HOME` all unset while the settings folder is named, no command can start, and the program refuses in English (`tenawa: cannot tell where tenawa keeps its files: HOME is not set`), also with `--language ko` or `language = "ko"` in the settings, because the settings are not read then. When setup goes on to carry things out, it writes the language into the settings, so that the service, the pages and every later command read one value. A run that stops writes nothing. Only setup looks at the environment: every other command, the service, `tenawa setup --help` and usage errors read the settings, so they are English until a language is written. A running service reads the settings again (a page or a tool call each time, the alerts each round of its watcher), so it uses a language setup has just written without a restart; this is what the code does, and no running service was tried with it. A setup run by an agent takes the locale of the agent's process.

##### The engine

- **Where setup looks.** For `hc` on the `PATH`, then for `hc` or `herdr-core` in `~/.local/bin`, the folder the engine's own installer uses. An engine found only there is used, and the report says that folder is not on the `PATH`: with `self` the service does not need it there (it looks for the engine in that folder itself); either way it matters only for typing `hc` yourself.
- **An engine that is there** is asked for its version (`hc --version`, which starts no engine) and used as it is. One older than 0.1.21 stops setup with `engine_too_old` and the hint ``Upgrade the engine with `hc update`.`` A version with a suffix (`0.2.0-rc1`, `0.1.22+build.7`) is judged by its leading numbers; only a version that does not begin with whole numbers is refused. A program named `hc` that is not the engine, or does not answer, stops setup too: tenawa installs no engine over a program that is there.
- **No engine.** Setup installs version 0.1.21, the version tenawa is tested with, into `~/.local/bin`. No option turns this off. It does the work of the engine's installer itself and runs no script it downloaded:
  1. It downloads the release list `https://releases.herdr.dev/core/0.1.21/manifest.json` and the build that list names for this computer (macOS or Linux, x86_64 or aarch64).
  2. It computes the SHA-256 of the build and compares it with the one in the list. If they differ, nothing is unpacked or installed.
  3. It unpacks the build with `tar` into a folder of its own inside the data folder (`engine-install`, deleted afterwards). What an earlier attempt left in that folder is removed first and never reused; when it cannot be removed, setup stops.
  4. On macOS it checks the signature of the app bundle in the build with `codesign --verify --strict`, against the requirement that the bundle is Herdr's (identifier `dev.herdr.core`, signed through Apple by team `2W9652Q7QR`). Without `codesign` on the `PATH` setup stops. A build without an app bundle has no signature to check. On Linux no signature is checked.
  5. It asks the program that is going to be installed for its version (`--version`, which starts no engine): a build that does not run on this computer is not installed. When the app bundle is what gets installed, that is the bundle's own program, the one the signature covers, and the plain `herdr-core` beside the bundle is never run. Nothing that was downloaded runs before every check that applies to it has passed.
  6. Only then is anything put in place. On macOS, for a user who is not root and a build with an app bundle, setup runs the build's own program, `herdr-core --hc-install-bundle`, in a new empty folder; after 10 minutes it is ended together with everything it started. In every other case setup copies `herdr-core` into `~/.local/bin` with mode 755. Then it makes `hc` a link to `herdr-core`, unless an `hc` is on the `PATH` or something is at `~/.local/bin/hc` already.
- **What the checks rest on.** The SHA-256 is in the release list, which comes from the same server as the build. The signature covers the app bundle and the program inside it, not the plain `herdr-core` beside it. So where the plain program is what gets installed on macOS (a build without an app bundle, or root), the report says that the install rests on the SHA-256 alone; as root, a bundle that is in the build must still pass its signature check first. On Linux no signature is checked, every install rests on the SHA-256 alone, and the report says that too. Setup makes no notarization or revocation check.
- **When the install cannot be done,** nothing is installed and setup stops. For a build that did not pass its SHA-256 or its signature check, the message says so and names no other way to install. In every other case (no `tar`, no `codesign`, a download that fails, a build that does not run here) it ends with the command of the engine's own installer for you to run. When the build's own install program fails or does not finish, what that program had put in place by then is left as it is.
- tenawa never upgrades an engine and never removes one, also not one it installed. For an engine installed as the app bundle, the report's `undo` line says that tenawa does not know where the build's own program put the bundle.

What the report says after an install, on macOS:

```text
- Engine: version 0.1.21 was installed (~/.local/bin/hc); the download was checked against its SHA-256 first. The signature of its app bundle was checked too (codesign), as the engine's own installer does. It was installed as the app bundle Herdr Core.app, by the build's own program (`herdr-core --hc-install-bundle`), as the engine's installer does.
    undo: tenawa never removes the engine. It was installed as the app bundle by the engine's own program (`herdr-core --hc-install-bundle`): what tenawa knows is that herdr-core (and hc, where tenawa linked it) is in ~/.local/bin. Where that program put the bundle Herdr Core.app, and what else it placed, tenawa does not know: follow the engine's own documentation to remove it
```

In this sample the "engine" was a stand-in script in a scratch release folder, and `codesign` a stand-in that accepts everything. The real `herdr-core --hc-install-bundle` ran on two of GitHub's throwaway Macs on 2026-12-14; whether it starts an engine was not looked at.

##### Who starts the engine

`engine_start` is `self` or `external`.

- `self`: when the engine is not running, the tenawa service starts it through your login shell. It uses the `hc` that your login shell finds on its `PATH`; when the login shell finds none, it uses the `hc` or `herdr-core` in `~/.local/bin`, where setup installs the engine, and the service log says so in one line. If neither is there, `Last error` of `tenawa status` names both places. No start file of yours is changed. The service looks every 5 seconds. After a start that failed it waits before it tries again: 5 seconds, then twice as long each time, up to 5 minutes. The wait starts anew when the engine answers or the setting changes. The failed start stands as `Last error` in `tenawa status` until the engine answers again, and the service log gets one line per outage.
- `external`: tenawa never starts the engine. Until something else (the Herdr app) starts it, the tools answer `engine_down`.

Without `--engine-start`, setup picks `external` when the Herdr app (a terminal app that runs on the same engine) is on the computer and `self` when it is not. It looks for `Herdr.app` in `/Applications` and `~/Applications` on macOS, and for `herdr.desktop` in `/usr/share/applications`, `/usr/local/share/applications` and `~/.local/share/applications` on Linux. The Linux part is a guess at how the app is installed there: it was never checked against a real install. A value setup picked is picked again on every run, so it follows the app when you install or remove it. A value you gave as an option stays. If it is `self` and the Herdr app is there, every run prints a warning, because then both tenawa and the app start the engine.

##### The auto-start entry

| | macOS | Linux |
|---|---|---|
| What | launchd user agent `tenawa.service` | systemd user unit `tenawa.service` |
| File | `~/Library/LaunchAgents/tenawa.service.plist` | `~/.config/systemd/user/tenawa.service` |
| How it is loaded | `launchctl bootstrap gui/<your user id> <file>` | `systemctl --user daemon-reload`, `enable`, then `start` (`restart` when the file changed) |
| Starts the service | when you log in, and again when it ends with a failure | when you log in, and again 5 seconds after it ends with a failure |
| The service's log | `service.log` in the data folder | the unit names no file: systemd keeps the output in its journal (`journalctl --user -u tenawa.service`) |
| Taken away by hand | `launchctl bootout gui/<your user id>/tenawa.service`, then `rm` of the file | `systemctl --user disable --now tenawa.service`, then `rm` of the file |

- The entry runs `<full path of tenawa> serve`. The capture line names the program by the same full path. After you move tenawa or install it in another place, run `tenawa setup` again: it rewrites both.
- The entry carries these variables from the environment setup ran in, when they are set: `SHELL`, `TENAWA_CONFIG_DIR`, `TENAWA_DATA_DIR`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_RUNTIME_DIR`, `HC_SESSION`, `HC_SOCKET`.
- **What the report says about the entry.** The `Auto-start` line says what setup knows. ``It is loaded: the service (`tenawa serve`) starts when you log in`` means that the service manager took the entry; the run that wrote the file adds `and was asked to start now`. The line ends with `The service is running: it answers.` only when a tenawa service answered setup, and otherwise with ``Whether it is running now: `tenawa status`.`` Where this run asked the service to start now, setup first waits up to 10 seconds for the service to answer, and, where the service starts the engine (`engine_start` is `self`), for the engine to answer too (the one limit is shared). A service that did not answer in that time is said so (`The service had not answered after 10 seconds.`, then the sentence above), which is not a failed step; an engine that did not answer is said not to have been answering yet, with `tenawa doctor` to look. Nothing is said of what will happen next.
- macOS: when `launchctl` cannot load the entry now, the file stays and the entry loads when you log in next. The report says `It could not be loaded now (...); it loads when you log in next.`
- Linux: the unit file is always in `~/.config/systemd/user`, whatever `XDG_CONFIG_HOME` says in the shell a command runs in. The user's systemd is started at login, not from a shell, and two commands run from two kinds of shell have to name the same file. Where the login itself sets `XDG_CONFIG_HOME` to another place, systemd does not read `~/.config/systemd/user`, and enabling the unit fails there. This was never tried on a real Linux.
- Linux: when `systemctl` cannot read or enable the unit, the step is `FAILED` and the report gives the commands to run by hand (`systemctl --user daemon-reload && systemctl --user enable --now tenawa.service`). Setup does not turn lingering on or off. It reads it (`loginctl show-user`, before it registers the service and again after the wait for it) and says only what it saw: "Lingering for your account was off and is on now (the engine's own guide says that it turns lingering on when it starts), so your services keep running after you log out. To turn it off: `loginctl disable-linger`." when it went from off to on (and then writes `linger turned-on` into its record), "Lingering for your account is on, so your services keep running after you log out." when it is on, and, where it is off or `loginctl` gives no answer, the advice to run `loginctl enable-linger` yourself on a computer nobody stays logged in to. `tenawa uninstall` adds to its "What stays" line that lingering was turned on while setup ran and that tenawa does not turn it off (`--purge` says it too), only when the record says so.
- The report's `undo` line gives the two commands that take the entry away by hand, joined with `;`. Each can be run alone: where the first cannot be run, the second still removes the file, and the entry is then gone at the next login.
- Setup notes in its record ([`setup-made`](#files)) that it loaded (macOS) or enabled (Linux) the entry. On Linux `tenawa uninstall` goes by that note when systemd cannot be told ([below](#what-uninstall-does-with-the-auto-start-entry)).

##### The outside address

The remote entrance listens on `127.0.0.1` only. An outside address is a tunnel in front of it that forwards to `http://127.0.0.1:<[remote] port>`. With `[remote] port = 0` no tunnel can be made.

| `--address` | What setup does |
|---|---|
| `auto` | An address you wrote by hand stays. Otherwise: Tailscale when `tailscale` is on the `PATH`, else Cloudflare when `cloudflared` is. Cloudflare needs a host name as well: `--cloudflare-hostname`, or the host name of a Cloudflare address that an earlier setup made, when the settings hold one. Without a host name setup asks for it in a terminal, and without a terminal it stops before anything is changed, with exit code `2`. With neither program, setup says how to get an address and ends without one, with exit code `0`. |
| `tailscale` | Runs `tailscale funnel --bg <port>` and takes the address Tailscale reports for the funnel. The command gets 60 seconds: when Funnel is not enabled for the Tailscale account it waits for a person in a browser, and the step fails. A funnel that already forwards to tenawa is used as it is, and tenawa never turns it off; so are the three lines a person made by hand under `/tenawa` when all three are there (setup then runs only the status question). When Tailscale serves something else on its port 443, setup does not replace it and the step fails; it then reads the status once more and shows the lines that are missing (it never runs them), where port 443 is already open to the internet. |
| `cloudflare` | Needs `--cloudflare-hostname <NAME>`, a host name in a zone of your Cloudflare account, and a `cloudflared` that is logged in (`cloudflared tunnel login`). A tunnel setup made before keeps its host name, so a later run needs the option only to change it. Setup makes a tunnel named `tenawa` (`cloudflared tunnel create tenawa`), routes the host name to it (`cloudflared tunnel route dns`), writes `tunnel/config.yml` in the data folder, and registers a second auto-start entry (`tenawa.tunnel` on macOS, `tenawa-tunnel.service` on Linux) that runs `cloudflared tunnel --config <that file> run`. A tunnel named `tenawa` that is in the account already is used only when its credentials file (`~/.cloudflared/<id>.json`) is on this computer. |
| `none` | No outside address. What setup had turned on is turned off. The answer is kept in the setup record: a later run needs no `--address`, and its report says `none, as chosen before.` |
| an `https://` address | The same as [`tenawa address set`](#tenawa-address-set). |

- **Only what setup turned on is turned off again.** For Tailscale setup records the port and the path of the funnel it turned on **and the local port it forwards to**, and later turns off exactly that one (`tailscale funnel --https=<port> --set-path=<path> off`; the path is named even when it is `/`, because without it Tailscale turns off every path of that port, yours too). After turning on and after turning off, setup reads what Tailscale serves again: it says the funnel is off only when it is gone, and says it does not know when it cannot look, keeping the record. When Tailscale is signed out or stopped, which shows the same as serving nothing, nothing is forgotten. All of this holds also after you changed `[remote] port`: a run of `tenawa setup` after that change turns the old funnel off first and then turns on the new one, and when the old one cannot be turned off nothing is turned on and the record stays. It goes by what `tailscale funnel status` reports: a recorded funnel that this status no longer shows as forwarding to the recorded local port is taken as off and forgotten, and nothing is turned off. The local port belongs to its `funnel` line only when the `funnel-to` line directly follows it; a line left behind by an older tenawa does not (that was read in the older code, not run). A record of an earlier version has no local port: a funnel on at its place that forwards to tenawa's port is setup's as before, and setup then writes the missing line; nothing on there: the record is forgotten; a funnel there that forwards somewhere else cannot be told apart from one you made yourself, so setup and `tenawa uninstall` leave it on, forget the record, do not fail, and tell you once what is on (its https port, path and where it forwards to, or that it is not a forward to a local port), that the old record carried no port so tenawa cannot tell whether setup turned it on, that it was left on, and, if you did not put it there yourself, the command that turns it off. For Cloudflare it removes its auto-start entry and its `tunnel` folder; the tunnel `tenawa` and its DNS record stay in your Cloudflare account (`cloudflared tunnel delete tenawa` removes the tunnel, and the record is removed in the account).
- **What setup turns on is written to its record at once**: the funnel as soon as it is on, the Cloudflare tunnel before its auto-start entry is registered. When a later step of the same run fails (Tailscale does not report the funnel, the address cannot be used, the settings cannot be written), setup turns it off again at once and says so. When that fails too, it stays in the record, and a later `tenawa setup` or `tenawa uninstall` turns it off.
- **A tunnel program you named that is not on the `PATH`** (`--address tailscale`, `--address cloudflare`) makes the step `FAILED`, with exit code `1`. Nothing is made and nothing is changed: an address made earlier stays in the settings, and so does a kept answer `none`. With `auto` and neither program there it is no failure, as the table says.
- **A tunnel program that is there but fails** makes the step `FAILED`, with what the program said. What is left of the address before depends on its kind. An address of the same kind stays, and so do an address written by hand and a tunnel that was there before setup. A tunnel of the other kind that setup had turned on is off by then, and its address is out of the settings (next item): there is no outside address until a run succeeds, and the message says what became of the old tunnel. On Linux a tunnel unit that systemd cannot take is `FAILED` as well: the address is kept, what was made stays recorded, and a later run takes the unit again.
- **Turning a tunnel off, or changing the kind of address,** turns the old tunnel off first. When that cannot be done, nothing changes: the old address stays in the settings, the command fails and gives the command that turns the tunnel off by hand, and a later run tries again. The message says that the tunnel is still on only where the tunnel program had answered that it is (it goes by that answer also when the order to turn it off then could not be run or took too long); where the program is not there or could not be asked, it says `It may still be on`. One failure comes after a change: a Cloudflare tunnel whose entry was unloaded and whose entry file could not be deleted is off, and the message says so and that it could not be taken away completely.

#### tenawa capture on|off

`tenawa capture on [--shell zsh|bash|fish]` puts one line into the start-up file of your shell and writes `[capture] enabled = true`: both, or neither. Without `--shell` it is the shell that the variable `SHELL` names.

| Shell | Files that get the line |
|---|---|
| zsh | `.zshrc` in `$ZDOTDIR`, else in the home folder |
| fish | `fish/config.fish` in `$XDG_CONFIG_HOME`, else in `~/.config` |
| bash | `~/.bashrc`, and the file a login bash reads: `~/.bash_profile` if it exists, else `~/.bash_login` if it exists. With neither and no `~/.profile`, `~/.bash_profile` is created. A `~/.profile` is never written, and no `~/.bash_profile` is created next to one. |

- A new line becomes the first line of the file; a line that is there already is replaced where it stands, so a file holds it once however often you switch capture on. The line ends with the comment `` # tenawa capture (managed line: `tenawa capture off` removes it) ``, and a line is tenawa's when it holds that comment.
- The rest of the file's contents stays as it is, byte for byte, and the file keeps its permissions (not its extended attributes or ACLs: the file is replaced by a new one). A file that is a symbolic link is written through to the file it points at.
- **`on` changes every file and the setting, or nothing.** It looks at every file first. A file that is read-only, has more than one hard link or belongs to another user is never rewritten, and neither is one that is not text (UTF-8) or one whose folder takes no new file. Then nothing is changed, the setting stays as it was, and the exit code is `1`. The message gives both steps to do instead: add the line to the file yourself, as its first line, then run `tenawa capture on --shell <shell>` again, which finds the line and switches the setting on. Until then capture stays off.
- When a write fails all the same, or the setting cannot be written (a settings file with a mistake, for example), the files this run had changed are put back as they were, and a file it had created is removed again. The message says which of the three happened: no file was changed, the files are what they were before, or the line could not be taken out again of a file it names; `tenawa capture off` takes it out of that one.
- **What another program writes meanwhile is not written over.** `on` and `off` read a file again just before they replace it. When it is no longer what they had read, they start again from what it holds now. A file that has changed again by then is left as it is, and the message says that it keeps changing while tenawa rewrites it.
- bash: when a `~/.profile` exists that does not load `~/.bashrc`, `on` says that a login bash is not captured until it does.
- `tenawa capture off` writes `[capture] enabled = false` first, so capture is off whatever happens to the files. Then it takes the line out of every start-up file of the three shells, and out of every file setup recorded as holding it. A missing file or a link that leads nowhere is no error, and a file that is not text is searched and edited as bytes. A file it could not rewrite is named, with which line to remove by hand, and the exit code is `1`; when the line was taken out of no file at all, `off` says that and that the file named below may still hold it. A file that `on` had created and that holds nothing else is deleted again.
- Every message names a start-up file the same way, as `~/...`.

```text
$ tenawa capture on --shell bash
Capture is on for bash. The capture line is in:
  ~/.bashrc: created with the capture line
  ~/.bash_profile: created with the capture line
  Note: there was no ~/.bash_profile (nor a ~/.bash_login or ~/.profile), so it was created for a login bash. While it is there, a login bash does not read ~/.profile: if another program makes ~/.profile later, add `. ~/.profile` to ~/.bash_profile.
Terminal windows opened from now on become sessions; open ones stay as they are. Undo: tenawa capture off
$ tenawa capture off
Capture is off. The capture line was taken out of:
  ~/.bashrc: deleted (it held nothing but the capture line)
  ~/.bash_profile: deleted (it held nothing but the capture line)
Windows that are captured now stay so until they are closed.
```

What the line does each time a shell starts is described in [security.md](security.md#capture).

#### tenawa address set

`tenawa address set <ADDRESS>` writes the address of a tunnel you made yourself into the settings (`[outside]`, `made_by = "manual"`). Your tunnel has to forward to `http://127.0.0.1:<[remote] port>`. tenawa never touches that tunnel.

- The address is `https://<host>[:port][/path]` and nothing else. The host is a host name or an IPv4 address, the port a number from 1 to 65535. No user name, no `?`, no `#`. Anything else is `invalid_input`.
- A host that is this computer itself is refused, however it is spelled: `localhost`, `127.0.0.1`, `0.0.0.0`, the shorter and the octal or hexadecimal ways of writing those numbers (`127.1`, `2130706433`, `0x7f.0.0.1`), and the same as IPv6 in brackets (`[::1]`). An IPv6 address is not taken as a host at all: the remote entrance serves under a host name or an IPv4 address.
- The address is stored with `https` and the host in lower case, an IPv4 address as its four decimal numbers, and without a `/` at the end. With `[remote] port = 0` the command tells you to set a fixed port, because a tunnel needs one to forward to.
- A tunnel that setup had turned on is turned off first, also one that only the setup record names. When that cannot be done, nothing is changed and the command fails, with the command that turns the tunnel off by hand.
- On a joined computer the command is refused: the outside address belongs to the main computer.
- To undo: `tenawa setup --address none`.

```text
$ tenawa address set https://tenawa.example
Outside address: https://tenawa.example (written by hand). Your tunnel has to forward to http://127.0.0.1:8362. Undo: tenawa setup --address none
The tunnel setup had turned on is off.
```

#### tenawa uninstall

`tenawa uninstall` takes away what setup made, in this order:

1. On a joined computer it leaves the main computer first, as `tenawa leave` does.
2. The capture line, as `tenawa capture off` does.
3. The auto-start entry: it is unloaded first, and its file is deleted only once it is unloaded or was not loaded. The service that entry ran ends with it.
4. The outside address: taken out of the settings, and the tunnel turned off if setup had turned it on, also one that only the setup record names. A tunnel you made yourself is not touched.

**A setup record that cannot be read** (a permission, a folder in its place, bytes that are not text) is not taken for an empty one: `tenawa uninstall` reads it first and then takes nothing away at all (it does not leave the main computer, unload an entry, change a setting, touch a tunnel, remove a file or folder, or purge); it ends with exit code `1` and says which file it is (`setup-made` in the data folder), that nothing was turned off, forgotten or changed, and that you can repair the file or remove it by hand. Removing it means that tenawa no longer knows what setup made, so what setup turned on (a Tailscale funnel, a tunnel and its auto-start entry, the capture line in your start-up files, the service's auto-start entry) then has to be taken away by hand. `tenawa setup` stops the same way before it changes anything. **`--purge` takes the service lock of the data folder before it deletes** and holds it until it is done, because a service that is starting holds that lock up to 20 seconds before its socket exists; when a service holds it, nothing is deleted. A service you start while `--purge` runs says that one is running already, and you start it again afterwards. Asked its state, a service that takes the connection and does not answer is taken as running after 5 seconds. All of this was tested with stand-ins for `launchctl`, `systemctl` and `tailscale` and a scratch home, not against a real service manager.

Each of these is undone only as far as it can be. What cannot be taken away stays exactly as it is: an entry that cannot be unloaded keeps its file, a tunnel that cannot be turned off stays in the settings, a start-up file that cannot be rewritten keeps its line. The command says what is left and how to finish by hand (on standard error, each message starting with `tenawa: `), carries out the other steps, and ends with exit code `1`. Running it again tries again.

A folder setup had created for one of these (`~/Library/LaunchAgents`, for example) is removed again when it is empty, also after you removed the entry's file by hand; a folder that was there before stays. On a computer where setup never ran, uninstall changes nothing and creates nothing.

What stays: the engine, the tenawa program itself, and tenawa's own files in the config folder and the data folder, so that a later `tenawa setup` finds your settings, connections and agent definitions again. To remove the program, delete it the way you installed it: today that is the one file you copied ([README](setup.md#install)).

Exit codes: `0` everything was taken away. `1` something is left: a start-up file that could not be rewritten, an entry that could not be unloaded, a tunnel that could not be turned off, a folder that was not deleted. What is left is said, and running the command again tries again.

A run where everything can be taken away, first without and then with `--purge`:

```text
$ tenawa uninstall
Capture line: taken out of
  ~/.zshrc: changed
Auto-start entry: unloaded and deleted ~/Library/LaunchAgents/tenawa.service.plist
Outside address: taken out of the settings: https://macbook.tailnet.example
  The tunnel setup had turned on is off.
What stays: the engine (tenawa never removes it), tenawa's own files (~/.config/tenawa and ~/.local/share/tenawa; `tenawa uninstall --purge` deletes them), and the program itself (~/.local/bin/tenawa; remove it the way it was installed).
$ tenawa uninstall --purge
Capture line: no start-up file held it.
Auto-start entry: there was none.
Outside address: there was none.
Your own agent definition files: deleted ~/.config/tenawa/agents/aider.toml
tenawa's folders: deleted ~/.config/tenawa, ~/.local/share/tenawa, ~/.config, ~/.local/share
What stays: the engine (tenawa never removes it) and the program itself (~/.local/bin/tenawa; remove it the way it was installed).
```

In this run `~/.config` and `~/.local/share` did not exist before setup, which is why `--purge` removed them too. `aider.toml` is a definition file the test had put there.

##### What uninstall does with the auto-start entry

On macOS (the same rules hold for the tunnel's entry `tenawa.tunnel`, which is usually taken away while the tunnel is turned off):

| What it finds | What it does and says |
|---|---|
| The entry is loaded | `launchctl bootout`, then the file is deleted: `Auto-start entry: unloaded and deleted <file>` |
| `launchctl print` says that there is no such service (it ended with exit code `113`, or said `Could not find service`) | Only the file is deleted: `Auto-start entry: deleted <file> (it was not loaded)` |
| `launchctl print` gives no answer: it did not finish in time, could not be started, or failed in another way | File and entry stay, also where the file is gone already. Exit code `1`, with the commands to run by hand. Run `tenawa uninstall` again when `launchctl` answers. |
| The file is gone, the entry is still loaded | The entry is unloaded: `Auto-start entry: its file was gone already; the entry was still loaded and was unloaded.` |
| No file, nothing loaded | `Auto-start entry: there was none.` |
| `launchctl bootout` fails | File and entry stay. Exit code `1`, with the commands to run by hand. |
| The file is there and `launchctl` is not on the `PATH` | File and entry stay. Exit code `1`, with the commands to run by hand. |

The last row is so because a file in `~/Library/LaunchAgents` is a standing order: launchd loads it at the next login, whatever setup managed to do. tenawa therefore never deletes that file where there is no `launchctl` to ask. This is what it prints then (here with `--purge`, and with capture on before):

```text
$ tenawa uninstall --purge
Capture line: taken out of
  ~/.zshrc: changed
tenawa: the auto-start entry `tenawa.service` could not be unloaded (`launchctl` was not found on PATH), so it was left as it is. Run `tenawa uninstall` again when that is fixed, or take the entry away by hand: run each command on its own:
  launchctl bootout gui/501/tenawa.service
  rm ~/Library/LaunchAgents/tenawa.service.plist
Where the first cannot be run on this computer, the last alone removes the entry: it is then gone at the next login.
Outside address: there was none.
tenawa: tenawa's folders were not deleted, because not everything setup made could be taken away (the auto-start entry is still there): tenawa's settings and its setup record are what lets a later run take that away, so nothing of them was deleted. Finish what is said above, then run `tenawa uninstall --purge` again.
What stays: the engine (tenawa never removes it), tenawa's own files (~/.config/tenawa and ~/.local/share/tenawa; `tenawa uninstall --purge` deletes them), and the program itself (~/.local/bin/tenawa; remove it the way it was installed).
```

Run both commands when you can: the first unloads the entry and ends the service it started, the second deletes its file. After the `rm`, the same `tenawa uninstall --purge` finds nothing left of the entry, says `Auto-start entry: there was none.`, removes the folders setup had made for it and deletes tenawa's folders. Where the `launchctl bootout` could not be run, a service the entry had started keeps running until you log out. The closing `What stays` line names `--purge` in every case: it deletes those folders once nothing setup made is left in effect.

On Linux `systemctl --user disable --now tenawa.service` takes the unit away, and uninstall then says `disabled and deleted` in place of `unloaded and deleted`. When that command fails for any reason (no `systemctl`, or no user systemd, as in a container or a session without a user bus), the unit file is deleted all the same only if both hold: the setup record does not say that setup enabled the unit, and no entry named like the unit lies in a `*.wants` or `*.requires` folder directly under `~/.config/systemd/user`. A unit file alone starts nothing, so that is safe. Otherwise file and unit stay, the exit code is `1`, and the by-hand commands are `systemctl --user disable --now tenawa.service` and `rm` of the unit file. This paragraph is read from the code. The automatic tests that go through it have run on GitHub's Linux image, with a stand-in `systemctl`: nothing of it was ever run with a real systemd.

##### Deleting tenawa's own files (--purge)

`tenawa uninstall --purge` deletes tenawa's own files as well: the config folder and the data folder. The engine is never removed.

- **It deletes nothing while anything setup made is still in effect**: this computer is still joined, capture is still on in the settings, a start-up file still holds the line or could not be read, an auto-start entry is still there, a tunnel setup turned on was not taken away completely, or the settings cannot be read. The settings and the setup record are what lets a later run take those things away, so they stay. The command says what is still in effect and to run `tenawa uninstall --purge` again; the exit code is `1`. A `settings.toml` with a mistake therefore blocks `--purge` until you correct or delete it.
- **Both folders are looked at before anything is deleted in either.** A folder that holds only what tenawa knows is emptied entry by entry and then removed: tenawa's own files, and in the config folder the `agents` folder with your agent definition files, which are named as they are deleted.
- **A folder that holds anything else is kept whole**: nothing in it is deleted, not tenawa's own files either. tenawa does not take a folder for its own by the names in it. A `settings.toml` that cannot be read as tenawa's settings keeps the whole config folder. The sub-folder `tunnel` counts as tenawa's only when it holds nothing but `config.yml` and `cloudflared.log`, and `engine-install` only when it holds nothing but `hc.tar.gz`, `unpacked/` and `work/`. For a kept folder the message names the unknown entries and the entries that carry a name tenawa uses. Those are the ones to delete by hand; deleting the folder is never the advice.
- **One kept folder keeps the other.** When either folder has to be kept, nothing is deleted in either, and the exit code is `1`:

  ```text
  $ tenawa uninstall --purge
  Capture line: no start-up file held it.
  Auto-start entry: unloaded and deleted ~/Library/LaunchAgents/tenawa.service.plist
  Outside address: there was none.
  tenawa: ~/.config/tenawa holds what tenawa did not put there (notes.txt), so nothing in it was deleted. What carries a name tenawa uses there: settings.toml. To have those gone, delete exactly those yourself; the folder and everything else in it stay yours.
  tenawa: Nothing was deleted in tenawa's other folder either. Clear up what is said above, then run `tenawa uninstall --purge` again: it deletes both.
  What stays: the engine (tenawa never removes it), tenawa's own files (~/.config/tenawa and ~/.local/share/tenawa; `tenawa uninstall --purge` deletes them), and the program itself (~/.local/bin/tenawa; remove it the way it was installed).
  ```

  `notes.txt` is a file the test had put into the config folder.

- **Nothing at all is deleted** when one of the two folders is `/`, is the home folder or holds it, is a symbolic link (however its name is written: `link/` and `link/.` are the link), is named with `..`, or holds anything of the engine.
- The config folder is deleted first, then the data folder, and in it the setup record last. A purge that stops midway says what was already deleted, and running the same command again deletes the rest.
- The folders above them (`~/.config`, `~/.local/share`) are removed only when setup had created them and they are empty.
- While a tenawa service still runs, `--purge` does not delete the two folders, says so, and ends with exit code `1`. After unloading the auto-start entry, uninstall waits up to 10 seconds for the service to end: until it stops answering and, for `--purge`, until it has let go of the lock of the data folder (one wait of 10 seconds for both). A service somebody started by hand keeps running: uninstall prints its process id and the `kill` command.

## The settings file

`settings.toml` in the config folder (`~/.config/tenawa/` unless moved, see [Files](#files)). It is meant to be read and edited by a person.

- A missing file means nothing is chosen yet: every number has its default and every choice is unset.
- A file with a mistake is reported with the problem named, and is never replaced by defaults. A key tenawa does not know is a mistake too, so a typing error is not silently ignored. `tenawa status` shows the problem as `Last error`. Until it is corrected, every tool answers `internal` to every caller (an inside caller with the problem named, a connection with the sentence that the owner has to fix the settings file), `tenawa setup` and `tenawa capture on` stop without changing anything, and `tenawa uninstall --purge` deletes nothing.
- When tenawa itself writes the file (`tenawa setup`, `capture on|off`, `address set`, `uninstall`, `join`, `leave`), it writes every value. Comments you added are not kept.

| Key | Values | When unset |
|---|---|---|
| `language` | `en`, `ko`: the language of text written for a person | English. On Windows, where no command writes it: the display language of the Windows account (Korean if that is Korean, English otherwise) |
| `role` | `main`, `member` | this computer is on its own, which works like `main` |
| `engine_start` | `self`: the service starts the engine when it is down, in the environment of your login shell. `external`: something else (the Herdr app) starts it. Written by `tenawa setup` | tenawa never starts the engine |
| `herdr_show_opened` | `true`: a session tenawa opens (`start_session`, `open_terminal`, `new_project`, `new_branch`) also gets the label `herdr.space` = `tenawa`, which makes the Herdr app list it as a tab in a space whose id is `tenawa` (the app names the space after the folder of the first session). `false`: it does not. The label is put on when the session starts; a session that already runs and a captured window never get it. Closing that tab or space in the app ends the session. Nothing writes this key unless you do, and a file with it is refused by a version of tenawa that does not know it: delete the line before you go back to such a version | on when `engine_start` is `external` (setup picks that when the Herdr app is on the computer; it may also be chosen without the app, and then the label does nothing), off with `self` or with no `engine_start` |
| `start_mode` | `ask`: an agent is started without the arguments of its no-permission mode, so it asks as its own settings say. Two built-ins differ, by their own documents: `pi` asks nothing before a tool call in any mode, and `vibe` by default accepts file edits without asking (its default policy is `accept-edits`). `bypass`: it is started with them (`bypass_args` of its definition). `tenawa setup --start-mode` writes it | `start_session` without `bypass` is refused, and so are `new_project` and `new_branch` |
| `default_agent` | the name of an agent definition. `tenawa setup --default-agent` writes it | a call that names no `agent` is refused |
| `projects_dir` | the folder `new_project` makes folders in | `new_project` needs `root` |
| `limits_url` | an address that answers with account limits as JSON | limits are read directly |
| `host` | this computer's name among the computers | the computer's own name |
| `main_address` | on a joined computer: the main computer's address (written by `tenawa join`) | |
| `main_ca_file` | on a joined computer: a PEM file of certificate authorities trusted for the main address in addition | |

| Table and key | Default | Meaning |
|---|---|---|
| `[capture]` `enabled` | unset (off) | Capture on or off. Written by `tenawa capture on\|off`. With `false` no window is captured even where a start-up file still holds the capture line. |
| `[capture]` `time_limit_ms` | `1000` | The longest a capture may take before the ordinary shell opens instead. |
| `[capture]` `holder_check_s` | `5` | How often the service looks for captured sessions whose window is gone. |
| `[login]` `request_ttl_s` | `600` | How long a request waits for approval. |
| `[login]` `access_ttl_s` | `3600` | How long an access token of a login works before the app renews it. |
| `[login]` `refresh_ttl_s` | `2592000` (30 days) | How long a login that is not used stays renewable. Every renewal starts it anew. |

The three `[login]` lifetimes are at least `1` and at most `315360000` (ten years); a file with a value outside that is refused and the message names the key. A file that cannot be read at all is reported by the kind of mistake and its line and column, never with the words of the file.
| `[remote]` `enabled` | unset | Unset: the entrance listens as soon as there is an outside address or a connection. `true`: always. `false`: never. On a joined computer (`role = "member"`) it never listens, whatever this key says. |
| `[remote]` `port` | `8362` | The port on `127.0.0.1`. `0` lets the operating system choose. There is no setting for another interface. |
| `[remote]` `allowed_origins` | `[]` | Origins of web pages (`https://app.example`) whose requests are taken besides the entrance's own. |
| `[alerts]` `batch_window_s` | `20` | `done` and `exited` alerts are collected this long from the first one, then sent together. |
| `[alerts]` `reminder_after_s` | `900` | A wait that is still the same this long after it was delivered is reminded once. |
| `[alerts]` `retry_start_s` | `5` | The first retry delay of a failed delivery; it doubles each time. |
| `[alerts]` `retry_cap_s` | `300` | The longest retry delay. |
| `[alerts]` `webhook_timeout_s` | `10` | How long a webhook's answer is waited for. |
| `[alerts]` `retention_days` | `30` | Older alerts are deleted. The longer of this and `[history]` `retention_days` also decides how long tenawa remembers that a session ended hidden ([`ended-hidden.json`](#files)). |
| `[alerts]` `default_kinds` | `["needs_you", "error"]` | The kinds a new alert target gets when it names none. |
| `[history]` `retention_days` | `30` | Older calls are deleted from the history. The longer of this and `[alerts]` `retention_days` also decides how long tenawa remembers that a session ended hidden. |
| `[limits]` `changes_per_minute` | `120` | The runaway guard, per caller. `0` switches it off. |
| `[limits]` `launches_per_hour` | `30` | The same for calls that start a session or terminal. A test that starts about thirty sessions in an hour gets `slow_down` with `retry_after_s`; a test lab raises this number in the settings file of its own configuration folder, never in the owner's. |
| `[redaction]` `extra_patterns` | `[]` | Regular expressions added to the built-in redaction patterns. The whole match is replaced, or only the group named `secret` if the pattern has one. |
| `[outside]` `address` | no table | The outside address (`https://...`). Written by `tenawa setup` and `tenawa address set`. |
| `[outside]` `made_by` | | How the address was made: `tailscale`, `cloudflare` or `manual`. Required with `address`. For `manual` tenawa never turns a tunnel on or off. |

These must be at least 1: `time_limit_ms`, `holder_check_s`, the three `[login]` times, `retry_start_s`, `webhook_timeout_s` and both `retention_days`. `retry_cap_s` must not be smaller than `retry_start_s`.

An example that the program accepts:

```toml
language = "en"
role = "main"
engine_start = "self"
start_mode = "ask"
default_agent = "claude"
projects_dir = "/Users/you/projects"

[capture]
enabled = false

[remote]
allowed_origins = ["https://app.example"]

[redaction]
extra_patterns = ["corp_[a-z0-9]+"]

[outside]
address = "https://tenawa.example"
made_by = "manual"
```

## Agent definition files

An agent definition describes one agent program: how to recognize it when it runs, how to start it, and where its conversation logs and account limits are. Two are built in: `claude` (Claude Code) and `codex` (Codex CLI). To add another agent, put a file `<anything>.toml` into the folder `agents` of the config folder. `tenawa agents` lists the definitions that were read and the files that were skipped, with the reason; a skipped file does not stop the others. A file you add, change or remove counts from the next call on: the service does not have to be restarted.

```text
$ tenawa agents
Agent definitions:
  claude        built-in
  codex         built-in
  agy           built-in
  opencode      built-in
  cursor-agent  built-in
  grok          built-in
  devin         built-in
  gemini        built-in
  qwen          built-in
  kiro          built-in
  copilot       built-in
  goose         built-in
  amp           built-in
  aider         built-in
  cline         built-in
  crush         built-in
  droid         built-in
  kilo          built-in
  vibe          built-in
  auggie        built-in
  cn            built-in
  pi            built-in
No file was skipped.
```

| Key | Meaning |
|---|---|
| `name` | Required. The name callers use. 1 to 32 characters of `a-z`, `0-9`, `-`, `_`, starting with a letter or a digit. The built-in names (`claude`, `codex`, `agy`, `opencode`, `cursor-agent`, `grok`, `devin`, `gemini`, `qwen`, `kiro`, `copilot`, `goose`, `amp`, `aider`, `cline`, `crush`, `droid`, `kilo`, `vibe`, `auggie`, `cn`, `pi`) cannot be redefined. |
| `programs` | Required. File names that identify the running program: the name the operating system reports, or the name it was started under. |
| `interpreters` | Interpreters the agent may run under (`node`, `python3`). When the foreground program is one of them, the script it runs is compared with `programs`. |
| `command` | Required. The program to start and its fixed arguments. It is run as given, without a shell. |
| `prompt_args` | The arguments that carry the prompt, added last and only when there is a prompt (default `["{prompt}"]`). `{prompt}` appears exactly once and is replaced by the prompt, every character unchanged. An empty list (`[]`) says that the agent takes no prompt at its start: it is started without the prompt and `prompt_sent` is `false`. Write it for a program that would run a prompt that names one of its subcommands and has no form that prevents it. |
| `prompt_at_start` | Which prompts `prompt_args` hands over: `any` (the default: every prompt) or `several_words`. With `several_words` a prompt is handed over only when it has two or more words (whitespace or U+FEFF between two other characters; U+FEFF is counted because some programs cut it from the ends of an argument), its first word is none of `subcommands`, and its first word does not start with `-`; any other prompt is held back, and `prompt_sent` is `false`. It is for a program that runs a prompt that names one of its subcommands and has no form that prevents it: no single argument that holds whitespace is the name of a command. Not allowed with an empty `prompt_args`. |
| `subcommands` | Allowed only with `prompt_at_start = "several_words"`: names of the program's subcommands, each a single word. A prompt whose first word is one of them is held back too. |
| `bypass_args` | Added when the start mode is `bypass`: the arguments of the agent's mode that does not ask for permission. When the definition has none, tenawa adds nothing. |
| `status_args` | Added on every start, for an agent that reports its status only when told to. |
| `[[screens]]` | Optional, up to 8 tables: a first question that the agent puts on its screen without reporting a state (see "An agent that asks its first question without saying so" above). `kind` is `permission`, `auth` or `question`. `all` is a list of up to 8 literal pieces of text, 3 to 120 characters each, that must all occur in the visible screen; `last_line` is a list of the same kind that must all occur in the last non-empty line (what was typed after the prompt does not matter). `tail_lines` is optional, a whole number from 1 to 60, and allowed only in a table that has `all`: the pieces of `all` must then occur within the last that many non-empty lines of the screen, not further up (a line the terminal wraps counts as the lines it is drawn in); without it the whole visible screen counts. It is for a program that is answered by drawing its next screen below the old question, which stays. A table holds at least one piece in one of the two lists. Runs of whitespace count as one space; there is no pattern language. Name the line that shows the question open (the selected choice, or the prompt itself as the last line), so the answered question does not match. |
| `limits` | How account limits are read: `claude` or `codex`. |
| `[history]` `path` | The folder of the agent's conversation logs: a full path, or one that starts with `~`. |
| `[history]` `format` | The log format: `claude` or `codex`. |

A key that is not in this table makes the file invalid. An agent without `limits` or `[history]` can still be recognized and started; its limits and past conversations are not available.

The built-in definitions:

| | `claude` | `codex` |
|---|---|---|
| `programs` | `["claude"]` | `["codex"]` |
| `interpreters` | `["node"]` | `["node"]` |
| `command` | `["claude"]` | `["codex"]` |
| `prompt_args` | `["--", "{prompt}"]` | `["--", "{prompt}"]` |
| `prompt_at_start` | `several_words` | `any` |
| `subcommands` | the 22 names and aliases the help of Claude Code 2.1.331 lists (`agents`, `attach`, `auth`, `auto-mode`, `doctor`, `gateway`, `import`, `install`, `logs`, `mcp`, `plugin`, `plugins`, `purge`, `respawn`, `rm`, `setup-token`, `stop`, `kill`, `ultrareview`, `update`, `upgrade`, `help`) | `[]` |
| `bypass_args` | `["--dangerously-skip-permissions"]` | `["--dangerously-bypass-approvals-and-sandbox"]` |
| `status_args` | `[]` | `["--no-daemon"]` |
| `limits` | `claude` (reads nothing: the status is always `unknown`) | `codex` |
| `[history]` | `~/.claude/projects`, format `claude` | `~/.codex/sessions`, format `codex` |

Four more are built in. They have no `interpreters`, no `limits` and no `[history]`: tenawa starts and recognizes them, and their past conversations and account limits are not available.

| | `agy` (Antigravity CLI) | `opencode` (OpenCode) | `cursor-agent` (Cursor's terminal agent) | `grok` (Grok Build) |
|---|---|---|---|---|
| `programs` | `["agy"]` | `["opencode"]` | `["cursor-agent"]` | `["grok"]` |
| `command` | `["agy"]` | `["opencode"]` | `["cursor-agent"]` | `["grok"]` |
| `prompt_args` | `["--prompt-interactive={prompt}"]` | `["--prompt={prompt}"]` | `["agent", "--", "{prompt}"]` | `["--", "{prompt}"]` |
| `prompt_at_start` | `any` | `any` | `several_words` | `any` |
| `subcommands` | `[]` | `[]` | the 28 names and aliases that its help and its script list (`persist`, `install-shell-integration`, `uninstall-shell-integration`, `login`, `logout`, `mcp`, `plugin`, `worker`, `status`, `whoami`, `models`, `team`, `bedrock`, `about`, `update`, `upgrade`, `install`, `acp`, `create-chat`, `generate-rule`, `rule`, `ls`, `resume`, `opus`, `sonnet`, `gpt5`, `gpt-5`, `help`) | `[]` |
| `bypass_args` | `["--dangerously-skip-permissions"]` | `["--auto"]` | `["--force"]` | `["--always-approve"]` |
| `status_args` | `[]` | `[]` | `[]` | `[]` |

Three more are built in from the programs' own help: `devin` (Devin CLI 3000.16.16), `gemini` (Gemini CLI 0.56.0) and `qwen` (Qwen Code 0.22.0), all read on 2026-12-16. On 2026-12-17 each was started once through tenawa in an isolated test lab on one Mac; what that showed, and what it did not, is in "What real starts showed" below. They have no `limits` and no `[history]`; `gemini` and `qwen` are node scripts.

| | `devin` (Devin CLI) | `gemini` (Gemini CLI) | `qwen` (Qwen Code) |
|---|---|---|---|
| `programs` | `["devin"]` | `["gemini"]` | `["qwen"]` |
| `interpreters` | `[]` | `["node"]` | `["node"]` |
| `command` | `["devin"]` | `["gemini"]` | `["qwen"]` |
| `prompt_args` | `["--", "{prompt}"]` (a positional argument without `--` is a path that opens the desktop app) | `["--prompt-interactive={prompt}"]` | `["--prompt-interactive={prompt}"]` |
| `prompt_at_start` | `several_words` | `any` | `any` |
| `subcommands` | the 24 names and aliases its help lists (`auth`, `mcp`, `models`, `doctor`, `rules`, `skills`, `plugins`, `cloud`, `desktop`, `list`, `ls`, `rm`, `ssh`, `forward`, `update`, `version`, `completion`, `migrate`, `sandbox`, `setup`, `uninstall`, `acp`, `daemon`, `help`) | `[]` | `[]` |
| `bypass_args` | `["--permission-mode", "dangerous"]` ("auto-approves all tools", by its help; the mode `autonomous` needs `--sandbox` and is not used) | `["--yolo"]` ("Automatically accept all actions") | `[]` (its help shows no option that turns permission questions off, and none is guessed: in the start mode `bypass` tenawa adds nothing and the result says `bypass: false`) |
| `status_args` | `[]` | `[]` | `[]` |

A second group is built in the same way, from the vendor's own release of each program, unpacked in a scratch folder with an empty home and no network (read on 2026-12-16; only `--version` and `--help` were run, and `chat --help` for kiro-cli, `run --help` and `session --help` for goose; aider was installed from PyPI into a scratch environment): `kiro` (Kiro CLI 3.11.0, whose program is `kiro-cli`), `copilot` (GitHub Copilot CLI 1.0.127), `goose` (Goose 1.63.0), `amp` (Amp 0.0.1797408042-g74cf27) and `aider` (Aider 0.86.2). On 2026-12-17 each was started once through tenawa in an offline test lab, signed out, so only their first screens were seen (see "What real starts showed" below). They have no `limits` and no `[history]`.

| | `kiro` (Kiro CLI) | `copilot` (GitHub Copilot CLI) | `goose` (Goose) | `amp` (Amp) | `aider` (Aider) |
|---|---|---|---|---|---|
| `programs` | `["kiro-cli"]` (the name callers use is `kiro`) | `["copilot"]` | `["goose"]` | `["amp"]` | `["aider"]` |
| `interpreters` | `[]` | `["node"]` (when installed through npm, a node launcher starts it) | `[]` | `[]` | `["python3", "python"]` (a Python console script) |
| `command` | `["kiro-cli", "chat"]` | `["copilot"]` | `["goose", "session"]` | `["amp"]` | `["aider"]` |
| `prompt_args` | `["--", "{prompt}"]` | `["--interactive={prompt}"]` | `[]` (no prompt is put on the command line: the agent is started without it and the prompt is sent with `say`) | `[]` (no prompt is put on the command line: the agent is started without it and the prompt is sent with `say`) | `[]` (no prompt is put on the command line: the agent is started without it and the prompt is sent with `say`) |
| `prompt_at_start` | `any` | `any` | `any` | `any` | `any` |
| `subcommands` | `[]` | `[]` | `[]` | `[]` | `[]` |
| `bypass_args` | `["--trust-all-tools"]` ("Allows the model to use any tool to run commands without asking for confirmation") | `["--allow-all"]` ("Enable all permissions (equivalent to --allow-all-tools --allow-all-paths --allow-all-urls)") | `[]` (its help shows no such option) | `[]` (its help shows no such option) | `["--yes-always"]` ("Always say yes to every confirmation") |
| `status_args` | `[]` | `[]` | `[]` | `[]` | `[]` |

A third group was added on 2026-12-17 in the same way (only `--version`, `--help` and `<subcommand> --help` were run, in a scratch folder with an empty home, a minimal `PATH` and the network switched off; the program was not started at that point, not signed in, and nothing was sent to a model; later on 2026-12-17 each of the eight programs of this group was started three times, see "What real starts showed" below): `cline` (Cline CLI 3.0.77), from its npm package installed with the package's install scripts switched off. It has no `limits` and no `[history]`.

| | `cline` (Cline CLI) |
|---|---|
| `programs` | `["cline", ".cline"]` (the npm package is a node script that runs a native program as a child process; after the package's install step the child is the file `.cline`, so the OS names it that) |
| `interpreters` | `["node"]` |
| `command` | `["cline", "-i", "--auto-approve=false"]` (`-i` is the interactive terminal interface: without it a prompt is a one-shot run in yolo mode, by the help; `--auto-approve` is `true` unless told, so `=false` makes the start mode `ask` ask) |
| `prompt_args` | `["{prompt}"]` (a positional argument, not behind `--`) |
| `prompt_at_start` | `several_words` |
| `subcommands` | `auth config plugin skill connect mcp doctor history h local hook schedule hub update version kanban dashboard help`: the commands and the alias `h` of its help, `help` (a program of this kind adds it by itself), and `dashboard`, which the program registers hidden and its help does not list (read in the strings of its native program, not in the help) |
| `bypass_args` | `[]` (the program has `--auto-approve=true`, but the `=false` of `command` stays in every start and a definition can only append, so a bypass would put both values on one command line; which one the program takes is not documented and was not seen: in the start mode `bypass` tenawa adds nothing and the result says `bypass: false`) |
| `status_args` | `[]` |

What a person should know before starting Cline CLI through tenawa, from its help and its README (not seen, except where it says so): `cline auth` has to have been run, outside tenawa, before there is a model; a folder that is not trusted is refused by its subcommands, and the interactive start asks that question first in a new folder (seen once on 2026-12-17); it updates itself in the background and may start a background hub process of its own (`cline hub`, `cline doctor fix` ends all of them). Seen once on 2026-12-17: of its two processes (the node script, the native program) the engine reported the node script; both are recognized.

`crush` (Crush v1.0.0, Charm) joined it from the release archive of the vendor (its SHA-256 equal to the line of the release's `checksums.txt`), unpacked in the same kind of scratch folder, and `--version`, `--help`, the help of seven subcommands and some flags followed by `--version` were run (never `crush login`; not started when it was read). It was started afterwards, signed out: see "What real starts showed" below. A native program: `programs` `["crush"]`, no interpreters. `command` `["crush"]`; `prompt_args` `[]` (the only command that takes a prompt is `crush run [prompt...]`, "Run a single prompt in non-interactive mode and exit", so the agent is started without the prompt and the prompt is sent with `say`; `prompt_sent` is always `false`); `prompt_at_start` `any`; `subcommands` `[]` (no prompt is on its command line, so no list is needed; its help does not list `man`, `schema`, `auth` (an alias of `login`) and `plugins` (an alias of `plugin`), which answered `crush <name> --help` among 110 names tried, so other hidden commands are not ruled out); `bypass_args` `["--yolo"]` (`-y`: "Skip permission prompts ... block dangerous commands"; the option counts, so it is given once, and `-yy`, which also allows the dangerous ones, is not used); `status_args` `[]`. Its licence is the Functional Source License 1.1 with an MIT future license (FSL-1.1-MIT, the `LICENSE.md` of the archive), which is not an open-source licence as the term is usually meant; tenawa starts the program a person installed and ships none of it. Not seen: which of its processes (a client may start a server of its own) the engine reports as the foreground one, its first questions, its state.

`droid` (Droid 1.35.0, the Factory CLI) was read from the release archive of the vendor for macOS (arm64). The vendor's install script was downloaded as text and read, not run: it only fetches that archive and its `.sha256` from fixed addresses and checks them; the archive's SHA-256 equals the vendor's published one. `--version`, `--help`, the help of six subcommands and some flags were run in the same kind of scratch folder (never signed in, not started when it was read). It was started afterwards, signed out: see "What real starts showed" below. `programs` `["droid"]`, `interpreters` `["node"]` (the npm package `@factory/cli` is a node script when its install scripts are off); `command` `["droid"]`; `prompt_args` `["{prompt}"]` (the help's example is `droid "review app.tsx"`, which starts the interactive mode with a first prompt; `droid exec` is the one-shot and is not used); `prompt_at_start` `several_words` with the `subcommands` of its help and `help`, and six commands its help does not list (`exit-courier`, `record-triage-input`, `session-index-refresh`, `wiki-read`, `wiki-search`, `wiki-upload`), which answered `droid <name> --help` with their own usage when names taken from the program's own string table were tried (only that part of the table was tried: other hidden commands are not ruled out), and five names held back as a caution (`dataset`, `evals`, `import`, `loop`, `work-item`: asked for `--help` the program says "unknown command" where another unknown word gets its main help; none seen to run); `bypass_args` `[]` and `status_args` `[]`. There is no option for the start mode `bypass`: the option that skips all permission checks, `--skip-permissions-unsafe`, is listed only under `droid exec`, and for the interactive command the program said it "is not a droid command, so droid read it as a prompt" (seen without a terminal); its `--auto <low|medium|high>` ("Autonomy level") is not said by its help to turn the questions off, so it is not guessed to. So the mode `bypass` starts it as `ask` does and the result says `bypass: false`. From its help, not seen: it needs a sign-in; even `--version` writes files into the home (`~/.factory`); `--no-telemetry` and `--no-cloud-sync` exist, which suggests that telemetry and syncing the contents of sessions are on unless told, and tenawa adds neither; `droid update` installs new versions.

`kilo` (Kilo Code CLI 7.9.0) is a fork of OpenCode, so `opencode` and `kilo` are two built-ins whose help is alike. It was read from the vendor's release archive (its SHA-256 equal to the line of the release's `kilo-cli-SHA256SUMS`) in the same kind of scratch folder: `--version`, `--help`, the help of five subcommands and flags followed by `--help` or `--version` (never signed in, not started when it was read). It was started afterwards, signed out: see "What real starts showed" below. Nothing is copied from `opencode` by resemblance: `programs` `["kilo", "kilocode", ".kilo"]` (the npm package `@kilocode/cli` has the bin names `kilo` and `kilocode`, one node launcher, and its install step links the native program as `.kilo`), `interpreters` `["node"]`, `command` `["kilo"]`, `prompt_args` `["--prompt={prompt}"]` (the positional `[project]` is a folder; `kilo run` is a one-shot; the prompt is a value, so no list of its commands is needed, and its help does not list `generate` and `account`, which answered `kilo generate --help` and `kilo account --help` with their own usage among 196 names tried: other hidden commands are not ruled out), `bypass_args` `["--auto"]` ("auto-approve permissions that are not explicitly denied (dangerous!)", default `false`, so `ask` adds nothing), `status_args` `[]`. A running program is told to be `kilo` or `opencode` by its name and nothing else. Not seen: which of the launcher and the native program the engine reports, whether the prompt arrives as the first message, any state; it writes `~/.cache/kilo`, `~/.local/state/kilo` and `~/.local/share/kilo` even for `--help`.

`vibe` (Mistral Vibe 3.2.4) was read from its PyPI wheel (the SHA-256 equal to the index's), installed with uv into a scratch virtual environment, with an empty home and the network switched off while it ran: `--version`, `--help`, the help of four subcommands, flags followed by `--version`, and `vibe config schema` (it prints the schema of its config file without starting a session). Never signed in, no key, not started when it was read. It was started afterwards, signed out: see "What real starts showed" below. A Python console script that hands over to a native program: by the package's launcher (read, not run) the script only `exec`s the bundled `vibe-rs`, keeping `argv[0]` as the name the user typed, so the lasting process is named `vibe-rs` with `argv[0]` `vibe`; `programs` `["vibe", "vibe-rs"]`, `interpreters` `["python3", "python"]` (for the moments before the exec, as seen for Aider; none of it seen for Vibe, and an earlier text here that said the process stays Python was wrong). `command` `["vibe"]`; `prompt_args` `["{prompt}"]` (the positional `[INITIAL_PROMPT]`; `-p` is the one-shot headless mode and is not used); `prompt_at_start` `several_words` with the subcommands `mcp config logout update help` (from its help); no hidden command was found among 125 names tried with `--help`, which does not rule one out; `bypass_args` `["--auto-approve"]` (alias `--yolo`: "Approves all tool calls without prompting"); `status_args` `[]`. Two things in that option's own help: the policy is saved with the session, so a session started with it stays in auto-approve when resumed, and it is ignored where an administrator's config forbids it, while the result still says `bypass: true`. The start mode `ask` adds nothing: the program's own schema gives its default policy as `accept-edits`, not "approve everything". From its own config schema, not seen running: usage telemetry to Mistral and update checks are on by default (tenawa changes neither); it needs a key or a sign-in before there is a model; `vibe update` asks to install a new version.

`auggie` (Augment CLI 1.3.0) was read from its npm package `@augmentcode/auggie` (no install script), installed into a scratch folder, with an empty home and the network switched off: `--version`, `--help`, the help of four subcommands and flags followed by `--version`; never signed in (`auggie auth login` was not run), not started when it was read. It was started afterwards, signed out: see "What real starts showed" below. A node script: `programs` `["auggie", "auggie-v2.mjs"]`, `interpreters` `["node"]`; `command` `["auggie"]`; `prompt_args` `["{prompt}"]` (the help's example `auggie "List all .ts files in src/"` is the interactive mode with a first prompt; `-p` is the one-shot); `prompt_at_start` `several_words` with the `subcommands` of its help, `help` and `login` (a caution: the help has only `auth login`), and five names its help does not list (`logout`, `cosmos`, `plugin`, `models`, `git-credential-helper`), read in the dispatch code of its bundled `auggie-v2.mjs`; hidden commands are not ruled out; `bypass_args` `[]` and `status_args` `[]`. Its help names no option that approves all tool calls (`--permission` is a rule per tool), so the mode `bypass` starts it as `ask` does and the result says `bypass: false`. A known gap: its help lets a message be preceded by `@files`, so a prompt that starts with `@` may be read as a file reference, and a definition cannot hold such a prompt back. From its help and its licence file, not seen running: it needs `auggie auth login` and a subscription; the first start in a workspace may ask whether to index it, a question that holds a prompt handed over at the start; telemetry export is off unless `--enable-otel` is given; the package's licence is proprietary, forbids redistributing the program and embedding it in commercially sold software, and says internal scripting and automation are permitted (tenawa starts the program a person installed and ships none of it).

`cn` (Continue CLI 1.5.47) was read from its npm package `@continuedev/cli` (no install script; its only lifecycle script is the source repository's `prepare`), installed into a scratch folder, with an empty home and the network switched off: `--version`, `--help`, the help of three subcommands and flags followed by `--version`; never signed in, not started when it was read. It was started afterwards, signed out: see "What real starts showed" below. Licence in its `package.json`: Apache-2.0. A node script: `programs` `["cn", "cn.js"]`, `interpreters` `["node"]`; `command` `["cn"]`; `prompt_args` `["{prompt}"]` (the positional `[prompt]`; `-p` is the print mode and is not used); `prompt_at_start` `several_words` with the subcommands `ls checks review help` (the first three from its help) and `serve`, which the package registers hidden and its help does not list (read in the package's `dist/index.js`); `bypass_args` `["--auto"]` ("Start in auto mode (all tools allowed)"); `status_args` `[]`. **A known limit:** a running program is told to be `cn` by its file name, and the name has two letters; a definition cannot ask for the interpreter, so any program that is itself called `cn` is taken for this agent whoever made it. What is not taken: a `cn` script of another interpreter (Python, shell) and `node` running another script. From its help, not seen: it needs a sign-in or a config before there is a model; even `--version` writes `~/.continue/logs/cn.log`.

`pi` (the pi coding agent 1.10.0) was read from its npm package `@earendil-works/pi-coding-agent` (the older `@mariozechner` package is deprecated and was not used; no install script), installed into a scratch folder, with an empty home and the network switched off: `--version`, `--help`, the help of six subcommands and flags followed by `--version`; never signed in, not started when it was read. It was started afterwards, signed out: see "What real starts showed" below. Licence: MIT. **It asks nothing before a tool call, in any mode:** its own `docs/security.md` begins "Pi can read, change, and execute files with the permissions of the account that started it, and it does not ask for approval before every tool call", and its help has no option for tool approvals (`--approve` is project trust, `--tools` and `--exclude-tools` change which tools exist). So `bypass_args` is `[]` and the result's `bypass: false` does not mean that it will ask; a session of it has the permissions of its user whatever the start mode. A node script: `programs` `["pi"]`, `interpreters` `["node"]` (the real file name `cli.js` is too common to list); `command` `["pi"]`; `prompt_args` `["{prompt}"]` (the help's example `pi "List all .ts files in src/"` is the interactive mode with a first prompt; `-p` is the one-shot); `prompt_at_start` `several_words` with the subcommands `install remove uninstall update list config auth mcp help` (the first words that the start function of the package's bundle tells apart, read there, not in the help; no hidden one was found) (`pi update` with no target updates pi itself); `status_args` `[]`. **Two known limits:** a running program is told to be `pi` by its file name, which has two letters, and a definition cannot ask for the interpreter, so any program that is itself called `pi` is taken for this agent whoever made it; and a message may be preceded by `@files`, so a prompt that starts with `@` may be read as a file reference. From its help and docs, not seen: it needs `pi auth login` or a provider key before there is a model; even `--help` writes `~/.pi/agent`; a folder with `.pi/` resources asks for a project-trust decision first.

**A prompt is never run.** A prompt comes from whoever calls tenawa, so it must reach the agent as a prompt whatever it says, also when it is exactly the name of one of the program's subcommands (`update`, `logout`, `help`). What each program does with such a first argument was tried on 2026-11-25 with the program signed out and without a network, so that nothing could be started or changed:

- `claude` (2.1.331): `claude -- mcp` printed the help of `claude mcp`. Claude Code runs the subcommand, also after `--`, and has no other place for a first prompt. In a probe of the same day by an independent review (signed out, shut in), `claude -- hello-not-a-command` went the way of a prompt. So its definition hands over only a prompt that cannot be read as a command name (`prompt_at_start = "several_words"`, above). That such a prompt is never run is read, not seen: a subcommand is found by comparing one whole argument with the names, and an argument that holds whitespace is none of them. An argument of several words whose first word names a subcommand (`mcp list`) was never tried, so the definition lists the names and holds such a prompt back; that is a caution, not something that was seen to be needed. So is holding back a prompt that starts with `-`: that nothing behind `--` is read as an option is what the program's help says. On 2026-11-26 the real Claude Code (2.1.332, signed in, in a test home of its own) was started with this rule once: a prompt of several words was handed over at the start and worked on, and a prompt of one word was not handed over (`prompt_sent: false`) and arrived with `say`. That no prompt of several words is ever run is still read, not seen.
- `cursor-agent` (2026.10.19): `cursor-agent -- status` ran its `status` subcommand. Behind its subcommand `agent` (`cursor-agent agent -- status`) the same word was taken as a prompt, with the options given before `agent` still applying (read in the program's script). That does not hold everywhere. An independent review probed the same installed program (2026.10.19) on the same day, signed out, in a sandbox with no network, no writes under the owner's home and an empty scratch home. With `CURSOR_CLI=1` in the environment, `cursor-agent agent -- status` answered "Not logged in" (its `status` subcommand ran) and `cursor-agent agent -- help` printed the whole help: both were run as subcommands. Without the variable the same `status` line answered "Error: Authentication required…", the path of a prompt. Read in the program's code, not probed: with the variable the program drops an `agent` that stands right after its own name. On tenawa's command line `agent` stands there with the start mode `ask` and no extra arguments; with the no-permission option or extra arguments something else stands there and nothing is dropped. Who sets the variable is not known: the review found it in none of the Cursor processes of that Mac and found nothing that exports it. So the definition keeps the form `agent -- <prompt>` and hands over only a prompt that cannot be read as a command name, as `claude` does (`prompt_at_start = "several_words"`). A prompt of one word is never on the command line, with the variable and without it, so the program has no word to run as a subcommand: the caller sends it with `say` once the agent is ready (a typed line was seen to start a turn of this agent on 2026-11-25). A prompt whose first word is the name of one of the program's subcommands (the list in the table above) or starts with `-` is held back too, as a caution that was not seen to be needed. The cost is plain: a first prompt of one word is no longer handed over at the start of Cursor's agent. That a prompt of several words is read as a prompt was seen once: on 2026-11-26 a signed-in `cursor-agent` 2026.10.19, started through tenawa in a test home, was given a prompt of several words as `agent -- <prompt>` and answered it. Whether `CURSOR_CLI` was set in that run was not recorded, and `agent` did not stand right after the program's name there (options stood between), which is where the program was read to drop it, so that run says nothing about the case with the variable. It is also read: a subcommand is found by comparing one whole argument with the names, and an argument that holds whitespace is none of them. The tests run a stand-in that behaves as the review saw the program with the variable (it drops a leading `agent`, then runs a first argument that names a subcommand, also after `--`) against the command lines the definition produces (for every subcommand name, prompts of one word, of several words and starting with `-`, both start modes, with and without an extra argument), and it never runs a subcommand; the signed-in run of 2026-11-26 above is the only time the real program was started with this rule.
- `codex` (0.171.0) and `grok` (1.0.70): `codex -- completion` and `grok -- version` started the agent: after `--` they read no subcommand.
- `agy` (1.5.16) and `opencode` (1.18.22): the prompt is the value of an option (`agy --prompt-interactive=changelog --help` printed the help of `agy`, not of `agy changelog`).
- `devin` (3000.16.16): its usage line is `devin [OPTIONS] [PATH]... [-- <PROMPT>...] [COMMAND]`, so the prompt stands behind `--`. Whether an argument behind `--` that names a subcommand is run as that subcommand was not probed, because a probe could start a paid session on a computer where the program is signed in. So its definition takes the rule of `claude` (`prompt_at_start = "several_words"`), and the tests run a stand-in that runs such an argument behind `--` (the worst case; that is the stand-in's assumption, not something seen). Seen once on 2026-12-17: a prompt of several words was handed over at the start and worked on (3000.16.16); a prompt of one word, a subcommand name (`models`) and several words that start with one (`models are fun to read`) were each held back (`prompt_sent: false`, 3000.17.20), nothing ran as a subcommand, and a held prompt sent with `say` was answered. That is tenawa's rule working; what the program does with such an argument behind `--` is still not probed.
- `gemini` (0.56.0): the prompt is the value of the option `--prompt-interactive`, attached with `=` as for `agy` (its help also lists a positional `[query..]`). Started once on 2026-12-17 without a sign-in: the program started with that argv, but its folder trust question and then its sign-in question stood on the screen, so whether it reads the `=` form as the first message, and keeps a value that names one of its subcommands (`mcp`, `extensions`, `skills`, `hooks`, `gemma` and the aliases) as the value, was not seen: its definition hands over every prompt, and that still rests on this belief.
- `qwen` (0.22.0): the prompt is the value of `--prompt-interactive`, attached with `=` (its help shows no positional prompt; 0.30.3 has a positional one-shot `query`, which is why the option stays). Seen once on 2026-12-17 (0.22.0 and the 0.30.3 it installed by itself): the `=` form was accepted and the prompt showed on the screen as the user's message with a working spinner; no model answered, so an answer was not seen. That a value that names one of its subcommands (`auth`, `channel`, `extensions`, `hooks`, `mcp`, `review`, `serve`, `sessions`, `update`) stays the value was not probed.
- `kiro` (kiro-cli 3.11.0): the prompt is the `[INPUT]` of the subcommand `chat` (`kiro-cli chat [OPTIONS] [INPUT]`), behind `--`. The help of `chat` lists no subcommands of its own, so every prompt is handed over, also one that names a top-level command (`login`, `update`, `mcp`, ...), and the tests run the harshest stand-in (it runs a top-level command name also behind `--`) against it. Started once offline and signed out on 2026-12-17, `kiro-cli chat -- Say hello to me please` and `kiro-cli chat -- whoami` were accepted and `whoami` did not run as a command, but the login question stood first, so that the real program reads the prompt as the first question was not seen.
- `copilot` (1.0.127): the prompt is the value of the option `--interactive` (`-i`, "Start interactive mode and automatically execute this prompt"), attached with `=` as for `agy`; its help shows no positional prompt. Started once offline and signed out on 2026-12-17, `copilot --interactive=<prompt>` was accepted (`--interactive=version` printed no version), but its folder trust question stood first and then "Please use /login to sign in to use Copilot", so that the program reads the `=` form as the first message, and keeps a value that names one of its subcommands (`app`, `login`, `init`, `config`, `update`, `version`, `workflow`, `sessions`, `memories`, `plugin`, `mcp`, `skill`, `instruction`, `lsp`, `sandbox`, `completion`, `help`) as the value, was not seen: its definition hands over every prompt, and that still rests on this belief.
- `goose` (1.63.0): no prompt reaches its command line, so nothing can be run as a subcommand. The only way its help shows to hand over a first text is `goose run --interactive --text <TEXT>`, a different command that needs a text to start, so one command cannot serve a start with and without a prompt. The definition starts `goose session` and has no prompt arguments: `prompt_sent` is always `false` for it and the prompt is sent with `say`.
- `amp` (0.0.1797408042-g74cf27): no prompt reaches its command line, so nothing can be run as a subcommand. The only option its help shows that carries a message is `-x, --execute [message]`, the non-interactive mode; none opens the interactive session with a first message. The definition has no prompt arguments: `prompt_sent` is always `false` for it and the prompt is sent with `say`. Its list of subcommands in the tests holds the top-level names and aliases of `amp --help` only, not the nested ones.
- `cline` (3.0.77): the prompt is the positional `[prompt]` of `cline [options] [command] [prompt]`, behind `-i`. A program of this kind runs a first operand that names one of its commands, also after `--`; that was not probed (a probe could run `update`, which installs a new version), so the definition assumes the worst: only a prompt of several words whose first word is neither one of the names of the definition (the commands of its help, and `dashboard`, which its help does not list) nor starts with `-` is handed over, and the rest is sent with `say`. `cline -i -- --version` stopped at "interactive mode requires a TTY (stdin/stdout must both be terminals)" and started nothing.
- `crush` (v1.0.0): no prompt reaches its command line. The one command that takes a prompt is `crush run [prompt...]`, a one-shot. On its interactive command line a first argument that is no command was refused by the program ("Unknown command", seen once, for an argument that held a space).
- `droid` (1.35.0): the prompt is the last argument (`droid "<prompt>"`). The program reads a first word that names one of its commands as that command (assumed, not probed: `update` would install a new version), so only a prompt of several words whose first word is neither one of the names of the definition (the commands of its help, six that its help does not list, and five held back as a caution) nor starts with `-` is handed over, and the rest is sent with `say`. What `--` does was not seen: without a terminal the program took the whole argument list, `--` included, as the prompt.
- `kilo` (7.9.0): the prompt is the value of the option `--prompt`, attached with `=` as for `opencode`; seen once, `kilo --prompt=upgrade --help` printed the help of `kilo` and not of `kilo upgrade`.
- `vibe` (3.2.4): the prompt is the positional `[INITIAL_PROMPT]`, last. The program reads a first word that names one of its commands as that command (assumed, not probed: `update` asks to install a new version), so only a prompt of several words whose first word is neither one of the names of the definition (the commands of its help; none hidden was found) nor starts with `-` is handed over, and the rest is sent with `say`.
- `auggie` (1.3.0): the prompt is the last argument. The program reads a first word that names one of its commands as that command (assumed, not probed: `update`, `upgrade` and `install` change what is installed), so only a prompt of several words whose first word is neither one of the names of the definition (the commands of its help, and five that its help does not list; hidden commands are not ruled out) nor starts with `-` is handed over, and the rest is sent with `say`. A prompt that starts with `@` is not held back and may be read as a file reference.
- `cn` (1.5.47): the prompt is the positional `[prompt]`, last. The program reads a first word that names one of its commands as that command (assumed, not probed), so only a prompt of several words whose first word is neither one of the names of the definition (the commands of its help, and `serve`, which its help does not list) nor starts with `-` is handed over, and the rest is sent with `say`.
- `pi` (1.10.0): the prompt is the last argument. The program reads a first word that names one of its commands as that command (assumed, not probed: `pi update` with no target updates pi itself), so only a prompt of several words whose first word is neither one of the names of the definition (the first words its start function tells apart) nor starts with `-` is handed over, and the rest is sent with `say`. Its help documents `--` as the end of options, but its example is with `-p`, so it is not used. A prompt that starts with `@` is not held back and may be read as a file reference.
- `aider` (0.86.2): no prompt reaches its command line, and it has no subcommands (its one positional argument is `FILE`). The options that carry a first message, `-m, --message` and `--message-file`, process one reply and exit ("disables chat mode"), so none starts the interactive chat with a prompt. The definition has no prompt arguments: `prompt_sent` is always `false` for it and the prompt is sent with `say`.

A definition of your own has the same duty: try what your program does with a prompt that names one of its subcommands. If it has no safe form, write `prompt_args = []`, or `prompt_at_start = "several_words"` with the program's `subcommands`.

A definition of your own under another name that lists a program a built-in lists (`programs = ["agy"]`) does not change who a running program is: built-ins are compared first, so a running `agy` is shown as the built-in `agy`. Your definition still starts the program when it is called by its own name.

What each of the four does in a session was seen once, on one Mac, in a separate test instance: on 2026-11-25 with the engine 0.1.22 (the records of that day were lost when the computer was restarted on 2026-11-26), and again on 2026-11-26 in a test home of its own per program, signed in where the program needs it. Where the two days differ, the later is given:

- **`agy`** (1.5.16 on 2026-11-25, 1.5.18 on 2026-11-26) reports its state by itself. Seen: `blocked` with `wait_kind: auth` for about two seconds while it signs in (and, signed out, "Sign in required"), `blocked` with `permission` for its folder trust question, for a shell command and for an MCP tool (the `msg` names the command or the tool), `blocked` with `question` for the "Finish setup" screen of a home it had not started in before (2026-11-26), `working`, `done`, and `idle` (before the first prompt runs, and after a cancelled turn). `say` started a turn and `press` answered its questions. Not seen: `error`. The first turn after the folder trust question ended as `idle`, not `done`, so it made no `done` alert.
- **`opencode`** (1.18.22, run without a sign-in on its free model) reports no state: the session stays `unknown`. Starting it, the prompt and `say` work. With the plug-in in [opencode-status-plugin.md](opencode-status-plugin.md), which you install yourself, `working`, `done` and `blocked` (`permission`) arrived; on 2026-11-26 the same states came again in a test home with the plug-in, with the prompt delivered (`prompt_sent: true`) and `press` answering the permission question with `enter`.
- **`cursor-agent`** (2026.10.19 as it was installed; once more with 2026.11.22, whose program was started directly because its launcher was broken on that Mac) reports no state: the session stays `unknown`, also while its workspace trust screen or a command approval is up. Starting it, `say`, and `press` on those two screens work. The prompt was delivered in the form of the first day (`-- <prompt>`). The form of the definition now (`agent -- <prompt>`, handed over only for a prompt of several words) was first tried with the program signed out only, where it took `status`, `help`, `logout` and `update` as prompts and answered "Authentication required"; a signed-in run on 2026-11-26 (2026.10.19, started through tenawa in a test home of its own, which the program then updated to 2026.11.22 inside that home) delivered a prompt of several words in that form and the agent answered it. State stayed `unknown` there as well, and a `say` sent while the "Trusting workspace" screen was up stayed unsent in the input box until `enter` was pressed. A prompt of one word is not handed over at the start any more (above): it arrives with `say`, and a typed line was seen to start a turn. The program's own tip says it can also be started as `agent`. A session started under that name is not recognized as `cursor-agent`, and the definition does not list that name: other programs install an `agent` too (Grok Build puts one next to `grok`).
- **`grok`** (1.0.70) reports its state by itself. On 2026-11-25, in a Grok home that was signed in, it was started with a prompt (`-- <prompt>`, `prompt_sent: true`) and the prompt was delivered and answered. It reported `blocked` with `permission` for its folder trust question, `working`, `done`, `idle`, and `blocked` with `question` for a question of its own; `press` answered both dialogs and `say` started a turn (the record of that day was lost). On 2026-11-26, in a test home with a copy of its sign-in file, it reported `unknown` for a second at the start, then `working` (the `msg` says "Waiting for response…" or "Preparing MCP tool…"), `blocked` with `permission` ("Allow (…) Look?") and `done` ("Turn complete in 31s."), and then `idle`. In a fresh home it asked before an MCP call and before a shell command. A `press` on its question was once refused with `screen_changed`, because that dialog shows a running clock, and worked the second time. Not seen: `error`, and the `--always-approve` start mode. Signed out, its sign-in screen arrives as `blocked` with `wait_kind: auth`.

### What real starts showed

On 2026-12-17 the eight programs above were started once each through tenawa in an isolated test lab on one Mac (not the owner's sessions). `devin`, `gemini` and `qwen` were started for real, with short prompts: Devin was signed in with a copy of one credential file and spent 3 model turns on a model its own list calls "Free"; Gemini could not be signed in and Qwen's model server never answered, so no model turn was spent on either. The other five were run offline and signed out, for 14 seconds each, with no model call: only their first screens were seen. Each line is one run on one Mac and no more.

| | Seen | Not seen |
|---|---|---|
| `devin` 3000.16.16 (then 3000.17.20, which the program installed into the lab copy by itself) | Recognized as `devin` from the first second. The prompt of several words was handed over. Reports its own state: `unknown` (at the trust question), `idle`, `working`, `blocked` with `wait_kind: permission` ("Allow Write(...)"; answered with `press`), `working`, `done`. With `--permission-mode dangerous` the status bar said "bypass" and the file was written without a question. Every first start in a new folder stops at "Do you trust the authors of this directory?", also with bypass, and the row stays `unknown` until it is answered. Held prompts behaved as defined. | `error`; what the program does with a subcommand name behind `--`. |
| `gemini` 0.56.0 | Started with the argv as built; two node processes carry the script name; recognized as `gemini` with program `node`. `--yolo` accepted. Folder trust question first. The status stayed `unknown`. It puts status symbols in the terminal title (only "◇ Ready" was seen) and holds no status sequence for the engine. | Any sign-in (a copied credential file did not sign 0.56.0 in; only a browser sign-in or an API key would), so: the prompt as first message, a permission question, any state but `unknown`, the effect of `--yolo`. |
| `qwen` 0.22.0 | Started, recognized (by its launcher), prompt shown as the user's message. The status stays `unknown` while it works. It started in its own "Auto mode" (a classifier decides each tool call); its help has no option for the permission mode. | A model answer (the model server never answered), a permission question. |
| `qwen` 0.30.3 (installed by the program itself within the first minute) | Reports `idle`, `working` and `done`. Accepted `--yolo` (through `args`). Its help has `-y, --yolo` and `--approval-mode`. | `blocked`; what `--yolo` does to a permission question. |
| `kiro` 3.11.0 | `kiro-cli chat -- <prompt>` and `--trust-all-tools` accepted. The first screen: "You are not logged in. Login now?". State `unknown`. | Anything signed in. |
| `copilot` 1.0.127 | `copilot --interactive=<prompt>` and `--allow-all` accepted. First screen: "Confirm folder trust", with the state `idle`. After it, signed out: "Please use /login to sign in to use Copilot" and an empty input box. | Anything signed in; the prompt arriving. |
| `goose` 1.63.0 | `goose session`, no prompt passed. First screen: a question about sharing anonymous usage data. State `unknown`. | Anything past that question. |
| `amp` 0.0.1797408042-g74cf27 | `amp`, no prompt passed. First screen: "No API key found. Starting login flow... Would you like to log in to Amp?". State `unknown`. | Anything signed in. |
| `aider` 0.86.2 | Started as the environment's Python running the `aider` script; the OS name was `python3.12` and it was still recognized (by the name the interpreter was started under, `python`). First screen: a git repository question. State `unknown`. `--yes-always` signed out is not a quiet bypass: it creates a git repository in the folder, tries a browser sign-in and the program ends. | Anything signed in. |

What this means for a caller. A question that comes before the first prompt (the trust questions of `devin`, `gemini` and `copilot`, the sign-in or consent questions of `gemini`, `kiro`, `copilot`, `goose`, `amp` and `aider`) delays the prompt, and for `copilot` signed out the prompt was not on the screen after the question: `look` at a session you started and answer the question with `press` before you wait for work. `devin`, `gemini`, `kiro`, `goose`, `amp` and `aider` show such a question as `unknown`, which is in no `my_turn` answer and makes no alert; `copilot` shows its trust question as `idle`. Where a program reports no state its session stays `unknown`: `gemini` and `qwen` 0.22.0 stay `unknown` while they work. `qwen` has no start option for the mode `bypass` (see its column above). With `aider`, signed out, the start mode `bypass` is no safer than `ask`: it makes a git repository and may start a browser sign-in on a computer that has a browser.

On the same day the eight agents of the third group were started three times each, in the same kind of isolated lab, with the network denied, an empty home and no sign-in, so no model was ever called. Kilo was also run with a loopback listener allowed, and Kilo and Vibe once more with the outside network on (the sandbox profiles of the network-on runs are not stored). Each start used the prompt "Say hi in three words please", once in the start mode `ask`, once in `bypass`, plus a held one-word prompt. None of the eight reported `working`, `blocked` or `done`, and `my_turn` stayed empty. Each line is one run on one Mac and no more.

| | Seen | Not seen |
|---|---|---|
| `cline` 3.0.77 | Argv as built (`cline -i --auto-approve=false <prompt>`); two processes (the node script, then the native `.cline`), recognized as `cline` with program `node`. A trust question first ("Do you trust the files in this folder?", Yes selected first), then "Connect a model provider" (a sign-in list). State `unknown` throughout. The first run of the start mode `bypass` had both `--auto-approve=false` and `--auto-approve=true` in its argv, and the definition was changed after it: `cline` has no bypass option now. | Which of the two values the program takes; the prompt arriving; any state but `unknown`. |
| `crush` 1.0.0 | Argv `crush`, no prompt (as defined). The screen: "To start, let's choose a provider and model." State `idle` from the first seconds although there is no provider: `idle` is no sign of readiness. `--yolo` accepted. | A prompt; any state but `idle`; the effect of `--yolo`. |
| `droid` 1.35.0 | Argv `droid <prompt>`; the OS name `droid` (a native program). The screen: "Please login with your Factory account to continue." (Login opens a browser; not pressed). State `unknown`. It starts a child process `droid exit-courier` by itself. No bypass option (as defined). | The prompt arriving; any state but `unknown`. |
| `kilo` 7.9.0 | Without a loopback listener the program printed "Kilo sign-in could not start its local listener" (in a manual run). With one: argv `kilo --prompt=<prompt>`; a "Connect a provider" list covers the screen, with the first word of the prompt visible in the input box behind it. State `unknown`. `--auto` accepted. | Whether the prompt was submitted; the effect of `--auto`; any state but `unknown`. |
| `vibe` 3.2.4 | At its start it runs the macOS keychain tool `/usr/bin/security`; the lab's sandbox refused it and the program ended in about four seconds ("Operation not permitted: '/usr/bin/security'"), also in the run with the network on. tenawa's view: `unknown` for about three seconds, then the session was gone from `ls`, `overview` and `look`; `my_turn` and `whats_new` said nothing. | Any screen of the program; what it does where the keychain tool may run. |
| `auggie` 1.3.0 | Argv `auggie <prompt>` under node. A trust question first ("Do you trust this folder?") whose selection stands on **Cancel** (the other row is "Trust and continue"), then "Login to continue" (Enter opens the browser; not pressed). State `unknown`. No bypass option (as defined). | The prompt arriving; any state but `unknown`. |
| `cn` 1.5.47 | Argv `cn <prompt>` and `cn --auto <prompt>` under node. The screen asks for an Anthropic API key. State `unknown`. | The effect of `--auto`; any state but `unknown`. |
| `pi` 1.10.0 | Argv `pi <prompt>` (its process title hides the arguments). At its start it tries to download two programs (`fd`, `ripgrep`; failed, the network was denied). The prompt was taken in ("Error: No API key found for the selected model."). State `idle` although it has no model. No bypass option (as defined; by its own documentation it asks before no tool call, not seen). | A model answer; any state but `idle`. |

What this means for a caller. The trust questions of `cline` and `auggie` come before anything else in a new folder: `look` at a session you started and answer with `press`, and do not press Enter on Augment's question without reading it, because Cancel stands selected. `crush` and `pi` report `idle` while they have no provider or model, and the other six stay `unknown`, so no state of these eight says that the agent is working or waiting for you. `kilo` needs a loopback listener. `vibe` runs the keychain tool at its start. `pi` tries to download two programs at its start (the download failed in the lab, where the network was denied). A session that ends right after its start (as `vibe` did in the lab) is reported nowhere: look for it yourself.

A session whose agent reports no state is not in `my_turn`, makes no alerts, and cannot be a `terminal` alert target.

tenawa never changes an agent's own settings or sign-in files.

## Files

Two folders, both made so that only your account can enter them.

**Config folder**: `~/.config/tenawa` (or `$XDG_CONFIG_HOME/tenawa`; `TENAWA_CONFIG_DIR` overrides both).

| File | Holds |
|---|---|
| `settings.toml` | The settings. |
| `agents/*.toml` | Your agent definitions. |

**Data folder**: `~/.local/share/tenawa` (or `$XDG_DATA_HOME/tenawa`; `TENAWA_DATA_DIR` overrides both).

| File | Holds |
|---|---|
| `connections.json` | The connections. Their keys and tokens only in a form that cannot be turned back. |
| `login-clients.json` | The apps that registered to start a login. No secrets. |
| `alert-targets.json` | The alert targets and the keys of webhooks. An entry whose kind this version does not know is kept as it is when the file is written again. |
| `alerts.jsonl` | The alert ledger. |
| `history.jsonl` | The call history. |
| `marks.json` | The hidden and muted sessions of this computer. |
| `ended-hidden.json` | The sessions of this computer that ended while they were hidden, and when, so that connections are still shown nothing of them. An entry stays while the engine still holds something of the session: its record, or a session that names it as the one that started it. tenawa looks once an hour and rewrites the file while that is so. After that the entry is kept for the longer of the two `retention_days` ([settings](#the-settings-file): the history's and the alerts') and one day more, counted from the latest of three moments: the session's end, the making of another session under its id, and the last hourly look in which the engine still held something. On a joined computer the main computer's two values count as well when they are longer, because the history and the alerts that connections read are the main computer's. The joined computer is told those values when a connection calls `history`, `whats_new`, `engine_call` or `alert_targets` on the main computer, not before. Deleting the file shows the old history lines and alerts of those sessions to connections again. While it cannot be read, a connection gets `internal` from the tools that show sessions, history lines or alerts. |
| `removed-computers.json` | The joined computers that were removed, so that what they left behind stays out of sight for connections. |
| `join-key` | On a joined computer: its join key. |
| `screen-key` | The secret key this computer's screen tokens are made with. It is made the first time a token is needed, only your account can read it, and it never leaves the computer. Deleting it only makes the tokens handed out before useless. A file there that does not hold a key is left as it is and never used: `look`, `press` and `say` with a token answer `internal`, and `my_turn` gives its rows with `screen: null` and `screen_token: null`, until you delete the file. |
| `service-pipe` | A random value that names the pipe of the service on Windows. It is made the first time it is needed (on every system; the service on Unix does not use it yet), only your account can read it, and it never leaves the computer. Any account on the computer can list the names of pipes, so it protects against one thing only: that another account makes the pipe with that name before the service has run once. After that the name is visible, and what protects is that the service refuses to start on a name that is taken, that it checks every instance of its pipe, and that the command line checks the pipe before it sends anything. If a name was taken anyway, delete the file while no service runs; the next service makes a new one. |
| `service.sock` | The socket through which the command line and `tenawa mcp` reach the service. Capture asks it whether the service runs. |
| `service.lock`, `.lock`, `setup-made.lock` | Locks: one service per folder, one change at a time to the stored files and to the setup record. |
| `service.log` | macOS: what the service started by the auto-start entry writes (what it started and stopped, approvals, keys, hides; no request and no session text). Every line starts with the time in UTC, as in `2026-11-19T03:47:04Z tenawa: service stopped`. A service you start with `tenawa serve` writes the same lines to its terminal. On Windows the service started with `tenawa serve --detach` writes them here, and only your account (and the system) can read the file. |
| `setup-made` | The setup record: what `tenawa setup` itself created or turned on. One entry per line: a start-up file or folder it created (`made`), a file that holds the capture line (`line`), how `engine_start` was decided, the Tailscale funnel it turned on (`funnel`), the Cloudflare tunnel it made (`tunnel`), the answer `--address none` (`address none`), and that it loaded or enabled an auto-start entry (`loaded service`, `loaded tunnel`). Uninstalling removes only what is listed here. |
| `tunnel/` | For an outside address made with Cloudflare: the tunnel's `config.yml` and, on macOS, its `cloudflared.log`. |
| `engine-install/` | Only while setup installs the engine: the downloaded build, unpacked. Deleted afterwards. |

Sessions are not stored: the engine holds them. On an engine terminal tenawa reads and writes five labels: `tenawa.origin`, `tenawa.kept`, `tenawa.holder` (the process that holds a captured window), `herdr.seen` (the turn number last answered, shared with the Herdr app) and `herdr.space` (the space of the Herdr app that shows the terminal; tenawa puts it only on a session it opens, and only where the setting `herdr_show_opened` is on, see [The settings file](#the-settings-file)).

Outside these two folders, `tenawa setup` writes:

| What | Where | Taken away by |
|---|---|---|
| The auto-start entry of the service | macOS: `~/Library/LaunchAgents/tenawa.service.plist`. Linux: `~/.config/systemd/user/tenawa.service` | `tenawa uninstall` |
| The capture line, with capture on | `.zshrc`, `.bashrc` and the file a login bash reads, or fish's `config.fish` ([which file](#tenawa-capture-onoff)) | `tenawa capture off`, `tenawa uninstall` |
| The auto-start entry of a Cloudflare tunnel | macOS: `~/Library/LaunchAgents/tenawa.tunnel.plist`. Linux: `~/.config/systemd/user/tenawa-tunnel.service` | `tenawa setup --address none`, `tenawa uninstall` |
| The engine, only when the computer had none | `~/.local/bin/herdr-core` and the link `~/.local/bin/hc` | nothing: tenawa never removes the engine |

Tailscale and `cloudflared` keep their own state in their own places (the funnel in Tailscale, the tunnel's credentials in `~/.cloudflared`); tenawa writes nothing there itself.

## Environment

| Variable | Use |
|---|---|
| `TENAWA_CONFIG_DIR` | The config folder. |
| `TENAWA_DATA_DIR` | The data folder. |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME` | Where the two folders go when the variables above are not set. A command run with another `XDG_CONFIG_HOME` than setup ran with therefore finds no settings. The Linux auto-start entries do not follow `XDG_CONFIG_HOME`: they are always in `~/.config/systemd/user`. |
| `HC_SOCKET` | The engine's socket. Set it for tenawa if you moved the socket through the engine's own config file: tenawa does not read that file. |
| `HC_SESSION`, `XDG_RUNTIME_DIR`, `XDG_STATE_HOME` | Used, as by the engine, to find the engine's socket when `HC_SOCKET` is not set. |
| `HC_TERMINAL_ID` | Set by the engine inside a session. Capture does not capture a shell that has it, and `tenawa hide` without an id takes the session from it. `tenawa mcp --channel` sends it, with `HC_TERMINAL_SOCKET`, to the service to find out whether it runs inside the engine. |
| `HC_TERMINAL_SOCKET` | Set by the engine inside a session: the socket of the engine that session belongs to. `tenawa mcp --channel` sends it to the service, which compares it with its own engine's socket (the same file means inside the engine, and no channel is switched on there). It must be an absolute path to a socket that exists. |
| `SHELL` | The shell `tenawa capture on` and `tenawa setup` write the capture line for when `--shell` is not given. With `engine_start = "self"`, the login shell through which the service starts the engine. |
| `ZDOTDIR` | Where zsh's `.zshrc` is. |
| `PATH` | Where `setup`, `capture`, `address set` and `uninstall` find the programs they run (`hc`, `launchctl`, `systemctl`, `tailscale`, `cloudflared`, `tar`, `codesign`). |
| `HERDR_RELEASES_URL` | The engine installer's variable for another place to download the engine from. Setup follows it too; unset, the place is `https://releases.herdr.dev`. |

The service that the auto-start entry runs does not see the variables of your terminal. `tenawa setup` copies `SHELL`, `TENAWA_CONFIG_DIR`, `TENAWA_DATA_DIR`, the four `XDG_` variables above, `HC_SESSION` and `HC_SOCKET` into the entry when they are set in the terminal it runs in. After you change one of them, run `tenawa setup` again.

The engine is `herdr-core` (program `hc`). The lowest version tenawa works with is 0.1.21, which is also the version it is tested against.
