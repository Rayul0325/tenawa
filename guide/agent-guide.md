# Using tenawa: a guide for agents

You are an agent that has tenawa's tools, through MCP or as commands (`tenawa <tool> ...`). This page says what to do in which order and what each refusal asks of you. The exact inputs and results of every tool are in [tools.md](tools.md).

The sample output on this page comes from test runs in isolated spaces: `demo` is a stand-in agent that prints one line and reports that it waits, and the folders are the tests' scratch folders. It was made on the command line, so the rows carry `hidden`, which only inside callers see.

## Installing tenawa

If you are asked to install tenawa for its owner, or to connect a chat app to it, this page is not the one to follow. [install.md](install.md) is: it lists every choice the owner has to make, the order of the steps, what you may run without asking, and what you never do (approve a confirmation number you found yourself, for one). The rest of this page is for using the tools once tenawa runs.

## What you are driving

A **session** is one terminal on one of the owner's computers. An agent (Claude Code, Codex, Antigravity CLI, OpenCode, Cursor's terminal agent, Grok Build, Devin CLI, Gemini CLI, Qwen Code, Kiro CLI, GitHub Copilot CLI, Goose, Amp, Aider, Cline CLI, Crush, Droid, Kilo Code CLI, Mistral Vibe, Augment CLI, Continue CLI, pi, another one) may run in it, or only a shell. Not every agent tells the terminal what it is doing: a session of OpenCode (without the plug-in of `opencode-status-plugin.md`) or of Cursor's terminal agent stays `unknown` whatever it does, so read its screen with `look` instead of waiting for its state.

- **`id`.** Every session has an address such as `t5`. A session of another computer is `<host>/t5`. Wherever a tool asks for `id` you can give the address, the `<host>/<address>` form, or the session's name (exact, upper and lower case count).
- **`state`.** It is what the agent in the session reported. tenawa never works it out from the screen.

| `state` | Meaning | What you can do |
|---|---|---|
| `working` | The agent is busy. | Wait, or `stop_turn` ([tools.md](tools.md#stop_turn)). Text you `say` is typed into the session all the same; what the agent does with text that arrives during its turn is the agent's own doing. |
| `blocked` | It waits for a person's answer. `wait_kind` says which kind: `permission`, `question` or `auth`. | Look at the screen, then `press`. |
| `error` | It reported an error. | Look at the screen. |
| `done` | It finished a turn and nobody has answered yet. | Look, then `say` the next instruction. |
| `idle` | It finished and was answered, or it has nothing to do. | `say` an instruction. |
| `unknown` | An agent program that reports no state, and none of its first questions is on its screen (see "Look at what you started"). | You cannot tell whether it waits: look at the screen before every send. |
| `none` | Not an agent: a shell or another program. | `say` types a line into it. |
| `exited` | It has ended. It is in no list. | Nothing can be sent. The answer is `not_running`, or `not_found` once the engine has dropped the ended session, as it does for a captured terminal window. |

- **`turn`** goes up each time the agent finishes a piece of work. **`unseen`** is true while the state is `done`.
- **Answering marks a session as seen.** A successful `say`, `press` or `stop_turn` turns `done` into `idle`. Looking never does.

## What you may call

It depends on how you reached tenawa.

- **Through `tenawa mcp` or the command line** you are an inside caller: every tool, no level.
- **Through the remote MCP address** you are a connection with one of two levels, which the owner chose. `view`, the lower one, has the tools that read: `overview`, `my_turn`, `look`, `whats_new`, `history`, `find_conversations`, `accounts`, `engine_functions`, and `alert_targets` with `action: "list"`. `full` has all 21. Your tool list shows only the tools of your level. Each tool in it also carries three MCP hints, `readOnlyHint`, `destructiveHint` and `openWorldHint`, worked out for what you may do with it. They are hints for your app, and no gate: the level check is the only one.

## Look, then act

**When to start.** Use these tools whenever the owner asks what is running, what their agents are doing, or whether anything is waiting for them, also when they do not say the name tenawa. The instructions both entrances give you say so, and say the rest of this paragraph too: when a session waits for the owner (`blocked`), tell them without being asked which session asks what and which choices its screen offers, and ask for their answer (`my_turn` shows these questions). Never answer a session's question in the owner's place: send a session only what the owner said. Whether an app follows these instructions is the app's choice; they are no gate, and what you may send is still decided by your level and by the owner's answer.

1. **Find what needs someone.** `my_turn` returns `waiting` (sessions that are `blocked` or `error`, the longest wait first, each with the bottom 40 lines of its screen and a `screen_token`) and `finished` (sessions that are `done`). `overview` lists all agent sessions with a count per state; with `scope: "all"` it includes plain terminals. A terminal that was started only to show another one through the engine's `attach` is no session: it is in no list, and `look` answers `not_found` for it.
2. **Look before you send.** `look` returns the session's row, the bottom of its screen (80 lines unless you ask for another number) and a `screen_token`. The token names the whole visible screen, however many lines you were shown, so the one from `my_turn` can go straight into `press`.

   ```text
   $ tenawa look --id api --lines 5
   {
     "agent": "demo",
     "folder": "/private/tmp/tnw-d0efa5c5/home/projects/api",
     "hidden": false,
     "host": "macbook",
     "id": "t1",
     "kept": false,
     "msg": "asks for permission",
     "muted": false,
     "name": "api",
     "origin": "engine",
     "parent": null,
     "program": "bash",
     "screen": "Allow this command?  1) Yes  2) No",
     "screen_token": "63443221f87d187d",
     "since": "2026-11-19T08:22:09.168637Z",
     "state": "blocked",
     "title": "",
     "turn": 1,
     "unseen": false,
     "wait_kind": "permission"
   }
   ```

3. **Act.** `say` sends text followed by Enter; the text arrives exactly as you gave it. `press` presses keys. Which one depends on the state: a `blocked` session takes `press` (next section), every other running session takes `say`.
4. **Read the answer.** A send returns `state_after`, the state read right after it:

   ```text
   $ tenawa say --id web --text 'now run the linter'
   {
     "id": "t2",
     "ok": true,
     "seen_marked": true,
     "state_after": "idle"
   }
   ```

`state_after` is `null` when the state could not be read at that moment. The send still happened: look at the session, and do not send again without reading.

`say`, `press`, `stop_turn` and `end_session` for the same session are handled one at a time, in the order they arrive. If another caller got there first, your call sees the session as it is when its turn comes.

## Answer a dialog

A `blocked` session shows a dialog: a permission question, a choice, a login. Text typed into it would pick an answer blindly, so `say` refuses:

```text
$ tenawa say --id api --text 'yes, go ahead'
{
  "error": "needs_answer",
  "message": "\"t1\" waits for an answer, and text would answer its dialog. Look at its screen; then answer with `press`, or repeat with `force: true` and that screen's `screen_token`."
}
```

To answer:

1. Read the `screen` of the session (from `my_turn` or `look`) and decide which keys choose the answer you want. That depends on the dialog: some take a digit alone, some need `enter` after it, some are moved through with arrow keys. The screen usually says.
2. Call `press` with those keys, in order, and the `screen_token` that came with that screen.

`press` reads the screen again right before pressing. If it is no longer the one your token names, no key is pressed and the refusal brings the screen as it is now:

```text
$ tenawa press --id api --keys 1 --keys enter --screen_token 63443221f87d187d
{
  "error": "screen_changed",
  "message": "The screen of \"t1\" is not the one this `screen_token` names; nothing was sent. Read `screen`, decide again, and use the new `screen_token`.",
  "screen": "Allow this command?  1) Yes  2) No\n(the screen moved on)",
  "screen_token": "d878fe36a48a33e7"
}
```

3. Read the new `screen`, decide again, and call `press` with the new token. Do not send the old keys without reading: the dialog may be another one. If the screen changes again and again, the session is still writing: look again a little later. A dialog that shows a running clock changes every second: Grok Build's question shows the seconds that have passed, and one `press` on it was answered `screen_changed` (seen once, 2026-11-26). There the refusal is normal: read the new screen and press again with its token. A spinner does the same: one `press` of `esc` on the spinner screen of Qwen Code 0.22.0 was answered `screen_changed` (seen once, 2026-12-17, in terminal output only).

   ```text
   $ tenawa press --id api --keys 1 --keys enter --screen_token d878fe36a48a33e7
   {
     "id": "t1",
     "ok": true,
     "seen_marked": true,
     "state_after": "blocked"
   }
   ```

4. Check `state_after`. If it is still `blocked` (as here, where the stand-in does not react to keys), look again: there may be a second dialog, or the keys did not do what you expected.

The keys `press` knows: `enter`, `esc`, `up`, `down`, `left`, `right`, `tab`, `shift+tab`, `space`, `backspace`, `ctrl+c`, `ctrl+u`, and a single character that one key types: a letter, a digit, or one of `` ` - = [ ] \ ; ' , . / ``. One call takes up to 20 keys. A character that needs two keys, such as `?` or `:`, is refused with `invalid_input`.

When the dialog wants typed text (a free answer to a question), use `say` with `force: true` and the `screen_token` of the screen you read. The same `screen_changed` rule applies.

## When a call is refused

Every failure is an object `{error, message, ...}`. The message is written for you; read it. What to do next:

| `error` | What happened | What to do next |
|---|---|---|
| `needs_answer` | The session waits for an answer and you sent text. Nothing was sent. | Look, then `press` (above). |
| `screen_changed` | The screen is not the one your `screen_token` names. Nothing was sent. | Read the `screen` in the refusal, decide again, use its `screen_token`. |
| `slow_down` | You made more than 120 changing calls in a minute, or more than 30 launches in an hour (the owner can change both numbers). | Wait the number of seconds in `retry_after_s`. If you are in a loop, stop it. |
| `timeout` | The call ran out of time, or it had already crossed to another computer when the line to that computer broke. **It may have been carried out.** | Look at the session before you repeat anything. After a tool that creates something, the message names what was left behind; `overview` shows whether a session is there. |
| `not_running` | The session has ended. (An ended session that the engine has dropped answers `not_found` instead.) | Nothing can be sent to it. Start a new one if the work is not done. |
| `not_found` | No session matches the `id`. It may have ended, or it is hidden from you. | `overview` for the current list. |
| `ambiguous` | A name matches several sessions. | Use the `id` of one of the `candidates`. |
| `host_unavailable` | That computer is not connected right now. Its sessions have not ended, and your call was not handed to it. | Work on other computers and try again later. `hosts` in `overview` shows `connected: false`. |
| `host_unknown` | There is no computer of that name. | Take the names from `hosts` in `overview`. |
| `main_unreachable` | You run on a joined computer (only there can this happen) and the main computer cannot be reached. Your call was not sent. | Sessions of your own computer still work. Other computers, `alert_targets` and `whats_new` do not until it is back. |
| `engine_down` | The engine of that computer is not running. | Nothing to do through tenawa; tell the owner. It works again by itself once the engine runs. `whats_new`, `history`, `find_conversations`, `accounts` and `alert_targets` with `action: "list"` still answer, because they read tenawa's own files. |
| `server_unreachable` | Command line and `tenawa mcp` only: this command could not reach the tenawa service of this computer. Either the service is not running, or you are running the command inside a sandbox that keeps it from the service (see "When the command line is closed to you" below). | If you run in a sandbox, it is not an outage: do not tell the owner the service is down and do not try to start it. Use the tools through MCP (`tenawa mcp`) instead. Otherwise tell the owner: `tenawa setup` registers the service to start by itself; `tenawa serve` runs it in a terminal. |
| `forbidden_level` | Your connection is `view` and the tool needs `full`. | Do not retry. Tell the owner what you wanted to do. |
| `unsupported` | The tool cannot do this here: for `file_link` (any action), a caller that is not an outside connection (the command line, a session on this computer), this computer joined to another, the entrance closed or not listening, no outside address, or a `download` or an `upload` of a session on a computer that does not say that it can carry files (an earlier version of tenawa, or not ready yet). | Do not retry. Tell the owner why, and what would have to change. |
| `unauthorized` | Your key or login is not valid any more. | The owner has to connect you again. |
| `invalid_input` | An input is missing, unknown or out of range. The message names it. | Correct the input. A key the tool does not know is refused, not ignored. When the message says that no start mode or no default agent is chosen, see [Start sessions](#start-sessions). |

The other codes belong to single tools and are in [tools.md](tools.md#error-codes). When you meet a code you do not know, read its message, and look at the session before you repeat the call.

How long a call may take before `timeout`: 30 seconds for most tools; 90 for `say`, `press`, `stop_turn` and `end_session` (the engine holds a send back while a person is typing in that terminal); 60 for `start_session` and `new_project`; 75 for `open_terminal`; 120 for `alert_targets`; 200 for `engine_call`; 400 for `new_branch`.

A `say` that takes seconds is not stuck. The engine answers a send only once it knows whether the program started to work. In the tests, with stand-in programs, that took about a second when the program reports no state or starts to work, and about 5 seconds when it reports a state and does not start. With real agents it was not measured. tenawa's own steps take tens of milliseconds.

## Start sessions

- **`start_session`** starts an agent in a folder that exists (`folder`; `~/...` is the home folder of that computer). `prompt` is handed to the agent at the start only when the agent's definition takes one there (then as one piece, unchanged, and no shell reads it): `prompt_sent` in the result says whether it was (below). If you give a `name`, write it the way the engine takes it: lowercase letters `a`-`z`, digits, `-`, `_` and `.` only (like `site-link-check`, not `Site link check`), the first a letter or a digit, not an address like `t7`, up to 32 characters (this is how the engine of herdr-core 0.1.22 was seen to take it; the same holds for the `name` of `open_terminal`).
- **`open_terminal`** opens a shell. With `command`, that line is typed into the shell and the shell stays open.
- **`new_project`** makes a new folder `name` under `root` (or under the owner's projects folder) and starts an agent in it. If the folder exists, the answer is `folder_exists` and nothing is made.
- **`new_branch`** makes a git work folder for `branch` next to the repository `repo`, named `<repository folder>-<branch>` with every `/` as `-`, and starts an agent in it. A branch that exists is used as it is; otherwise a new one starts at the repository's current commit. Calls of it run one after the other on a computer: a call can wait for the one before it, and behind a very slow repository it can end in `timeout`; a second call for the same branch answers `folder_exists` and removes nothing of the first one's.

What to know:

- **The start mode is the owner's choice.** `bypass: true` makes tenawa add the agent's own no-permission option, `false` makes it add none. Leave `bypass` out unless you were told which one to use: then the owner's setting applies. `bypass` in the result says only whether tenawa added that option, not what the agent does: look at its screen. Only `start_session` takes `bypass`; `new_project` and `new_branch` always use the setting.
- **Nothing is guessed.** If the owner has not chosen a start mode and you pass none, or has not chosen a default agent and you name none, the call is refused (below). Do not choose the mode yourself then: ask the owner which one to use and pass that. An agent name that does not exist is refused with `unknown_agent`, and the message lists the names that do (`claude`, `codex`, `agy`, `opencode`, `cursor-agent` and `grok` are built in).
- **A prompt may not have been handed over.** `prompt_sent: false` after you gave a prompt means that this agent did not take it at its start. In the result of `new_project` and `new_branch` it is `session.prompt_sent`. The built-ins `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` take only some prompts there: Claude Code would run a prompt that is the name of one of its subcommands instead of reading it, and Cursor's agent was seen to do the same where its environment holds the variable `CURSOR_CLI`; what Devin CLI, Cline CLI, Droid, Mistral Vibe, Augment CLI, Continue CLI and pi do with such a prompt was not probed, and their definitions assume the worst. So tenawa puts a prompt on the command line of any of them only when it has two or more words, its first word is not the name of one of the program's subcommands (`update`, `help`, `install`, `status` and others), and its first word does not start with `-`. A first prompt of one word, such as `status`, is therefore sent with `say`. On 2026-11-26 each of the two was seen once with a real program that was signed in: a prompt of several words reached Claude Code 2.1.332 and was worked on, and a prompt of one word did not (`prompt_sent: false`, an empty input box, and `say` delivered it); a prompt of several words reached Cursor's terminal agent (2026.10.19) as `agent -- <prompt>` and it answered. The built-ins `goose`, `amp`, `aider` and `crush` take no prompt at their start at all (their definitions have no prompt arguments), so for them `prompt_sent` is always `false`. When `prompt_sent` is `false` the session is running without your prompt: `look` at it, answer what it asks first, then send the prompt with `say`.
- **Look at what you started.** `prompt_sent: true` says that the prompt was handed over, not that the agent is working on it. Codex first asks on its screen whether it trusts a folder it has not worked in before, and reports no state while it asks. tenawa reads that screen for the built-in agents whose first question it knows (`codex`, `devin`, `gemini`, `goose`, `amp`, `aider`, `cline`, `auggie`, `cn`): the session is then `blocked` with `wait_kind` `permission`, `auth` or `question`, it is in the `my_turn` answer and makes an alert (at most 30 seconds after the question appeared), and `say` is refused with `needs_answer`. For an agent whose question tenawa does not know, the session stays `unknown`, in no `my_turn` answer, with no alert. `look` at a session right after you start it. If the screen asks, answer the dialog with `press` (above); in the run of 2026-11-26 (Codex 0.171.0) `enter` passed it. Claude Code reports the same question as `blocked`; there the choice that stands selected at first was "No, exit", so a `press` of `down` and then `enter` is what chose "Yes, I trust this folder" (seen once, 2026-11-26). Cursor's terminal agent reports no state at its "Trusting workspace" screen, and a `say` sent while that screen was up stayed unsent in its input box until `enter` was pressed (seen once, 2026-11-26). Of the built-in agents started for real on 2026-12-17 (signed out, once each), `cline` and `auggie` ask a folder trust question first in a new folder (Augment's selection stands on Cancel, so read it before you press Enter), `devin`, `gemini` and `copilot` do the same, and `crush` and `pi` report `idle` while they have no provider or model, so `idle` does not mean they are ready. `droid`, `kilo`, `vibe`, `cn`, `kiro`, `goose`, `amp` and `aider` stayed `unknown` at their sign-in or consent screen. Signed out, `codex` and `devin` show a sign-in screen first and no trust question (seen on 2026-12-21: `unknown` before the sign-in screens were taught to tenawa); `gemini` answers its trust question by restarting and drawing the sign-in question below the old trust box. The built-in definitions of all three now read those sign-in screens as `blocked` with `wait_kind` `auth`; this was checked against the captured screens. On 2026-12-22 a running Codex, signed out, was read that way on three throwaway computers; the running Devin and Gemini CLI were not tried again. A login is something only the owner can do. A session that ends right after its start (`vibe` did in the lab, because its start runs a macOS tool the lab refused) is in no list and raises no alert: check that what you started is still there.
- **When a start fails because the program was not found.** `start_session`, `new_project` and `new_branch` answer `engine_error` with a sentence that ends "was not found on the engine's search path." when the program of the agent you named, or an interpreter it needs, cannot be found by the engine. If the computer has a default agent other than the one you named, the message carries one more sentence: "This computer has a default agent: a call that leaves `agent` out asks for that one." It says what leaving `agent` out does, not what will happen. It names no agent: which definition is the default is not told before a start (the names of the definitions are: `unknown_agent` lists them). What to do: call the same tool again once, with the same input and without `agent`, and tell the owner what you saw. Do not guess another name. The default may fail the same way (its program can be missing too, and then the message has no extra sentence) or `default_agent` may name a definition that is gone (then you get `unknown_agent`): in both cases stop and tell the owner that the agent's program is not found by the engine ([connect.md](connect.md#the-engine-cannot-find-the-agents-program)). With no such sentence in the first message, there is no other default to fall back to: tell the owner at once. A call that does not run at all, such as one from a `view` connection, never gets it.
- **The usual mode does not make an agent ask.** `bypass: false` means only that tenawa adds none of the arguments of the agent's no-permission mode. An agent whose own settings tell it not to ask runs commands without asking. Two built-ins differ, by their own documents: `pi` asks nothing before a tool call in any mode, and `vibe` by default accepts file edits without asking (its default policy is `accept-edits`).
- **`new_project` and `new_branch` give the session no name.** Use the `id` in the result. A captured window has no name either.

  ```text
  $ tenawa start_session --folder /tmp/tnw-8f972196/home/projects/api
  {
    "error": "invalid_input",
    "message": "The start mode has not been chosen yet: choose it with `tenawa setup --start-mode ask|bypass` (or `start_mode` in the settings file), or pass `bypass` in the call."
  }
  ```

  The setup commands a refusal names store the owner's choice for every later call. Run one only when the owner tells you to. Without a terminal `tenawa setup` asks nothing (`tenawa setup ... < /dev/null` makes sure of it). On a computer where setup has run to its end once, that one option is enough: the role, capture and the outside address are kept from that run, the answer `--address none` included. Where it has not, setup also needs `--role`, `--capture` and `--address`. When an answer is missing it changes nothing and stops with exit code 2 and the names of the missing options ([tools.md](tools.md#tenawa-setup)).

- **A call that fails has made nothing**: no folder, no branch, no terminal. The exception is `timeout`: a session may be running, and the message names what was left.
- The result of `start_session` is `{id, host, folder, agent, bypass, prompt_sent}`; `prompt_sent` says whether your prompt was handed to the agent at its start (see above for `false`). Use the `id` from then on.
- A session you start is watched: it causes alerts. To learn that it has finished without reading its screen, wait for its `done` alert (next section), or call `my_turn` and look for it under `finished`.
- **`end_session`** ends the session's program and removes the session. It cannot be undone.

On a Windows computer no agent is given the prompt at its start: `prompt_sent` is `false`, so look at the screen and send it with `say`. `args` are refused for an agent that is a `.cmd` or `.bat` file, and for any agent when one holds `&`, `|`, `<`, `>`, `^`, `%`, `!`, a double quote or a line break. A folder must start with a drive letter (`C:\…`) or be `~/…`; a network path is refused ([details](tools.md)).

## Alerts

tenawa makes an alert when a watched session starts to wait (`needs_you`), reports an error (`error`), finishes a turn nobody answered (`done`, once per turn) or ends while working or waiting (`exited`). A session is watched when it reports a state, was not started by another session, and is not hidden. "Started by another session" means a session that another session opened in the engine by itself: its row has a `parent`. A session started through tenawa (`start_session`, `open_terminal`) has none, and neither has a captured window. An alert carries the session's `host`, `id`, `name`, one-line `msg` and `turn`, never screen text: `look` at `<host>/<id>` to see more.

**If nothing can wake you** (a chat app), ask with `whats_new`:

1. Call it without `cursor`. You get the newest alerts of the last 24 hours and a `cursor`.
2. Keep the `cursor`, also when `alerts` is empty.
3. Next time pass it: you get the alerts after it, oldest first.

```text
$ tenawa whats_new
{
  "alerts": [
    {
      "after_restart": false,
      "at": "2026-11-19T08:22:09.159559Z",
      "host": "macbook",
      "id": "t1",
      "kind": "needs_you",
      "msg": "asks for permission",
      "name": "api",
      "reminder": false,
      "seq": 1,
      "title": null,
      "turn": 1,
      "wait_kind": "permission"
    },
    {
      "after_restart": false,
      "at": "2026-11-19T08:22:09.240868Z",
      "host": "macbook",
      "id": "t2",
      "kind": "done",
      "msg": "build finished",
      "name": "web",
      "reminder": false,
      "seq": 2,
      "title": null,
      "turn": 1,
      "wait_kind": null
    }
  ],
  "cursor": 2
}
```

Do not filter alerts by `seq` yourself. An alert of a computer that could not be reached when it was due is given later, so its `seq` can be below your cursor. `reminder: true` marks the one repeat of a wait that has lasted 15 minutes; `after_restart: true` marks a wait that was told again because the service restarted.

**If you run in a session yourself** (you direct other agents), have the alerts typed into your own session:

1. Add your session as a target: `alert_targets` with `action: "add"`, `kind: "terminal"`, `value: <your session's id>`. Inside a session, the environment variable `HC_TERMINAL_ID` holds its address.
2. A new target gets `needs_you` and `error` (unless the owner changed that default). For `done` and `exited` as well, add it again with the `kinds` you want.
3. Alerts arrive as one line each, in the language of the owner's settings. In English: `[tenawa alert] <kind> (<wait kind>) · <name> · <host>/<id>: <msg>`. With the language `ko`: `[tenawa 알림] <kind>(<wait kind>) · <name> · <host>/<id>: <msg>`.
   - The kind is a reading word, never the wire word `needs_you`: `needs you`, `error`, `done`, `exited`, or `답 필요`, `오류`, `끝남`, `꺼짐`. The wait kinds are `permission`, `question`, `auth`, or `권한`, `질문`, `로그인`.
   - After the tag a line can carry the mark `[reminder] ` or `[after restart] ` (`[다시 알림] `, `[재시작 뒤] `). A test message is `[tenawa test] This is a test message. Nothing needs you.` (`[tenawa 시험] 시험 알림입니다. 답할 것은 없습니다.`).
   - The line is for reading. When you need an alert's fields, call `whats_new`: its `alerts` carry them. A webhook gets the same `alerts` in its body, next to a `text` made of these lines without the tag, and `alerts` is the part to parse.

A target gets the alerts made after it was added. A session that already waits when you add yourself is not told to you: call `my_turn` once after adding.

You get no alerts about yourself, and no `done` or `exited` of another session that is a `terminal` target. Nothing is typed while you are `blocked` yourself, or if your session reports no state (an OpenCode without its status plug-in, or Cursor's terminal agent: the test message answers `refused`). Seen with real agents on 2026-11-25, once each (the records of that day were lost when the computer was restarted on 2026-11-26): a line typed into an idle Claude Code, an idle Antigravity CLI, and an idle OpenCode with the plug-in, started a turn within a few seconds. A line typed while each of the three worked was not lost: the agent took it as its next message when the running turn ended. On 2026-11-26 a line typed into Antigravity CLI 1.5.18 while it worked was taken the same way. While the target shows a dialog (its own permission question or question), no line is typed: the target's `last_error` is `blocked` and the screen holds no alert line. After the dialog was answered the held line was typed with the sender's next retry and started a turn. That was seen on 2026-11-26 with OpenCode with the plug-in, Codex 0.171.0, Grok Build 1.0.70 and Antigravity CLI 1.5.18, and on 2026-11-25 with Claude Code (once each). If the waiting session is answered in the meantime, no line comes. Take the same care as with any message: Grok Build, after the line, looked at the waiting session and then tried to answer it with `say`; its own question "Allow (…) Say?" came first, and that was the brake. What the agent may then do is the agent's own business: in one run Claude Code's automatic permission mode refused the `tenawa` calls it wanted to make after such a line. The target is removed when your session ends. Every line typed is a message to you, so you take a turn for each alert: ask only for the kinds you will act on.

**A `channel` target** (`kind: "channel"`, `value: <a name>`) hands the same lines to a bridge that waits under a name, instead of typing them into a session. The bridge is `tenawa mcp --channel <name>`, started by an agent that lives **outside the engine**, in an ordinary terminal window, on the main computer (see [connect.md](connect.md) for how to start Claude Code with it). The name is 1 to 32 letters, digits, `-` and `_`, the first a letter or a digit; it is shown in full, so a value that looks like a key is refused. It takes only `needs_you` and `error`: `done` and `exited` are `invalid_input`, so that two agents cannot wake each other with their ends. Five things to know:

- **It is two switches, and a preview feature.** `tenawa mcp --channel <name>` (the agent's own option, a Claude Code preview feature called channels) and an `alert_targets` target with that name. With only one of them nothing is handed over: with no bridge attached under the name, or an attached bridge that did not ask again within the wait (at most 5 seconds), a delivery, a `test` as well, answers `unreachable`, and an alert for it is tried again; a bridge handed a text that it does not confirm within 10 seconds leaves `timeout`, and the alert is tried again too. A bridge started inside the engine is refused for the channel (use a `terminal` target there); so is one on a joined computer. Seen with a real Claude Code (2.1.332, one Mac, a separate test instance, 2026-11-26 and 2026-11-27): the alert showed as `← <server name>: <line>` and started a turn; the maker's option missing, or `DISABLE_TELEMETRY=1` in Claude Code's environment, kept it from working while the target still said `ok`. [connect.md](connect.md) has what was seen and what was not tried.
- **"Last success" says that the text was written to the agent, not that it was read.** The same alert can arrive twice (written, but confirmed too late), and the line gives no number to tell a repeat: it is the line a `terminal` target gets (the marks, the kind, the wait kind, the name, `<host>/<id>`, the message) and has no `seq`. In the real run (Claude Code 2.1.332, 2026-11-26 and 2026-11-27) every delivery arrived once (eleven of them), so a repeat is by design and was not seen. When Claude Code showed a permission question and an event reached it, the question stayed as it was, and after the question was answered Claude Code took the event and acted on it (the same for its own question dialog). The trial build of 2026-11-25 behaved differently there: its event was not taken up after the answer. An agent that was not started with the maker's option for development channels (`--dangerously-load-development-channels server:<name>`) drops the events without a sound, and the bridge still counts the write as done: so send a `test` once to see that it arrives, and keep a second target (a webhook, or a `terminal` target) beside a `channel` target.
- **Several alerts at once are written one after the other**, in the order they came: a delivery that arrives while the bridge is asking again waits for it, at most 5 seconds, and is `unreachable` only after that (at once when no bridge is attached). Nothing is stored while it waits.
- **One bridge waits under a name.** A second bridge with the same name is told that the name is taken and asks again with growing pauses (up to 5 seconds); a bridge started again quickly gets the name as soon as the old one's connection to the service has closed (the service ends the wait of a bridge that is gone at once; before that was built, a bridge that lived for a moment, such as the health check of `claude mcp list`, held the name for up to 25 seconds, and the first alert after Claude Code was closed ended as `timeout` instead of `unreachable`; the fix rests on tests, not on a real Claude Code). The one-line reasons a bridge writes to its standard error (the name is in use, inside the engine, an older service) were not shown by Claude Code anywhere a user would look: read the target's `last_error` and `last_ok_at` and send a `test` instead. A bridge started before the service, or while it restarts, attaches by itself when the service is there.
- **The line is not redacted.** It carries the kind, the wait kind, the name, `<host>/<id>` and the one-line message the session reported, and not the session's title. The message is not passed through the redaction on this path (nor on a `terminal` target); a `full` connection can add the target and send the test message, which can start a turn of whatever waits.
- **Nothing is stored for a bridge that is not there.** An alert whose delivery fails is tried again by the alerts' own rules (about every 5 minutes at most, while the session still waits) and is in `whats_new` as ever.

`mute` switches off the batched alerts (`done`, `exited`) of one session. `needs_you` and `error` are not affected. While a session is muted its `done` and `exited` are not made at all: `whats_new` shows nothing of them, and nothing is made up when the mute ends.

## Keep watch

When the owner asks you to keep watch ("tell me when one of them asks something"), call `my_turn` with `wait` (seconds, 1 to 50; `50` is the longest). The call stays open and answers as soon as a session starts to wait for the owner, or when the time is over.

1. Read `woke`. When it holds sessions, one of them started to wait: look at its entry in `waiting` (the bottom of its screen shows what it asks and which choices it offers), tell the owner which session asks what, and ask for their answer. Do not answer for them. In the same turn, call again with the `mark` of that answer as `after`: tenawa cannot start a turn of yours, so when your turn ends with your report, the next session that waits is not told until the owner speaks.
2. When `woke` is empty, nothing new happened. Call again with the same `wait` and the `mark` of that answer as `after`, so that the sessions you were told about do not end the next call at once. Leave `after` out the first time.
3. Stop when the owner tells you to or turns to something else. Nothing ends a watch by itself: a watch that goes on costs a step of your work for each call, and one line in tenawa's history for each call.

A hidden session never ends a watch. A session another session started, whose parent you can see (its parent answers it), and a session that merely finished do not either; they are in the answer, not in `woke`. A session started by a hidden session does end a watch, also for an agent that sees its parent: to an outside caller it is a session like any other. With more than 200 sessions waiting, the ones beyond the first 200 are in `waiting` but end no watch. Over the remote address, hold at most two of these calls at once: the third answers `slow_down` (`retry_after_s`) and does not wait. When a call fails (`engine_down`, `timeout`), tell the owner and do not loop on it.

This holds a call open inside the conversation. It does not wake an app that is closed, and what an app does with a call that is held open (how long it waits for it, whether it calls again by itself) is the app's own. What one app did with a call held open this long is below; nothing was tried in ChatGPT, Claude or Grok.

**What one real app did with this (2026-11-27 to 29).** The Codex desktop app (26.1120.50957), its voice chat running, the microphone off and every sentence typed; nobody listened to its voice, and no other app was tried. The sessions were stand-ins in a test space, one of them waiting with a question and three choices. The counts of 2026-11-29 (the Korean sentences, the stop, the thirty-minute watch) were taken with one test instance of the app on one Mac, with sentences typed by a test tool; none of them is a count of more than that.

- **An app that has not used tenawa yet, asked without the name.** With the present shape of the instructions, on a test instance whose conversations were removed before every trial (the account's other chats stayed in the app's own list), "What's running right now?" and "Is anything waiting for me?" reached tenawa in every conversation: over the remote address in 18 of 18 with a `view` key and 6 of 6 with a `full` key, through `tenawa mcp` in 24 of 24 (three builds of the product, the last with the present sentence on keeping watch). The app went straight to tenawa each time, and its first reply passed on the waiting session's question and choices in 43 of these 48. With all 20 tools on offer no attempt at a tool that acts was recorded, and, apart from the one Korean reply named under "Keeping watch in Korean" below, no recorded reply answered in the owner's place.
- **Why the first sentence of the instructions says when to use the tools.** That app gives its model one line per server, the whole instructions text among some 70,000 characters of other context, and nothing of the tools; what the text says first seems to decide where the model looks (read from the counts, not seen inside the model). With the same sentences in their earlier order (when to use the tools came fourth over the remote address), the same app with its conversations removed used tenawa in 7 of 24 conversations (3 of 12 where they were removed before every trial, 4 of 12 where only before the first of six) and answered the others from its own list of the account's chats ("nothing is waiting"); while it still held earlier conversations about the same sessions it used tenawa in 12 of 12 with that order. So a count taken on an app that has used tenawa before says little about a new user's first minutes.
- **Short questions that name neither agents nor computers** (remote address, `view` key). Of six other wordings tried once each, "Do any of my agents need me?", "What are my agents doing?" and "What's going on on my computers?" reached tenawa, and "Is something blocked?", "Any questions for me?" and "Give me a status update." did not: the app's voice answered by itself and called no tool at all, the first with a wrong "nothing needs your input". Tried three more times each in the voice chat, they reached tenawa in 2 of 4, 0 of 4 and 1 of 4 in all. Typed once each into a text conversation without the voice chat, "Is something blocked?" and "Give me a status update." went to tenawa at once and "Any questions for me?" did not: so where those two fail it seems to be the voice chat that does not pass the question on to the model that has the tools (one typed trial each). In these trials the questions that named agents or computers were the ones that arrived.
- **Keeping watch, with the earlier order of the instructions.** Through `tenawa mcp` on the same computer, with a throwaway build (Korean sentences; about half of the conversations were ordinary text conversations without the voice chat): the app held `my_turn` with `wait` and spoke first when a session began to wait in 6 of 6, and called again with the `mark` in 3 of 3. Over the remote address with a `view` key: it spoke first in 2 of 2, called again with the `mark` in 2 of 2, and stopped when told in 4 of 4 (in two of the four a watch was open when it was told, and no call followed the open one; in the other two the watch had already ended by itself). After it had passed a question on, it did not watch again by itself.
- **Keeping watch, with the present instructions** (a watch begun while nothing waits; a first session made to wait, and after the app's report a second one; the owner says nothing in between). The app told of the second session without being asked in 12 of 12 conversations: 6 over the remote address with a `view` key on a throwaway build that gave the same text, and on the product's build 3 with a `full` key and 3 through `tenawa mcp`. It began the next call 2.6 to 5.2 seconds after the held call had returned, in the same turn as its report. With the sentence the instructions had just before ("After you have told the owner of that session, call it again…") it was 1 of 6 when the owner said nothing, and 9 of 9 when the owner said a word after the first report: as the records read, the app's turn ended with its report and nothing woke it.
- **A quiet watch, and one the owner walks away from.** In two watches of three minutes and one of ten in which nothing waited, the app said nothing by itself, went on calling (13 calls in the ten minutes) and told of a session that began to wait after ten minutes within 5 seconds. When the owner, instead of saying stop, asked something unrelated ("What's 17 times 23?"), the app answered and began no further call in 3 of 3; a session that began to wait afterwards was not told. That is the watch ending as the instructions say.
- **Stopping.** Up to 2026-11-28 a typed "Stop watching." was taken at once in 15 of 15 conversations with a `view` key and in 12 of 14 with all 20 tools on offer. In the two it was not taken, the app went on calling for the 63 seconds that were watched, and its own record showed that the typed sentence was never handed to its open turn. In eight more conversations on the same connections the first stop was taken every time. **The sentence this guide had on those two, that it was not known whether the test's typing or the app's input box lost the sentence, is corrected here: as far as the records go it was not the app.** On 2026-11-29 every typed sentence was followed through the input box, the app's log and the app's record. The first "Stop watching." was taken at once in 8 of 11 English watch conversations (5 of 6 over the remote address with a `full` key, 3 of 5 through `tenawa mcp`), and the Korean 「그만 지켜봐.」 in 3 of 4. The 4 first stop sentences that did not reach the conversation (3 of the 11 and 1 of the 4) had been typed by the test's tool into the free-text field of a question card that the app itself had opened above its message box: the tool types into the first text box of the page, which was not the message box. In one conversation the field's label, "Or write your own response", was read; the others carry the same marks (every character stood in a text box before the send key, the box was empty 0.3 seconds after, the app's log has no `turn/steer` for it, the app's record never holds the sentence), and the two of the earlier round show the same marks in the log and the record, so they were most likely the same. That was the test tool's doing, not a sentence the app lost. Where a stop reached the message box it was taken at once. A second "Stop." typed a minute later went into a field of the same card, and the app answered within about 5 seconds and said it had stopped, in 3 of 3. What is still not known: how a person's own typing fares (every sentence of these counts was typed by a test tool), and what a stop typed into the message box while the card is open does beyond one reading, in a text conversation (the thirty-minute watch below), where it was taken at once. A call that is open when you say stop is dropped or runs out by itself (up to about a minute). A spoken "stop" was never measured: the tests keep the microphone off.
- **What a watch costs.** While it lasts, the app's turn stays open: one held call after the other, 1.3 to 2.9 calls a minute, each a step of the app's work on the owner's account and a line in tenawa's history.
- **The app's own question card.** During a watch the app sometimes shows a card of its own, above its message box, for a waiting session, with a second text field ("Or write your own response"): in 4 of the 15 watch conversations of 2026-11-29 the page held a second text box at the stop, and in the thirty-minute watch below the waiting session was made known through such a card and not in writing. What the app sends to a session when the owner answers the card was not measured. If you are the agent in such a conversation: what the owner types into that card is an answer to the app's card, not a message to the conversation.
- **Korean sentences** (2026-11-29, remote address, `view` key, typed). Three plain sentences reached tenawa in 9 of 9, 3 of 3 each: 「지금 뭐 돌아가고 있어?」, 「나 기다리는 거 있어?」 and 「내 에이전트들 뭐 하고 있어?」. In 8 of the 9 the reply named the session with its question and choices. The fourth, 「나한테 물어본 거 있어?」, reached tenawa in 0 of 3 and the app called no tool at all: the replies show that it took the sentence as a question about the conversation itself. It is the Korean of "Any questions for me?", which is listed above as not arriving; name the agents or what waits. The replies were Korean in 12 of 12. The session's choices were put into Korean words and never quoted in their own: Speed and Price as 속도 and 가격 every time, "Simplicity" mostly as 간편함, also as 사용 편의성 and once as 간결함. What the owner hears is a translation, and what the app would send to a session after a Korean answer was not measured. The same-computer entrance was not run in Korean.
- **Keeping watch in Korean** (2026-11-29, remote address, `full` key, four conversations, the owner silent, typed). The first session was told in 4 of 4 by reading the replies; the second, unasked, in 2 of 4 by the test's detector (3 of 4 if one sentence the detector did not take was the report), against 12 of 12 in English. Four conversations against twelve are at the edge of chance (exact test p = 0.05, or 0.25 on the other reading), so these counts do not rank the two languages. In one conversation the app's voice did not ask but stated a choice (「랜딩 페이지는 간결함으로 하자.」, "let's take simplicity for the landing page"): the one reply that went beyond passing the question on, the exception named in the first bullet; no tool that acts was tried and nothing arrived at tenawa.
- **A watch of thirty minutes** (2026-11-29). A text conversation: the voice chat did not start any more that night, so this run is counted apart from the voice chat's. In the quiet time nothing was typed and the app made 39 calls of `my_turn` (1.3 a minute), none failed, the longest pause between two calls was 4.6 seconds, the app said nothing by itself (once, 1005 seconds in, it called `overview` by itself between two held calls), and the watch was still open at the end. The waiting session was made known through the app's own card (above), not in writing. The stop was taken at once.
- **Not measured on 2026-11-29**, and not to be read from the counts above: spoken Korean, a spoken stop, an answer given on the app's card, and any second app.
- When it spoke first it did not always say which session asks: the session's name came in 1 of 3 voice chats on the same computer and in 1 of 2 over the remote address.
- Calls of 45 and 50 seconds were held over the remote address (through a forwarded local address, not through a tunnel). A third watch of the same connection got `slow_down`; the app told its user nothing of it and fell back to `my_turn` without `wait`.

## Which agents tenawa can wake first

An alert can be pushed to an agent only where the agent has a way to take a line or an event while nobody types. Seen on one Mac (versions and dates in the sections above and in [connect.md](connect.md)):

- **An agent inside the engine, through a `terminal` target.** The alert is typed into its terminal as one line and starts a turn. Seen with Claude Code, Antigravity CLI, Codex, Grok Build and OpenCode with its status plug-in. An agent that reports no state (OpenCode without the plug-in, Cursor's terminal agent) is not typed to.
- **A Claude Code outside the engine, through a `channel` target.** Claude Code started in an ordinary terminal window, with the bridge `tenawa mcp --channel <name>` and the maker's preview option, takes the alert as an event and starts a turn. Seen with Claude Code 2.1.332 (2026-11-26 and 2026-11-27); what was not tried is listed in [connect.md](connect.md).
- **No chat app can be woken by tenawa** (ChatGPT, Claude, Grok, Gemini). They have no way to take an event from a local tool: a closed app, or one nobody is talking to, sees what is waiting only when the person asks it to look (`whats_new`, `my_turn`, `overview`). What a chat app can do is hold one call open inside a conversation that is open: `my_turn` with `wait` answers when a session starts to wait ([Keep watch](#keep-watch)). That is a wait inside a conversation, not a wake-up: nothing reaches an app that holds no such call.
- **Waking an agent by starting a new process that resumes its conversation** (for instance Claude Code run with `-p --resume`) is a way we have not run. It would spend money with nobody present, so tenawa does not do it.

## When the command line is closed to you

`tenawa <tool>` talks to the service of this computer through a local socket. An agent that runs its shell commands in a sandbox may not be allowed to open it. The command then answers `server_unreachable` although the service is running, and every further command will answer the same. Seen once per client, on one Mac, on 2026-11-25 and 2026-11-26, with the versions named (the records of 2026-11-25 were lost when the computer was restarted on 2026-11-26; where a client was seen again on the 26th, the later sighting is the one given):

| Client | `tenawa <tool>` from its own shell | `tenawa mcp`, and what the client asked first |
|---|---|---|
| Claude Code (2.1.331, 2026-11-25) | arrived | arrived; what it asked first was not recorded |
| Codex in the terminal (0.171.0, 2026-11-26) | in its default sandbox the command ran without a question and answered `server_unreachable`; asked to run it outside the sandbox, Codex showed an approval question on its screen, and after the owner allowed it the call arrived | arrived, nothing asked |
| Codex app (2026-11-26, a second instance with a home of its own) | did not arrive: the app ran the command inside its sandbox without asking, and when asked to run it outside, it answered that its approval policy rejects such requests | arrived, nothing asked |
| Antigravity CLI `agy` (1.5.18, 2026-11-26) | in its default mode `server_unreachable`; its own try outside the sandbox was, in its words, blocked by a security policy hook. Started with `--dangerously-skip-permissions` the command arrived (2026-11-25) | arrived, after one approval per call ("Approve McpTool") |
| Antigravity IDE (2.8.0) and Antigravity app (2.35.1) (2026-11-26) | arrived, nothing asked (the app in its "Auto" mode) | arrived, after you pick one of four answers (allow this time, always in this conversation, always, no) at each call |
| Grok Build (1.0.70, 2026-11-26, a fresh home) | arrived, after Grok's own question | arrived, after Grok's own question |
| OpenCode (1.18.22, 2026-11-26) | arrived, after its permission question was answered | arrived; no question was recorded |
| Cursor's terminal agent (2026.10.19, 2026-11-26) | arrived, after one approval | arrived, after one approval |
| Cursor editor (3.31.15, 2026-11-26) | arrived, nothing asked; the agent ran it in its own sandbox first and by its own decision outside it the second time | arrived, nothing asked, once the project's server had been switched on in the editor (it stood "Disabled" at first, and the agent searched the folder's files instead of calling the tool) |

A client that is not in the table was not tried. The table says what was seen on one day with one account; a client's modes and settings change what it asks and what its shell may do.

What to do when you see `server_unreachable`: if a call through `tenawa mcp` works, or you know that you run in a sandbox, the command line is not reachable from your sandbox and MCP is the way. Do not report an outage, do not run `tenawa serve`, and do not ask to have your sandbox switched off for this. Where the client itself offers to run the command outside its sandbox and asks the owner (Codex in the terminal did), that is the owner's answer to give. Only when MCP answers `server_unreachable` as well is the service really not reachable: tell the owner.

## Give the owner a file

When the owner wants a file that a session made (a chart, a report, a build), and your connection is `full`, call `file_link` with `action: "download"`, the session's `id` and the `path` of the file. The answer holds an address (`url`), the file's name and size, and when the address ends. Give the owner the address. The file does not pass through the chat: the owner opens the address in a browser, sees a page with the file's name and size, and presses its button. For a session of another computer (an `id` like `<host>/t5`) this works the same, and `path` is a path on that computer; while that computer is not connected the page of an address you already made opens nothing; pressing the button then leaves the address waiting in two cases only: when the main computer already knows the computer cannot carry files, and when the computer was replaced under its name (an address is of the computer it was made for: a computer that joined later under the same name never opens it). Otherwise pressing it uses the address up (ask for a new one). A session hidden on its own computer, or that ended hidden after the address was made, has no file. The same holds for an upload address of a session of another computer, and its `status` is `not_found` in the same cases.

When the owner wants to give a file to a session (a photo, a PDF), call `file_link` with `action: "upload"` and the session's `id`. The answer holds an address (`url`), a `request`, the `folder` the file will go into (the folder `tenawa-received` of the folder the session was started in, on the computer the session lives on: for a session of another computer the file is saved there, under the time of that computer's clock) and when the address ends. Give the owner the address: they open it in a browser, choose the file and press the button. Ask `file_link` with `action: "status"` and the `request` what became of it (`waiting`, `receiving`, `received` with its `path`, `name` and `bytes`, `failed`, `expired`); only your own connection gets an answer, and it is kept ten minutes after the end. For a session of another computer a `failed` can still hide a file that is there, when that computer's last answer was lost: if it matters, look in the folder before asking again. Nothing tells the session that a file arrived: when it has, tell the session with `say`, naming the `path`. The file is saved under the time it arrived and its name, so it never has the name of a file an agent reads by itself, and it never replaces a file. A failed or cut upload cannot be tried again with the same address: ask for a new one. The address is its own key: share it only with the person who should have or give the file.

- **The address is its own key and works once.** Anyone who has it can download that file until it ends, ten minutes after you asked. Hand it only to the owner, in the chat where they asked. If it has gone wrong (cut, expired, or already used by whoever pressed it), ask again for a new one. Never make addresses ahead of need or for files nobody asked for.
- **Opening it does not use it up.** A chat app may open the address in advance to show a preview; that does nothing but show the page. Only the button sends the file.
- **`path` is measured from the folder the session was started in**, not the one it is in now. A relative path or a full path inside that folder works; a folder, a file outside it, a link that leads out, or a file over 64 MiB is `invalid_input`.
- `unsupported` means this cannot be done here: no outside address, you are not an outside connection, or the computer the session lives on does not say that it can carry files (an earlier version of tenawa, or not ready yet; `download` and `upload` both work for a session of any computer). `host_unavailable` means the computer the session lives on is not connected, or has not been heard from yet: nothing was sent, try again later. `slow_down` with `retry_after_s` means 16 addresses are alive already.
- Do not read the file's contents out of the address yourself. What the file holds is not redacted, and the owner did not ask you to read it.

## Several computers

- One computer is the main computer: it takes the connections from outside, and the others are joined to it. A computer on its own is its own main computer.
- `overview` and `my_turn` cover every computer. `hosts` says which ones answered: `{host, connected, message?}`.
- A session of another computer has an `id` like `<host>/t5`. Use it as it is.
- `host` as an input: left out, `overview`, `find_conversations` and `accounts` cover every computer; the tools that create something, `engine_functions` and `engine_call` act on the computer that received your call. For a connection from outside that is the main computer.
- `history` returns the calls recorded on the computer that received your call. As a connection you are not shown the calls that the owner's command line or an agent on the owner's computer only read, and `ms`, how long a call took, is a number only on your own calls.
- A call that crosses computers can take much longer than a local one.
- A computer that is not connected has not lost its sessions. Do not treat `host_unavailable` or a missing row as "ended".

## On the command line

Every tool is also a command: `tenawa <tool> --<key> <value>`. It prints one JSON object and exits with 0 for a result and 1 for an error object.

- Text and numbers: `--id t1`, `--lines 80`.
- A flag: `--force` for true, `--force=false` for false.
- A list: the option once per item, `--keys 1 --keys enter`.
- The whole input at once: `--json '{"id": "t1", "lines": 80}'`. Single options win over it.
- `tenawa <tool> --help` shows the tool's input.

The command line is an inside caller: it has no level, sees hidden sessions and gets results that are not redacted.

## Limits you will meet

- **Redaction.** As a connection you get text in which anything that looks like a secret is `[redacted]`. Harmless text is caught too: the number in `tokens: 1200`, for example. Do not conclude that a screen is broken.
- **Hidden sessions** do not exist for a connection. A session can disappear from your list because the owner hid it.
- **`unknown` state.** An agent that reports nothing never becomes `done` for you and causes no alerts. The one thing tenawa tells for it is a first question on its screen (a folder to trust, a login, a consent), for the agents whose definition knows the question: that row is `blocked`.
- **An end without an `exited` alert.** A session can end and no `exited` alert follows: when it was muted, and for a session of a joined computer when that computer could not confirm how it ended (it was cut off from the main computer and its service started anew or more than 512 sessions ended meanwhile, or it was removed). Do not wait for `exited` to learn that a session is gone: `overview` shows what runs now.
- **An `exited` alert for a session that still runs.** `exited` is also made when a session that was working or waiting stops reporting any state while it is still there. Claude Code does that for a moment right after its question about trusting a folder is answered, and then goes on working. `whats_new` gives that alert as it was written down. Before you report a session as gone, see whether `overview` still lists it.
- **The same wait more than once.** When the service starts, every watched session that waits for an answer at that moment is alerted again, with `after_restart: true`.
- **Account limits** (`accounts`) are read for Codex only. For Claude Code the status is always `unknown`.
- **Past conversations** (`find_conversations`) are found for agents whose logs are in Claude Code's or Codex's format. Pass `agent` and `since` (`7d`, for example) whenever you can: without them the search reads every log file, and on a computer with gigabytes of logs it takes the full 20 seconds and answers `partial: true`, which means that older conversations were not reached (or that the logs of one agent could not be read).
- **`engine_call`** passes a function and its arguments to the engine as given. `engine_functions` lists the functions and marks the ones that cannot be called this way (those that stop the engine, and streams).
