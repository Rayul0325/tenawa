# Installing tenawa and the first run

How to install tenawa, set it up, check it, connect to it and remove it. The words (engine, session, capture, service, outside address, main computer) are explained in [overview.md](overview.md#how-it-fits-together).

한국어: [setup.ko.md](setup.ko.md)

## Install

**Paste this to your agent.** If you work with a coding agent such as Claude Code or Codex, give it this one sentence:

> Install tenawa on this computer: get the source from `https://github.com/Rayul0325/tenawa`, follow `guide/install.md` in it step by step, and ask me before going on at every point where the guide says the owner decides (the owner is me).

[guide/install.md](install.md) is the page written for the agent, and [Ask your agent](#ask-your-agent) below says what it does. No real agent has followed that page end to end yet: it was written and read against the program's help and the tests, not run.

To do it yourself, read on. There are two ways: npm (or bun), and building from source.

**With npm.** You need Node 18 or newer. Then:

```sh
npm install -g tenawa
tenawa --version     # prints the version, for example tenawa 0.2.1
```

npm puts the launcher `tenawa` on your `PATH` and, next to it, the one package that fits your computer: `tenawa-darwin-arm64`, `tenawa-darwin-x64`, `tenawa-linux-arm64` or `tenawa-linux-x64`. tenawa's packages run no script while they install. With bun it is `bun install -g tenawa`; the launcher is a Node script, so bun needs Node 18 or newer on the computer too. If npm says it cannot write to its global folder, that is a matter of how npm is set up on your computer; do not use `sudo` for it. There is no package for Windows: there, `tenawa` says so, and you build from source (below; what has been built and run on Windows is x64 only). The macOS programs are not signed ([guide/security.md](security.md)).

**After an npm install, what `tenawa setup` writes.** `tenawa setup` writes the path of the program inside npm's own folder (the `bin/tenawa` of the package `tenawa-<os>-<cpu>`, for example `tenawa-linux-x64`) into the registration that starts the service and into the capture line. So remove in this order: `tenawa uninstall` first, then `npm uninstall -g tenawa`. The other way round leaves a registration that points at a file that is gone (seen on 2026-12-21, once each on a Linux x86_64 and a macOS Apple silicon throwaway computer of GitHub's: the registration file stayed, the program it names was gone, the service manager still said the service was running, and after the package was installed again `tenawa uninstall` took everything away). When the path of the program has a folder named exactly `node_modules` in it, `tenawa setup` and `tenawa uninstall` say this order in their closing lines. They do not say which package manager did it (bun, pnpm and yarn use that folder name too): they say "the package manager that installed it" and show `npm uninstall -g tenawa` as the example. If the registration already points at a program that is gone, `tenawa doctor` says so and says to run `tenawa setup` again. With a tool that keeps a separate folder for each Node version (nvm, for example), removing that Node version removes the program with it (read from the code, not seen). `tenawa setup` from a program that npm placed was run once on each of GitHub's four kinds of throwaway computer, unattended, and the registration did name the path inside npm's folder; no person has typed it yet.

**From source.** You need the Rust toolchain, installed with `rustup`. The Rust project's own page says how to get it: <https://www.rust-lang.org/tools/install>. `cargo`, the command in step 2, comes with it. The Rust version to use is written in the file `rust-toolchain.toml` of the source. `rustup` reads it there and uses that version by itself.

1. Get the source: `git clone https://github.com/Rayul0325/tenawa.git`.
2. In the source folder, build the program:

   ```sh
   cargo build --release --locked -p tenawa
   ```

3. Copy the one file `target/release/tenawa` into a folder on your `PATH` (the folders your terminal looks in for commands), for example `~/.local/bin`.
4. Check it: `tenawa --version` prints the version (`tenawa 0.2.1` for the version of this tree). If the terminal does not find `tenawa`, the folder of step 3 is not on your `PATH`.

To remove a tenawa that you built, delete that file. If you have run `tenawa setup`, run `tenawa uninstall` first ([below](#change-an-answer-or-remove-tenawa)); the same goes for `npm uninstall -g tenawa` after an install with npm.

Nothing else installs tenawa yet. Three more ways are prepared, and all of them would put the same program on your computer: an install script, Homebrew and the Rust package registry. None of these three is published. Publishing them is a step for the project's owner.

What was seen of installing it from the npm registry (2026-12-21, 2026-12-22 and 2026-12-27) is in [guide/tried.md](tried.md); `tenawa setup` was run from a program that npm placed on each of GitHub's four kinds of throwaway computer, once with 0.1.0, once with 0.2.0 and once with 0.2.1, unattended, and not yet by a person.

**The engine.** tenawa needs the engine in version 0.1.21 or newer. You do not install it yourself, and you do not have to find out whether you have it. `tenawa setup` uses the engine that is on the computer and installs version 0.1.21 where it finds none. When it has finished, setup lists what it did, and the first line of that list says which of the two happened.

- Setup checks the download before it runs or installs anything of it. It compares the SHA-256 of the download (a fingerprint of the file) with the one in the engine's release list. On macOS it also checks the signature of the app bundle inside (an app bundle is the form in which macOS apps are packaged). It runs no script it downloaded.
- The SHA-256 shows that the download arrived whole, not who made it. The release list comes from the same server as the download, so whoever could replace the one could replace the other.
- In three cases no signature covers the program that gets installed, and the install rests on the SHA-256 alone: a macOS build without an app bundle, an install as root (the administrator account) on macOS, and every install on Linux. The same list says when that was so.
- If you would rather decide this yourself, install the engine your own way before you run setup. Setup then uses what it finds and downloads nothing.
- An engine older than 0.1.21 stops setup. Setup then says how to upgrade it (`hc update`). tenawa itself never upgrades or removes an engine.

## First run

Two ways, and both go the same way: setup, then a check, then connecting a chat app.

### Ask your agent

If you work with a coding agent such as Claude Code or Codex, give it the sentence at the top of [Install](#install). [guide/install.md](install.md) is the page written for the agent. It lists every choice that has to be made (what each answer means in plain words and which option carries it), asks you each of them, runs `tenawa setup` with your answers, checks the result with `tenawa doctor` and tells you what is left and the next step. The agent never makes those choices for you. It also never approves a connection by itself: the confirmation number that ties a request to you is read from your own screen, and the guide says why. No real agent has followed that page yet; it was written and read, not run.

### By hand

Four steps, in this order:

1. `tenawa setup` prepares the computer (below: what it shows first, what it asks, the same answers as options, and the report it ends with).
2. `tenawa doctor` says what works, what is left to fix and how ([Check that it works](#check-that-it-works)).
3. `tenawa connect` connects a chat app ([Connect](#connect)).
4. Try it in the app: ask it to list your sessions.

`tenawa setup` prepares a computer in one run. Run it in a terminal. It asks its questions first and changes nothing until all of them are answered. At the end it prints a report: what it did, and the command that undoes each thing, and a last line that starts with `Next:`.

Setup does three things without asking, and the report names each of them:

- It finds the engine, or installs it (see [Install](#install)).
- It decides who starts the engine. The engine does not start by itself, so something has to start it when it is not running: the Herdr app if the computer has it, otherwise the tenawa service. The option `--engine-start self|external` overrides that choice.
- It registers the service to start when you log in.

### What setup asks

Before the first question setup prints two short blocks. The first says what it found on this computer: whether an engine program is there, and whether `tailscale` and `cloudflared` are on the `PATH`. The second says what it will do whatever you answer: download the engine build it was tested with when no engine program was found, and register the service to start when you log in. Neither block runs a program or changes anything. The first screen reads like this (the sentences are the program's own, written out here from its code; the path is an example, and the lines say what was found, so yours may differ):

```text
tenawa setup: looked at this computer first
  ✔ engine: a program was found (~/.local/bin/hc); its version is asked after your answers
  ✔ tailscale: found on PATH
  · cloudflared: not found on PATH
This is what setup will do (how to undo each thing is shown at the end):
  - register the tenawa service to start by itself when you log in
Your answers below decide the rest.

Is this the first computer you use tenawa on?
  1) yes, the first one: it becomes the main computer and gets the outside address
  2) no, there is a main computer already: this one joins it
Answer 1 or 2 (the older words `main` and `member` work too):
```

Then setup asks four questions, in this order. You can change every answer later: run `tenawa setup` again with that one option. The language of the questions is the one `--language` names; without it the one in the settings, and without that the locale of the terminal that started setup: the first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set and not empty counts, and its language part (the text before the first `_`, `.`, `@` or `-`) `ko`, as in `ko_KR.UTF-8`, gives Korean, anything else English. The questions are shown below in English.

**1. Is this the first computer you use tenawa on?** Answer `1` and this computer becomes the main computer, the one with the outside address. Answer `2` only on a further computer that is to join a main computer you have already set up; setup then asks for the main computer's outside address, and Enter leaves it open. The older words `main` and `member` work too.

**2. Outside address?** (Only on a main computer.) Setup asks: `Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?` and says in its next line that this is an address on the internet (the outside address) that reaches tenawa on this computer, that anyone who reaches it can ask to connect, and that a request without a connection you approved is refused.

- Agents on the same computer need no outside address. If they are all you want for now, answer `n`. Setup remembers that answer too, so a later run does not ask this question again. To get an address later, run `tenawa setup --address` with one of the other answers.
- Chat apps and a second computer need an outside address. `y` makes one with Tailscale Funnel or a Cloudflare tunnel, whichever this computer has; with neither program on it, setup makes none and says so (it is not an error). The older words work too: `tailscale` turns on Tailscale Funnel; `cloudflare` makes a Cloudflare tunnel, and setup then asks for the host name, which is the name the address is to have; `auto` is `y`; `none` is `n`. An `https://` address is for a tunnel you run yourself.
- If `tailscale` is on the computer, setup first runs one read-only command (`tailscale funnel status --json`) and says so when Tailscale's port 443 already serves something else. Setup will not put an address there by itself, and adds or turns off no line there. It knows the three lines a person made by hand for a path of that port (all three, each forwarding to tenawa's port with its own path repeated at the end of the target) and uses them; when they are missing it shows the commands for the missing ones, only where that port is already open to the internet, and does not run them. Those commands were run by hand once, on one Mac. [guide/connect.md](connect.md#an-address-under-a-path-when-something-else-already-uses-port-443) describes the way.
- Tailscale and Cloudflare each need an account of yours and their own program on the computer, installed and logged in before you run setup. tenawa does neither for you. [guide/connect.md](connect.md#get-an-outside-address) says what each of them needs.
- Of these answers, `tailscale` has been run for real, once; `cloudflare` has not. For Claude, a Cloudflare address has to let Claude's requests through, and the quick tunnels under `trycloudflare.com` do not: the same page of the guide says what was seen and what Cloudflare's pages say.
- What stands at the outside address is tenawa's entrance, not your terminals. Whoever reaches the address can ask to connect, and a request without a connection you approved is refused. Read the [limits](overview.md#limits-to-know-before-you-open-an-outside-address) before you give an address.

**3. Capture?** Setup asks: `Open new terminal windows as sessions tenawa can see? (adds one line to your shell's start file) [y/n]`. (`on` and `off` work too.)

- With `y`, setup adds one line to the file your shell reads each time it starts (for zsh that is `~/.zshrc`; setup also knows the files of bash and fish). From then on every terminal window you open becomes a session. A connection can read each new window, and a `full` connection can type into it, unless you hide its session. Hiding has the limits named [above](overview.md#limits-to-know-before-you-open-an-outside-address).
- With `n`, tenawa sees only the sessions it starts itself and those already in the engine. An agent you start by hand in an ordinary terminal window stays invisible. A helper can still start agents through tenawa, and you can start one as a session yourself with `tenawa run <command>`.
- If capturing a window fails for any reason, the ordinary shell opens instead, after one second at the latest. `tenawa capture off` takes the line out again.

**4. Start mode?** Setup asks: `When a chat app asks tenawa to start an agent (Enter: decide later):` (with a mode already chosen, `Enter: keep <mode>`). Answer `1` (`ask`) or `2` (`bypass`); the older words work too. This is how tenawa starts an agent when a helper asks it to start one. `1` starts the agent the way you would: it asks for permission as its own settings say. Two built-ins differ, by their own documents: `pi` asks nothing before a tool call in any mode, and `vibe` by default accepts file edits without asking (its default policy is `accept-edits`). `2` adds the agent's option that turns asking off, when its definition has one (for Claude Code, `--dangerously-skip-permissions`), so the agent then acts without asking anybody. There is no default: if you press Enter, the choice stays as it was, and on a first run that means open. While it is open, tenawa refuses a request to start an agent unless the request itself says which mode it wants. A request may always say so, and your choice here is used only when it does not. So `ask` here does not keep a `full` connection from starting an agent with `bypass`.

Language is not asked: setup takes it from `--language`, else from the settings, else from the locale it was started in (the first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set and not empty; its language part, the text before the first `_`, `.`, `@` or `-`, is `ko`, as in `ko_KR.UTF-8`, for Korean, anything else is English) and writes it into the settings. Change it with `tenawa setup --language en|ko`.

One choice is never asked and exists only as an option. `--default-agent <name>` names the agent that starts when a request names none (`claude` for Claude Code, `codex` for Codex). Without it, every request to start an agent has to name the agent.

The smallest first run is `main`, capture `off`, and `none` for the outside address. Then nothing outside can reach tenawa, no start-up file of your shell is changed, and agents on the same computer can use tenawa. Capture and an outside address can be added later, each with one option of `tenawa setup`.

### The same answers as options

Every question has an option with the same meaning, and setup does not ask a question whose option you give. So an agent can run setup for you.

| Question | Option |
|---|---|
| Is this the first computer (main), or does it join one | `--role main\|member` |
| Capture | `--capture on\|off` |
| Start mode | `--start-mode ask\|bypass` |
| Outside address | `--address auto\|tailscale\|cloudflare\|none\|https://...` |
| Language (never asked) | `--language en\|ko` |
| Default agent (never asked) | `--default-agent <name>` |

- `--address cloudflare` also needs `--cloudflare-hostname <name>`. `--address auto` takes Tailscale when the program `tailscale` is installed. When only `cloudflared`, Cloudflare's tunnel program, is installed, it takes Cloudflare and needs a host name as well. Both take it from `--cloudflare-hostname`, or, when the settings hold a Cloudflare address that an earlier setup made, from that address.
- **A computer that joins** gets `--role member --main-address <address of the main computer>`. Setup does not join it. It ends with the `tenawa join` command for you to run ([guide/connect.md](connect.md#join-a-second-computer)).
- **Without a terminal** (an agent runs it), setup asks nothing. Three answers have to be there: the role, capture and the outside address. Each comes from its option or from an earlier run, and `--address none` counts as an answer. If one is missing, setup changes nothing, names the missing options and stops. The start mode may stay open, and the language is never asked.

[guide/tools.md](tools.md#preparation) has every option and what each step does to your computer.

### The report of a run

This is the report of a run that prepares a main computer with capture on and an outside address from Tailscale, run with all its answers as options (so, without a terminal, setup prints no blocks first). tenawa starts agents without adding their "do not ask for permission" option (each agent's own settings still apply), and `claude` starts when a request names no agent. The lines are explained under the sample.

```text
$ tenawa setup --role main --capture on --start-mode ask --default-agent claude --address tailscale --language en
What setup did, and how to undo each thing:
- Engine: version 0.1.21 is here (~/.local/bin/hc); nothing was installed.
- Engine start: external (the Herdr app is here: /Applications/Herdr.app). tenawa never starts the engine; until something else (the Herdr app) starts it, tenawa answers `engine_down`.
    undo: tenawa setup --engine-start self
- Auto-start: ~/Library/LaunchAgents/tenawa.service.plist written. It is loaded: the service (`tenawa serve`) starts when you log in, and was asked to start now. The service is running: it answers.
    undo: launchctl bootout gui/501/tenawa.service; rm ~/Library/LaunchAgents/tenawa.service.plist
- Role: main: this is the main computer. Other computers join it with `tenawa join <its outside address>`.
- Capture: Capture is on for zsh. The capture line is in:
     ~/.zshrc: changed
   Terminal windows opened from now on become sessions; open ones stay as they are.
    undo: tenawa capture off
- Start mode: ask
- Default agent: claude
- Outside address: https://macbook.tailnet.example (Tailscale Funnel turned on, forwarding to http://127.0.0.1:8362). This is the address to give a chat app as its MCP server address.
    undo: tenawa setup --address none
- Language: en (as asked)
To take away everything setup made (the engine and tenawa's own files stay): tenawa uninstall
Next: `tenawa connect` (connect a chat app)
```

This is not pasted from one run. It was written out by hand from the sentences the program's code writes for each line, and each line was compared with that code for this release (tests pin parts of most of its lines). No real run has printed this report as it stands. On 2026-12-14 GitHub's throwaway computers, and on 2026-12-15 a third Mac, ran `tenawa setup` with this wording in English, but in another situation (no engine there before, so the engine was installed; the service starts the engine; no agent chosen; no outside address; capture off), so their lines for the engine, the engine start, the default agent, the address and capture read differently from the ones below. The address `macbook.tailnet.example`, the number `501` (the id of a user) and the paths are examples of the kind of thing you will see.

Each line that starts with `-` is one thing setup did. The `undo:` line under it is the command that takes that thing back. Four of the lines, explained:

- `Engine start: external` means that setup left starting the engine to the Herdr app, because this computer has the app. With `external`, tenawa itself never starts the engine, and that is what the rest of the line says. While the engine is not running, tenawa has no sessions to show, and a tool that needs the engine answers `engine_down`. Start the Herdr app then, or run the `undo:` command under the line, which hands the starting to the tenawa service. On a computer without the app, setup chooses `self` by itself, and the tenawa service starts the engine.
- `Auto-start` is the registration of the service with macOS. `launchctl` is the macOS command that manages such registrations, and the `.plist` file is the registration itself. The line says that macOS took the registration (`It is loaded`) and that the service was asked to start. It ends with `The service is running: it answers.` because the service answered setup. When no service answers, it ends with ``Whether it is running now: `tenawa status`.`` instead. Where setup has just started the service itself, it waits up to 10 seconds for the service to answer (and, where the service starts the engine, for the engine too) before it writes the line; a service that did not answer in that time is said to have `not answered after 10 seconds`, and an engine that did not answer is said not to have answered yet, with `tenawa doctor` to look.
- `~/.zshrc: changed` means that setup wrote the capture line into that file. There is nothing for you to do.
- `Outside address` is the address to give a chat app. `http://127.0.0.1:8362` is tenawa itself on this computer: the tunnel passes requests on to it.

### Check that it works

`tenawa status` shows where things stand at any time. This is what it shows after a setup like the one above, written out from the program's code in the same way as the report (the process number and the times are examples):

```text
tenawa 0.2.1
Engine:           running, version 0.1.21 (engine_start: external)
Service:          running (pid 74755, since 2026-11-19 17:26:38 +09:00)
Role:             main
Outside address:  https://macbook.tailnet.example
Capture:          on
Start mode:       ask
Connections:      0
Alert targets:    none
Last error:       none
```

- `Engine` and `Service` both say `running`: the engine is there, and the service answers. That is what to look for.
- The time after `since` is in this computer's local time, to the second, with its offset from UTC behind it (`+09:00` on the Mac of this run). `tenawa status --json` gives the same moment in UTC.
- If `Service` says `not running`, the same line says what to do: run `tenawa serve` in a terminal that you leave open, and the service runs there. On the one Mac where it was tried, the real `launchctl` started the service right after setup. Look at this line after your own first run all the same.
- If `Engine` says `not running`, the engine has to be started by whoever `engine_start` in the brackets names: `external` is the Herdr app, `self` is the tenawa service.
- The lines from `Role` to `Start mode` are your answers. What you have not chosen shows as `none`, and so does the answer `none` for the outside address.
- `Connections` and `Alert targets` stay empty until you connect something (next section). A target whose last delivery failed says so on that line, for example `last delivery failed: refused`.
- `Last error` shows a problem for as long as it lasts, for example a mistake in the settings file.

Then run `tenawa doctor`. It says in a few lines what works, what has to be fixed and how, and what is not decided. A `✔` line works. A `✘` line is something the program knows is broken (the engine or the service is not running, a joined computer is not connected, the main computer is not reached); it comes with one line that says how to fix it, and with any `✘` line the exit code is `1`. A `?` line is not known to be broken: what you have not decided (no outside address yet, no start mode), an outside address on a port other than 443, the last start of an agent on this computer that failed, a last error the service recorded; it never changes the exit code. The last line, `Next:`, says how many things there are to fix or, when there is none, the one step that follows. It measures nothing of its own, starts no program, asks nobody outside this computer and works while the service is down. `tenawa doctor --json` prints the same as one object. More in [guide/tools.md](tools.md#tenawa-doctor).

Once the engine and the service run, `tenawa ls` lists the sessions. Where there is none yet, it says `No sessions.` A session appears when you open a new terminal window with capture on, when you start a program with `tenawa run <command>`, or when a helper starts an agent.

## Connect

**An agent on the same computer** (Claude Code, Codex, Antigravity CLI, OpenCode, Cursor's terminal agent). Register the command `tenawa mcp` in the agent's list of MCP servers:

```sh
claude mcp add tenawa -- tenawa mcp    # Claude Code
codex mcp add tenawa -- tenawa mcp     # Codex
agy mcp add tenawa -- tenawa mcp       # Antigravity CLI
```

OpenCode and Cursor take an entry in their configuration file instead; [guide/connect.md](connect.md) has both. The agent is an inside caller: it needs no approval and no outside address. It is listed all 21 tools; `file_link` is for the apps connected from outside and answers it `unsupported`, so 20 of them work for it. The first two commands were looked up on the vendors' own pages on 2026-11-19. Neither was run against the real agent: the one real Claude Code that has called tenawa this way was given `tenawa mcp` in an MCP config file instead. On 2026-11-25 Antigravity CLI, OpenCode and Cursor's terminal agent each called tenawa this way once, on one Mac, against a separate test instance: the third command was run there with the full path of that instance's program in the place of `tenawa`.

**A chat app** (ChatGPT, Grok, Claude). This needs an outside address. On the main computer, run `tenawa connect`:

```sh
tenawa connect
```

At a terminal it first checks that something can be connected here (the settings can be read, this is not a joined computer, there is a plain outside address, the service answers). Then it prints the address to give the app (`Step 1. In the chat app's settings, add a custom connector (MCP server) with this address:`), says where the menu names of each app are written, and says what to do when the browser on this computer cannot open the app's page (`Step 2. The app then opens a page with a number.`). It asks `Type the number from that page: `, shows who asks, and asks `What may this app do? view (read only), full (everything, including running any command on your computers) or deny; empty to cancel: `. There is no default: an empty answer approves nothing and the request keeps waiting. Without a terminal, or with `--json`, it asks nothing, approves nothing and prints the address and the next step. (With the language `ko` in the settings, these sentences come out in Korean.)

The steps by hand, which an agent or a script uses and which `tenawa connect` follows, are these:

1. In the chat app, add a custom MCP server (some apps call it a connector). Give it the outside address exactly as `tenawa status` shows it, with nothing added. Where ChatGPT, Grok and Claude keep this is in [guide/connect.md](connect.md#the-way-through-each-apps-menus): for ChatGPT and Claude as it was seen in the apps on 2026-11-20, for Grok as its own page gave it on 2026-11-19.
2. The app opens a browser page from tenawa that shows a confirmation number. The page opens where you use the app, which need not be the main computer.
3. On the main computer, run `tenawa approve <number> --level view`, or `--level full`. Without `--level`, the command asks for the level. Approve only a number that your own app has just shown you.
4. `tenawa connections` lists the new connection. With the same command you change its level or end it.

`tenawa connect` adds no other way to approve. Before you type the number it shows nothing about waiting requests, so a request you did not open cannot be approved by a glance: the number is still typed on the main computer and the level is still chosen by you. Why the number matters: anyone who reaches the outside address can open a request under any app name and any return address, so the name and the address shown for a request prove nothing; only the number on your own screen ties a request to you ([guide/security.md](security.md#how-a-connection-comes-to-exist)). `tenawa connect` was tested against a stand-in app, not yet against a real chat app.

Nothing is allowed before step 3. To let the app answer your agents it needs `full`; with `view` it can only look. Claude and ChatGPT have gone through these steps once each with `view`, and on the evening of the same day with `full` as well (2026-11-20, on one Mac). On 2026-11-21 Claude, ChatGPT and the desktop app Grok Bot did it with `full`. Grok on the web has not. The apps change their menus.

[guide/connect.md](connect.md) has the full steps for both and what to do when a step fails. It also covers a key for a script, alert targets, and joining a second computer.

## Change an answer, or remove tenawa

- **To change an answer,** run `tenawa setup` again with that option, for example `tenawa setup --address none`. What you chose before stays. Your answers are kept in the settings file `~/.config/tenawa/settings.toml`, which you can also edit by hand ([guide/tools.md](tools.md#the-settings-file) lists its keys).
- **To undo everything setup made,** run `tenawa uninstall`. It takes out the capture line, the registration that starts the service, and the outside address. A tunnel that setup turned on is turned off; one you had before stays as it is. A service that the registration had started ends with it.
- **What stays after that** is the engine and tenawa's own files. tenawa never removes the engine; if setup installed it, the `Engine` line of setup's report says where it is, and `uninstall` says so again, naming what you may delete by hand, while the engine is still just as setup put it there. `tenawa uninstall --purge` deletes tenawa's own files too: the settings, the connections, the record of past tool calls and your own agent definition files (files that describe a further agent to tenawa).
- **When uninstall cannot take something away,** it leaves that thing exactly as it is, says how to finish by hand, and ends with exit code 1 (the sign of a failed command).
  - It first tells the system to drop the registration that starts the service, and deletes the registration's file only afterwards. A registration that cannot be dropped keeps its file. On a Mac where `launchctl` cannot be run, uninstall prints the two commands to run yourself: `launchctl bootout` for the registration, then `rm` of its file.
  - tenawa's own files hold the record of what setup made, and a later `tenawa uninstall` needs that record. So while anything setup made is still there, `--purge` deletes nothing. Finish what uninstall told you, then run the same command again.
- **To remove the program itself,** delete the file you copied in [Install](#install), or, if you installed with npm, run `npm uninstall -g tenawa` after `tenawa uninstall` (not before: see [Install](#install)).

[guide/tools.md](tools.md#tenawa-uninstall) has every case.

## On Windows: inside WSL

On Windows `tenawa setup` does less than elsewhere (see **Setup and removal** below). `tenawa serve` needs the engine program (`herdr-core.exe`) on the computer; `tenawa setup` downloads it when it is not there. Either start the engine yourself, in an ordinary window (not one opened as administrator), and `tenawa serve` in another; or let `tenawa serve` start it: set `engine_start` to `"self"` in tenawa's settings file, which is `settings.toml` in `%LOCALAPPDATA%\tenawa\config` (`tenawa doctor` and `tenawa status` say the exact path while the engine is down and nothing is chosen or `external` is chosen). Put the line `engine_start = "self"` at the top of the file, before any line that starts with `[` (a line after a `[section]` heading belongs to that section, and the file is then refused as wrong), or change the value of the line that is there; if there is no file, make one that holds only that line. Nothing is chosen for you: without that line `tenawa serve` starts nothing and says once, in its log, where to choose (`tenawa doctor` and `tenawa status` say it each time they are asked while the engine is down). With it, when the engine is not running, `tenawa serve` looks for `herdr-core.exe` in the folders of the `PATH` of the window where you started it (only folders written with their full path; the current folder is not looked in) and, when none holds it, in `%LOCALAPPDATA%\Programs\herdr-core`, the folder the engine's own Windows installer uses, runs `herdr-core.exe server start` without a window, and waits for the engine's pipe. tenawa never stops or restarts the engine. If `herdr-core.exe` is in neither place, nothing is started: the service says once, in its log and as the last error of `tenawa status`, "The engine could not be started: cannot reach the engine: the engine program `herdr-core.exe` was not found on PATH or in %LOCALAPPDATA%\Programs\herdr-core (only folders given by their full path are looked in; nothing was started).", and looks again after 5 seconds, then after waits that double up to 5 minutes. That `PATH` is the one `tenawa serve` was started with, so after you change it, start `tenawa serve` again from a new window. `tenawa serve` itself is refused in a window opened as administrator (it says so and starts nothing): start it from an ordinary window. The folder of the settings file may have to be made first (`%LOCALAPPDATA%\tenawa\config` need not exist before `tenawa serve` has run once); make the folder and the file from an ordinary window, not one opened as administrator. That last part is advice: what happens to a file made in an administrator window was not seen. Three things to know. The engine gets the environment of the window where `tenawa serve` runs, without the variables whose names start with `TENAWA_` or `HC_TERMINAL_`, so what stands in that environment, secrets included, can be visible in the terminals the engine opens. A `PATH` entry in quotation marks is not searched. And an engine of another account that holds the same session name (`default`, unless `HC_SESSION` says otherwise) blocks the start: tenawa then starts nothing and says so; start the engine by hand from an ordinary window once the engine that holds the name has ended, or use another session name through `HC_SESSION`. On Windows, a `language` line in the settings file always decides the language of tenawa's words (`language = "ko"` or `language = "en"`, at the top of the file like `engine_start`; only `tenawa setup --language` writes it on Windows). Without that line tenawa follows the display language of the Windows account ("Windows display language" in the settings of Windows): Korean if it is Korean, English for any other language and when it cannot be read. If the language is wrong, that one line corrects it. What has been seen: `language = "ko"` in the settings gave Korean on one person's Korean Windows 11 (2026-12-20). On the same computer the next day (2026-12-21, once), with no `language` line, `tenawa status` and `tenawa doctor` answered in Korean; with `language = "en"` they answered in English; and an administrator's SSH window answered in Korean like the scheduled task of the same account. Not seen: the service itself reading the value (its log is in English whatever the language), a person typing at a window, the display language changed while logged in, a second account, a Windows that is Korean by region only, and a person's English Windows (the tests of the check job's Windows job ran to ok on an English Windows runner, run 50651587820). The settings file may be saved with a byte-order mark; it was read. The engine keeps its own files in the folder `%LOCALAPPDATA%\herdr-core\<session name>` (`default`, unless `HC_SESSION` says otherwise), and on the one computer where this was looked at it registered nothing else (no scheduled task, start-up entry or service). (`tenawa serve`, the reading tools, the tools that write to a session or end it (`say`, `press`, `stop_turn`, `keep_alive`, `end_session`) and this start of the engine are built to run there, with only those tools listed over stdio MCP. They were run on throwaway Windows computers of GitHub (there the engine was a test guard under the name `herdr-core.exe`) and, once, on 2026-12-20, on one person's Windows 11 computer, with nobody at it, over SSH and a scheduled task: there the engine started within a second from the folder put on the `PATH` of the window of `tenawa serve`, and it kept answering after the console window of `tenawa serve` was closed: see the README and [guide/tried.md](tried.md). Not seen: whether the engine goes on at logoff or shutdown, or when `tenawa serve` was started in the SSH session of an account that is not an administrator (in an administrator's SSH session `tenawa serve` is refused), and which environment the engine needs. If `tenawa doctor` says the engine's pipe cannot be opened (access denied), the likely cause is an engine started in an administrator window: stop it and start it again from an ordinary window. Capture and joining another computer answer "not supported on Windows yet".) The Linux build can run inside WSL2 (the Linux that Windows runs) where that Linux has systemd as its init, and it did once, on 2026-12-16. This is what that one run showed, and what it did not.

**Without a window (built).** In an ordinary window, `tenawa serve --detach` starts the service without a window of its own and returns once it answers; `tenawa serve --stop` stops it. Its log is added to `%LOCALAPPDATA%\tenawa\data\service.log`, which only your account (and the system) can read. It gets the whole environment of the window you started it from, as above. A second `--detach` says that the service already runs. `--stop` stops only a service that was started with `--detach`, and it sends the engine nothing. Before you replace the program file, stop the service. This was run by its tests on one Windows 11 test computer, with no engine, and not by a person at the computer. A start when you sign in is set by `tenawa setup` (below). Not seen: what happens to it at sign-out or shutdown, or when the window or SSH session you started it from ends together with everything it started.

**Setup and removal (built).** In an ordinary window, `tenawa setup` writes one value, `tenawa`, to your account's `Run` key (`"<tenawa.exe>" serve --detach`), which sets the service to start without a window when you sign in, and then starts it. When a service already runs, setup leaves it and says which version it answers with. When there is no engine program on the `PATH` or in `%LOCALAPPDATA%\Programs\herdr-core`, setup downloads the build it was tested with (about 4 MB, from the engine's release site) into that folder. It compares its SHA-256 with the value built into tenawa before anything is unpacked; no signature is checked. At a terminal it asks first, and `n` ends setup with nothing changed; without a terminal it goes on, as on the other systems, after saying what it downloads. An engine that is there is never replaced. The download of a real engine build has been run once (2026-12-27, below); otherwise it is tested with stand-ins. It asks the start mode and the outside address; the engine start is `self` unless you give `--engine-start external`. The role and capture are not asked, and asking for them (`--role member`, `--capture on`) is refused. For the outside address it looks for `tailscale.exe` on the `PATH` and turns on its Funnel by the same rules as on macOS and Linux, or keeps an address you wrote (`--address https://...`); a Cloudflare tunnel is refused. With nobody at a terminal, `--address` has to be given (`--address none` for no address). Turning the Funnel on and off was run with a stand-in for Tailscale only. Setup also refuses, and changes nothing, in a window that is run as administrator, and in a window where a variable is set that the service would not get when you sign in: `TENAWA_CONFIG_DIR`, `TENAWA_DATA_DIR`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_RUNTIME_DIR`, `HC_SESSION`, `HC_SOCKET` (also one set for your whole account). Unset it. `tenawa uninstall` refuses the same window as setup does when it is run as administrator, and one where `TENAWA_CONFIG_DIR`, `TENAWA_DATA_DIR`, `XDG_CONFIG_HOME` or `XDG_DATA_HOME` is set (it would look in other folders than setup did). Otherwise it first asks what the value holds, then stops the service (also one you started with `serve --detach`), then deletes the value; a value that setup did not write, or that was changed since, is left and named. It also takes the outside address out of the settings and turns off the Funnel that setup turned on. The program and tenawa's two folders stay. `tenawa uninstall --purge` stops the service, deletes the value and then deletes the two folders as well; when anything could not be taken away (a service still running in a window too) it deletes nothing and says so. The engine's folders are never deleted, also not the one with an engine that setup downloaded. This was run by its tests on one Windows 11 test computer with stand-ins in place of `reg.exe` and the engine: no real `Run` value was written, nobody typed it at the computer, and whether the value starts the service at sign-in was not seen. On 2026-12-27 it ran once from setup to removal with the real engine on one Windows 11 computer (over SSH with nobody at it, throwaway folders, a stand-in for the `Run` key; see [what was tried](tried.md)).

**The run.** One Windows 11 computer that the owner pointed at, inside WSL2 (Ubuntu 26.04, systemd as init, bash as the login shell). It had no engine, no tenawa and no build tools; the SSH session on the Windows side was an administrator's, and nothing was written to the Windows side of the computer. The static Linux build (`build-x86_64-unknown-linux-musl`) of a run of the release workflow was installed with the install script (`dist/install.sh`, from a file address), and then:

- **Install.** The script printed `tenawa 0.1.0`. It said that `~/.local/bin` was not on the `PATH` (it ran under `sh`, without the login files); the login shell's `PATH` had it.
- **Setup.** `tenawa setup --engine-start self --role main --capture off --start-mode ask --address none --language en` in a login shell ended with exit code 0 in 3 seconds: it downloaded engine 0.1.21 and checked its SHA-256 (on Linux no signature is checked), wrote `~/.config/systemd/user/tenawa.service` and loaded it with the real `systemctl --user`. The report said that the service and the engine answer.
- **Doctor.** Right after setup, `tenawa doctor` showed the engine and the service as fine (exit code 0), and the unit was `active` and `enabled`.
- **First use.** A shell session was opened, `tenawa ls` listed it, the text `echo $((6*7))` was typed into it through tenawa, and its screen showed `42`. The session was ended and `tenawa ls` said "No sessions."
- **Removal.** `tenawa uninstall` disabled and deleted the unit; `tenawa uninstall --purge` deleted both tenawa folders. The engine is not removed by tenawa; it was taken away by hand after the run.

**Two things the run showed that are good to know.**

- **Lingering was off before setup and on after it.** The engine turns it on when it starts (its own guide says so); tenawa never turns it on or off. Setup now reads it and says what it saw, and `tenawa uninstall` says that it stays on and that `loginctl disable-linger` turns it off ([What setup says about lingering](#what-setup-says-about-lingering)).
- **A session is a real shell of yours.** What is typed into it through tenawa lands in that shell's history file: a `.bash_history`, which did not exist before, was created holding exactly the line the test had typed.

**What was not tried.** An outside address (Tailscale is installed inside that WSL but was not used), capture, a real agent, a chat app, WSL going idle or being shut down while the service runs, a restart of Windows, opening a WSL shell from Windows Terminal while capture is on, and a WSL without systemd. Do not take any of these as working.

### What setup says about lingering

On Linux, setup reads whether lingering is on for your account (`loginctl show-user`, before it registers the service and again after it waited for it) and says only what it saw: that it was off and is on now, that it is on, or, where it is off or `loginctl` gives no answer, that on a computer nobody stays logged in to you should run `loginctl enable-linger` yourself. It never turns lingering on or off. When it saw it go from off to on, it writes that into its record, and `tenawa uninstall` says that lingering stays on.
