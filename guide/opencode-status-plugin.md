# OpenCode: a plug-in that reports its state

OpenCode does not tell the terminal what it is doing. tenawa starts it, recognizes it, passes it the prompt and can type into it, but the session's state stays `unknown`: it is not in `my_turn`, it makes no alerts, and it cannot be a `terminal` alert target (the test message answers `refused`).

A small plug-in on your side closes that gap. It listens to OpenCode's own events and writes the status report the engine understands (OSC 7501, one short escape sequence per change) to the terminal. tenawa does not install it and never writes into OpenCode's folders: you put the file there, and you take it away.

## What was seen

On one Mac, 2026-11-25, OpenCode 1.18.22, engine 0.1.22, in a separate test instance:

| | without the plug-in | with the plug-in |
|---|---|---|
| start with the built-in definition `opencode`, prompt delivered | yes | yes |
| `say` types a line and OpenCode starts a turn | yes | yes |
| state while it works | `unknown` | `working` |
| state when the turn ends | `unknown` | `done` |
| state at a permission question | `unknown` | `blocked`, `wait_kind: permission` |
| `press` with Enter on "Allow once" | not tried | yes, then `working`, then `done` |
| an alert typed into it as a `terminal` target starts a turn | no: `refused` | yes, 3 seconds after the alert |

Not seen: a question OpenCode asks with its question tool (the plug-in reports it as `blocked`, `question`), an error (reported as `error`), a session with sub-agents, OpenCode on Linux, any other version. The screen was not disturbed by the reports in these runs.

## Install

Save the text below as `~/.config/opencode/plugins/tenawa-status.js` (OpenCode loads every file in that folder when it starts) and start OpenCode again. To remove it, delete the file.

```js
// tenawa-status: tells the terminal what OpenCode is doing (OSC 7501), so that
// a terminal engine that understands it (herdr-core, which tenawa uses) shows
// working / blocked / done / error for an OpenCode session.
// It writes one short escape sequence to the terminal per change, nothing else.
import { openSync, writeSync } from "node:fs"

export const TenawaStatus = async () => {
  let tty = null
  try { tty = openSync("/dev/tty", "w") } catch { return {} }
  let last = ""
  let waiting = 0
  const report = (body) => {
    if (body === last) return
    last = body
    try { writeSync(tty, `\x1b]7501;${body}\x1b\\`) } catch {}
  }
  return {
    event: async ({ event }) => {
      const type = event?.type
      const status = event?.properties?.status?.type
      if (type === "permission.asked" || type === "permission.updated") { waiting += 1; report("state=blocked:kind=permission") }
      else if (type === "question.asked") { waiting += 1; report("state=blocked:kind=question") }
      else if (type === "permission.replied" || type === "question.replied" || type === "question.rejected") { waiting = Math.max(0, waiting - 1); if (waiting === 0) report("state=working") }
      else if (type === "session.error") { waiting = 0; report("state=error") }
      else if (type === "session.status" && (status === "busy" || status === "retry")) { if (waiting === 0) report("state=working") }
      else if (type === "session.idle" || (type === "session.status" && status === "idle")) { waiting = 0; if (last !== "state=error" && last !== "") report("state=done") }
    },
  }
}
```

## Limits

- The plug-in follows OpenCode's plug-in events (`session.status`, `session.idle`, `session.error`, `permission.asked`, `permission.replied`, `question.asked`). If a later OpenCode renames them, the state goes back to `unknown`; nothing else breaks.
- It reports for the whole OpenCode process, not per conversation: with several conversations in one OpenCode, the last event wins.
- It counts waits: every `permission.asked` or `permission.updated` event adds one, every `permission.replied` takes one away. In the one run seen, one question made one event. If a version of OpenCode sends both events for one question, the count stays above zero after the answer and the session stays `blocked` until the turn ends (`session.idle` sets the count back). Look at the screen when a session stays `blocked` after you answered it.
- A terminal that does not understand the report ignores it.
- `opencode --pure` starts OpenCode without plug-ins, and so without the state.
