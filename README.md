# tenawa

**See and steer your coding agents from the chat app you already use.**

Coding agents such as Claude Code and Codex stop and wait inside a terminal window when they need you. Only that window shows that they stopped, and only there can you answer. With tenawa, a chat app such as ChatGPT, Claude or Grok sees those terminals and types the answer you tell it to, in the chat. Nothing connects until you approve it on your own computer, and you choose whether it may only read or do everything.

**This is a beta.** You can use it today, and it still changes.

| | |
|---|---|
| **Works** | On a Mac: install, prepare, connect a chat app, see your agents and answer them. Used for real on three Macs, with Claude, ChatGPT and Grok Bot through a Tailscale address |
| **Tried only by automatic runs** | On Linux: install, prepare, open and read a session, remove. Nobody has used it on their own Linux desktop yet |
| **Does not work yet** | Windows has no package to install: the code is there, and only parts of it have run on Windows computers. Gemini on the web connects, but most of its calls did not arrive when we tried. A chat app cannot be woken up while its conversation is closed; a webhook alert can tell you instead |

![In ChatGPT the person asks "How are my agents doing?", a table of six agents and their state comes back, and the question of the waiting agent is answered in the chat](guide/media/ask-in-chat.gif)

Beta · for macOS and Linux · version 0.2.1 · installed with npm or built from source · open source, Apache 2.0 · 한국어: [README.ko.md](README.ko.md)

## What you say in the chat

| You say to the chat app | What tenawa does |
|---|---|
| "How are my agents doing?" | Shows the state of every terminal (working, waiting for an answer, error, done). With several computers, it shows them all together |
| "Approve that edit." | Reads the waiting agent's screen and picks the choice you named |
| "Start one more agent. Have it check the site for broken links." | Starts a new agent in the folder you named and hands it the instruction |
| "Keep an eye on them and tell me when one needs me." | In a conversation you leave open, the app waits and tells you when an agent starts waiting for an answer |

**A bot can ask first.** A scene that shows a bot which receives the alerts by webhook asking before you do (Grok Bot).

![The bot asks first, "The landing-page agent is asking: what should the new headline of the page lead with?", Speed is chosen, and the agent in the terminal carries on](guide/media/bot-asks-first.gif)

**The same from a voice conversation.** The answers "Speed." and "Yes." go through tenawa into the terminal.

![In a voice conversation the answers "Speed." and "Yes." are given, and the agent in the terminal finishes its edit](guide/media/by-voice.gif)

The three scenes come from the launch film. The text in the terminals is a recording of real Claude Code sessions, the chat screens are redrawn after the real apps, and the waiting is shortened. In the voice scene the sentences were typed during the shoot; a spoken sentence has not been verified yet.

Looking works with a `view` connection; typing an answer or starting an agent works only with a `full` connection. tenawa cannot wake a chat app: a chat app looks only when you ask and while it waits in a conversation you left open. To be told with the conversation closed, have the alerts sent to a webhook (a web address you set to receive them).

Another agent on the same computer can do the same, and so can a command in the terminal (`tenawa <tool name>`). The list is in [guide/tools.md](guide/tools.md).

## You decide what connects

- **Nothing from outside connects before you approve it.** When a chat app asks to connect, the page it opens shows a confirmation number, and the connection exists only after you approve that number on your computer. Anyone who knows the address can ask, but a request without a connection you approved is refused.
- **You choose how far it may go.** `view` only reads; `full` does everything. There is no default, and you can change it or cut the connection later.
- **It runs on your computers.** tenawa runs no server of its own and stores nothing but files on that computer.

Three things to know before you start. A `full` connection can run any command on your computer, and tenawa does not look at what a command says. A connected chat app receives the text on your terminal screens (text shaped like a secret is masked, and some is missed). The address you give a chat app is one that a Tailscale or Cloudflare tunnel leads to your computer, and it is on the public internet. The whole list is under [limits](guide/overview.md#limits-to-know-before-you-open-an-outside-address).

## Start

To connect a chat app you need an account and the program of Tailscale or Cloudflare ([Get an outside address](guide/connect.md#get-an-outside-address)): both are tunnel services that give your computer an `https://` address.

**Install** with npm. It needs Node 18 or newer:

```sh
npm install -g tenawa
```

With bun it is `bun install -g tenawa`; the launcher of tenawa is a Node script, so bun needs Node 18 or newer on the computer too. npm puts the program for your computer next to the launcher (macOS or Linux, Apple silicon or Intel, x86_64 or arm64) and runs no script of tenawa's while it installs. There is no package for Windows. The macOS programs are not signed.

To build from source instead you need the Rust toolchain ([rustup](https://www.rust-lang.org/tools/install)):

```sh
git clone https://github.com/Rayul0325/tenawa.git && cd tenawa
cargo build --release --locked -p tenawa
cp target/release/tenawa ~/.local/bin/   # any folder on your PATH
```

Then, with either install:

```sh
tenawa setup     # 1. prepare: asks four things, then lists what it did and how to undo it
tenawa doctor    # 2. check: says what works and what to fix
tenawa connect   # 3. connect: shows the address for the chat app, then asks for the number the app shows and how far it may go
```

1. The four things `tenawa setup` asks: whether this is your first computer, whether to make the address for chat apps, whether to open new terminal windows so that tenawa can see them, and whether an agent a chat app starts should ask for permissions.
2. Put the address `tenawa connect` shows into the chat app as a custom connector (MCP server). The app opens a page with a number; type that number in the terminal and choose `view` or `full`. Where each app keeps that menu is in [guide/connect.md](guide/connect.md).
3. Ask the chat app: "How are my agents doing?"

If you only want an agent on the same computer to use it, you need no address and no approval: a program running under your account can reach your terminals anyway. For Claude Code it is one line, `claude mcp add tenawa -- tenawa mcp`.

To let a coding agent install it, give it this sentence as it is.

> Install tenawa on this computer: get the source from `https://github.com/Rayul0325/tenawa`, follow `guide/install.md` in it step by step, and ask me before going on at every point where the guide says the owner decides (the owner is me).

`tenawa uninstall` removes what `tenawa setup` made. Every step is explained in [guide/setup.md](guide/setup.md).

**If you installed with npm:** `tenawa setup` writes the path of the program inside npm's own folder (the `bin/tenawa` of the package `tenawa-<os>-<cpu>`, for example `tenawa-linux-x64`) into the registration that starts the service and into the capture line. So remove in this order: `tenawa uninstall` first, then `npm uninstall -g tenawa`. The other way round leaves a registration that points at a file that is gone: that was seen on 2026-12-21, once each on a Linux x86_64 and a macOS Apple silicon throwaway computer of GitHub's, where the service manager still said the service was running, and after the package was installed again `tenawa uninstall` took everything away. With a tool that keeps a separate folder for each Node version (nvm, for example), removing that Node version removes the program with it (read from the code, not seen). `tenawa setup` from a program that npm placed, followed by `tenawa uninstall` and `npm uninstall -g tenawa`, was run once on each of GitHub's four kinds of throwaway computer, unattended; no person has typed it yet.

## Where it stands

- It runs on macOS and Linux. On Windows (x64) it is built, and part of it has been run on a Windows runner of the check job and, once, on a person's computer (below). Built: `tenawa serve` in a window that stays open (or, with `--detach`, without a window), and from the command line the tools that read (`overview`, `look`, `my_turn`, `whats_new`, `history`, `find_conversations`, `engine_functions`), the tools that write to a session that is there or end it (`say`, `press`, `stop_turn`, `keep_alive`, `end_session`: added 2026-12-22, run on a Windows runner of the check job against sessions of the test space; of them only `say` has been run on a person's Windows, once, 2026-12-27), the tools that start a session (`start_session`, `open_terminal`, `new_project`, `new_branch`: run on a Windows runner of the check job with stand-in programs against sessions of the test space; on a person's Windows only `start_session` has run, once, with a `cmd.exe` definition, 2026-12-27, and none with a real agent; [how they differ there](guide/tools.md)) and `hide` and `unhide`, against an engine that is already on the computer: a person starts it in an ordinary window, or sets `engine_start` to `"self"` in the settings file and `tenawa serve` starts it (when the computer has no engine program, `tenawa setup` downloads the tested one). Over stdio (`tenawa mcp`) it lists only the tools that work there (these, and `alert_targets` and `mute`, below), and a tool that is not listed is refused with `unsupported` when it is called by name. When Windows refuses to open the engine's pipe (access denied), `tenawa doctor` says so, and at the ordinary integrity level names the likely cause: an engine that was started in an administrator window. The way out is to stop it and start the engine again from an ordinary window. Run on a Windows runner of the check job (run 50100158028, 2026-12-18), against an engine that the test kit started at the ordinary level and not by a person: `serve` at the ordinary integrity level, `status`, `overview`, `look`, `hide` and `unhide`, the refusal of a changing tool over stdio, the stdio list of seven tools and its `look`, and `doctor` (that one against an engine that the test kit started at the high level). In detail: the real service answered `status` over its pipe, and `overview` and `look` showed a session's `42`; `hide` and `unhide` worked; the pipe was the account's alone; a second `serve` ended well (exit 0), said that a service already runs, and the first went on; a remote client was refused; CTRL+BREAK ended the service; nothing listened on TCP or UDP; `serve` in an elevated window was refused; `tenawa mcp` listed the seven reading tools, `look` showed `42`, and a changing tool called by name was refused with `unsupported` while the screen stayed the same; `doctor` at the ordinary level named an engine started in an administrator window. Not run there: `whats_new`, `history`, `find_conversations`, `engine_functions`, and `my_turn` beyond its answer when no service runs. A second run (run 50113806096, 2026-12-18; the same kind of runner, the engine started by the test kit) also showed: a command line at the high integrity level talked to the service at the ordinary level (`status` said it runs and `overview` listed the session), and `say` and `press` through the command line were refused with `unsupported` while the screen stayed the same (`press` was given the screen token of a `look`; those two tools had not been opened on Windows then). In a third run (run 50120745509, 2026-12-18) the stdio server also ended with 0 when its input closed (in run 50100158028 it had been seen still running 30 s after, which was the fault of the way the test closed its end of the pipe). With `engine_start` set to `"self"` in the settings file, `tenawa serve` starts the engine when it is not running: it looks for `herdr-core.exe` in the folders of the `PATH` of the window where `serve` was started (only folders written with their full path; the current folder is not looked in) and, when none holds it, in `%LOCALAPPDATA%\Programs\herdr-core`, the folder of the engine's own Windows installer (added 2026-12-26, tested with stand-ins, and once with the real engine on 2026-12-27), runs `herdr-core.exe server start` without a window, hands the engine the environment of that window without the variables that start with `TENAWA_` or `HC_TERMINAL_`, and waits until the engine's pipe passes the check that it is this account's engine. Nothing stops or restarts the engine. When nothing was chosen, or `herdr-core.exe` is in neither place, nothing is started and the service says so once. Run on a Windows runner of the check job (runs 50213799200 and 50223389444, 2026-12-18; throwaway computers, test session names, and a guard program standing under the name `herdr-core.exe`, not an engine that a person installed): the engine was started, its pipe was the account's, `overview` listed its session and `look` showed `42`, the engine still answered after the service ended with CTRL+BREAK, nothing was started when nothing was chosen or when no program was on `PATH`, and the engine did not get the variables that start with `TENAWA_` or `HC_TERMINAL_`. Run once on a person's Windows 11 computer (2026-12-20; nobody at it, over SSH and one scheduled task, about 12 minutes; the program was the unsigned `tenawa.exe` that the button workflow built, and the engine's Windows build was placed by hand, because Windows had no setup then): `serve` started the engine within a second from the folder put on the `PATH` of its window, and it kept answering after the console window of `serve` was closed; a second `serve` did not start the engine again; `overview` and `look` answered (`look` showed `42`) and `say` was refused with `unsupported` (the program of that day only read); `serve` was refused in the SSH window of the administrator, where `status`, `overview` and `look` still answered; `language = "ko"` in the settings made the answers Korean (in the program of that day the answers were English when the line was absent). `tenawa doctor` there also recommended commands that Windows refused then (`tenawa setup …`, `tenawa address set …`) and named a local address that the service of Windows does not listen on; both were fixed afterwards. Without a `language` in the settings, tenawa on Windows now follows the display language of the account (Korean if that is Korean, English otherwise), and `tenawa doctor` on Windows no longer recommends commands that Windows refuses or names an address the service does not listen on. That fix has unit tests that do not depend on the operating system, and it compiles for Windows; the tests that only the Windows job of the check runs ran to ok on an English Windows runner (run 50651587820 of the public repository, 2026-12-20), and the unit tests ran on its Linux and macOS runners; the fixed program was run once on that same Korean Windows 11 computer the next day (2026-12-21, nobody at it, over SSH and a scheduled task): with no `language` line `tenawa status` and `tenawa doctor` answered in Korean, with `language = "en"` in English, and an administrator's SSH window answered in Korean too ([what has been tried](guide/tried.md)). Not seen: whether the engine goes on at logoff or shutdown, or when the service was started in an SSH session of an account that is not an administrator; which variables the engine needs; a second account; a real agent. One computer, one time. Built as well: the entrance for apps on this computer only (`127.0.0.1`, opened under the same condition as elsewhere) with `approve`, `keys` and `connections` (`connect` refuses there without an outside address), alerts to webhooks and to a session of this computer, and `mute`. Since then `tenawa setup` also sets up an outside address there (Tailscale's Funnel, or one you write yourself; no Cloudflare tunnel); it was run with a stand-in for Tailscale only, and no chat app has reached a Windows computer through it. Of this part: built, and tested with stand-ins on macOS. Its five tests with the real program, with stand-ins for agents, ran to ok on GitHub's Windows runner three times on 2026-12-23: run 51328963499 (the Windows job of that run failed all the same, in one unit test that held an old number), run 51347531094 (the Windows, macOS and Linux jobs all green) and run 51374854756 (the Windows and Linux jobs succeeded); **it has not run on a person's Windows computer**, and was not tried with a real chat app. Everything else answers "not supported on Windows yet": no `accounts` or `engine_call`, no `channel` alerts, no capture, and no joining of computers. `tenawa setup` (it sets the service to start when you sign in) and `tenawa uninstall` are built and tested with stand-ins, and ran once with the real engine on one Windows 11 computer (2026-12-27; over SSH with nobody at it, throwaway folders, a stand-in for the `Run` key): setup downloaded engine 0.1.21 and checked it by SHA-256, the service started it, a `cmd.exe` session answered a typed line, `uninstall` named the seven files setup had placed and `--purge` left them. No person has used them and no real `Run` value has been written ([what was tried](guide/tried.md)). A service is refused in an administrator window, and an engine started in one cannot be opened. There is no Windows package or install script: a person builds it. The Linux build ran once inside WSL2 on a Windows 11 computer (see [guide/setup.md](guide/setup.md#on-windows-inside-wsl)).
- It has been used for real on macOS only (three Macs). The real Claude, ChatGPT and Grok Bot apps were connected through a Tailscale address. On 2026-12-22 Claude and ChatGPT on the web were used once more, on one main computer, with connectors that already existed, to read and answer a waiting real Claude Code session; Gemini on the web made no tool call in ten requests, and no place to add a connector was found in Grok on the web. No app has connected through a Cloudflare address: Claude could not attach through a temporary tunnel, and a tunnel on a domain of one's own has not been tried.
- On Linux only the automatic tests have run, an install, setup and removal on the one-time test computers GitHub lends (on 2026-12-22 Claude Code and Codex were also started once there, without a login), and, once, install, setup, a first session and removal inside WSL2 on one Windows 11 computer.
- Claude Code, Codex, Antigravity CLI and Grok Build report their own state (working, waiting, done). OpenCode and Cursor's terminal agent can be started and instructed but report no state (OpenCode does with a plugin). Devin CLI, Gemini CLI, Qwen Code, Kiro CLI, GitHub Copilot CLI, Goose, Amp and Aider are started and instructed from options read in their help, and each was started once on 2026-12-17 in a test lab. Cline CLI, Crush, Droid, Kilo Code CLI, Mistral Vibe, Augment CLI, Continue CLI and pi are added the same way from their help and were each started three times on 2026-12-17 in a test lab, signed out and with the network denied. Devin CLI reported its own state there, and so did Qwen Code 0.30.3 (its 0.22.0 and Gemini CLI did not). Of the eight second-batch agents only Crush and pi reported a state (`idle`), with no model behind it. The others were seen only up to a first question (trust, sign-in or consent) because they were signed out, so nothing is claimed about their state or about what they do with a prompt. On 2026-12-21 the first question of Gemini CLI, Codex and Devin CLI, signed out, was looked at once each in a lab: Gemini CLI does not clear its screen when its trust question is answered but draws its sign-in question below it, which the reading of the screen now allows for; Codex and Devin CLI showed a sign-in screen first. Several of these programs ask such a question before they take the first prompt.
- The npm packages: 0.2.0 was installed from the registry on 2026-12-22, with npm and with bun, on a Mac and on four kinds of throwaway computer (macOS and Linux, Apple silicon, Intel, x86_64 and arm64): the program said `tenawa 0.2.0`. On the four throwaway computers the whole first use then ran from the npm-installed program, once each and unattended, without an outside address and with capture off: `tenawa setup` fetched and placed the engine and registered the service, `tenawa doctor` answered, a shell session was opened, typed into and read, and `tenawa uninstall`, `uninstall --purge` and removing the package left no registration (0.1.0 had been through the same on 2026-12-21). 0.2.1 (published 2026-12-27) was installed from the registry the same day on a Mac with Apple silicon, with npm and with bun, and the program said `tenawa 0.2.1`. On the four kinds of throwaway computer npm and bun installed it too, and the whole first use ran from the npm-installed program, once on each, as with 0.2.0. Not tried: pnpm, yarn, a computer without Node, `tenawa setup` typed by a person from an npm install, capture, an outside address or a real agent from an npm-installed program, a chat app with the published 0.2.0 or 0.2.1, a person's own Linux desktop, a physical Intel Mac ([what has been tried](guide/tried.md)).

What has been tried and what has not, by date, is in [guide/tried.md](guide/tried.md).

## Documents

| Document | What is in it |
|---|---|
| [guide/overview.md](guide/overview.md) | What it can do, its parts, its limits |
| [guide/setup.md](guide/setup.md) | Installing, what `tenawa setup` asks, checking, removing |
| [guide/connect.md](guide/connect.md) | Connecting chat apps, agents, keys, alert targets and a second computer |
| [guide/security.md](guide/security.md) | What is protected and what is not |
| [guide/tried.md](guide/tried.md) | What has been tried for real, and what has not |
| [guide/tools.md](guide/tools.md) | Reference: tools, error codes, commands, settings, files |
| [guide/install.md](guide/install.md) · [guide/agent-guide.md](guide/agent-guide.md) | Pages written for agents: when asked to install tenawa, and when using it |
| [CHANGELOG.md](CHANGELOG.md) | What changed in each version |

## Contributing and license

How to build, check and propose a change is in [CONTRIBUTING.md](CONTRIBUTING.md); how to report a vulnerability in private is in [SECURITY.md](SECURITY.md).

Apache 2.0 ([LICENSE](LICENSE)). The licenses of the packages tenawa uses are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
