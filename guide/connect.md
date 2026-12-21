# Connecting to tenawa

How to let a chat app, an agent, an automation or another computer use tenawa. Each section stands alone: do only the one you need.

한국어: [connect.ko.md](connect.ko.md)

| To connect | Section | Outside address needed |
|---|---|---|
| ChatGPT, Grok or Claude | [Connect ChatGPT, Grok or Claude](#connect-chatgpt-grok-or-claude) | yes |
| Gemini on the web (the last try: connected and one call arrived; calls were unsteady before) | [Connect Gemini on the web](#connect-gemini-on-the-web) | yes |
| An agent on the same computer (Claude Code, Codex, Antigravity CLI, OpenCode, Cursor's terminal agent, Grok Build; the desktop apps of Codex, Antigravity and Cursor) | [Connect an agent on the same computer](#connect-an-agent-on-the-same-computer) | no |
| A script that cannot open a login page | [A key for an automation](#a-key-for-an-automation) | only from another computer |
| Something that should hear when a session needs you | [Alert targets](#alert-targets) | no |
| A second computer | [Join a second computer](#join-a-second-computer) | yes |
| A start of an agent fails because the engine cannot find its program | [The engine cannot find the agent's program](#the-engine-cannot-find-the-agents-program) | no |

The sample output on this page comes from test runs in isolated spaces: `Chat App` is a stand-in app, and `https://tenawa.test` and `https://tenawa.example` are the tests' outside addresses.

## Before you start

- **The main computer.** One computer takes the connections from outside: the main computer. If you have one computer, that is it. Approving requests, issuing keys and managing connections work only there.
- **The service runs.** The service is the tenawa program that runs in the background of each computer. `tenawa setup` registers it to start when you log in. `tenawa status` on the main computer shows it as `running`. If it shows `not running`, the same line says what to do: `tenawa setup` registers the service to start by itself, and `tenawa serve` runs it now, in a terminal you leave open.
- **Levels.** Every connection from outside gets one of two levels, and you choose it; there is no default. `view` reads: lists, screens, alerts, history, past conversations, account limits. `full` does everything, and that includes running any command on your computers. Read [security.md](security.md) before you give `full`.
- **The outside address** (for chat apps and for joining). An `https://` address that reaches the main computer from outside. tenawa itself listens only on its own computer (`127.0.0.1`, port 8362), so a tunnel in front of it provides the address and passes requests on to `http://127.0.0.1:8362`. `tenawa status` shows the address as `Outside address`. If it says `none`, get one first (next section).

## Get an outside address

Do this on the main computer. tenawa installs neither tunnel program and logs in to neither: that is yours to do first.

What has been tried for real, once and on one Mac (2026-11-20), is the Tailscale row: `tenawa setup --address tailscale` turned the Funnel on and the address answered, `tenawa setup --address none` turned it off again and the address stopped answering, and through a Tailscale Funnel address Claude and ChatGPT connected with the level `view`. On 2026-11-21 an address was made by hand on a second Mac, whose Tailscale already served other services: first on port 8443, which Claude and ChatGPT did not accept, then under a path on port 443, which Claude, ChatGPT and Grok Bot all did (see the first point of the list below, and [the path](#an-address-under-a-path-when-something-else-already-uses-port-443)). The Cloudflare row, a named tunnel on a domain of your own, has not been tried for real: it is tested with a stand-in for `cloudflared`.

| You have | Run | What tenawa does |
|---|---|---|
| Tailscale, installed and logged in, with Funnel enabled for your account | `tenawa setup --address tailscale` | Turns on Tailscale Funnel for port 8362 (`tailscale funnel --bg 8362`) and takes the address Tailscale reports. |
| `cloudflared`, logged in with `cloudflared tunnel login`, and a host name in a zone of your Cloudflare account (a zone is a domain you have added there) | `tenawa setup --address cloudflare --cloudflare-hostname <name>` | Makes a tunnel named `tenawa` in your account, routes the host name to it, and registers the tunnel to start when you log in. The address is `https://<name>`. |
| One of the two, and no preference | `tenawa setup --address auto` | An address you wrote by hand stays. Otherwise Tailscale if `tailscale` is installed, otherwise Cloudflare if `cloudflared` is. For Cloudflare add `--cloudflare-hostname <name>`, unless the settings hold a Cloudflare address that an earlier setup made: its host name is taken then. Without a host name setup asks for the name, and without a terminal it stops before it changes anything. With neither program installed, setup makes no address, says how to get one and ends without an error. |
| A tunnel of your own: anything that gives you an `https://` address and passes its requests on to `http://127.0.0.1:8362` | `tenawa address set https://<its address>` | Writes the address down. It never touches your tunnel. |

Funnel is the part of Tailscale that gives a computer a public `https://` address. How to allow it for your account is in Tailscale's own documentation. The Cloudflare row needs a domain of yours that is already in Cloudflare. Without one, use Tailscale or a tunnel of your own.

Four things to know about the address before you give it to an app:

- **Claude refused an address on port 8443 and ChatGPT failed with it; use port 443.** An address with no port in it is on 443, and a path after the host is fine (`https://<host>/tenawa` worked in all three apps on 2026-11-21). On 2026-11-21 an address ending in `:8443` answered correctly from another computer (both description documents 200, a request without a key 401), and still Claude said twice, in the Korean interface, 「이 주소에 연결할 수 없습니다」 and 「이 URL에서 서버가 응답하지 않았습니다」, and ChatGPT said once 「OAuth 설정을 찾지 못했습니다. 서버 URL을 확인하거나 설정을 직접 입력하세요.」. Claude's help page, which was read that day (`https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp`), says that a server must be reachable on the standard HTTPS port (443) and that Claude cannot connect to a URL that names another port; that is the page's word, not a cause measured on Claude's side. Whether ChatGPT's sentence came from the port was not measured: its second try differed in the path as well. If your tunnel gives you a port other than 443, see the table at the end of this part.
- **A Cloudflare quick tunnel does not carry Claude.** A quick tunnel is the one `cloudflared tunnel --url …` gives you without an account, with an address under `trycloudflare.com`. Cloudflare answers the requests of Claude's MCP client, which name themselves `Claude-User`, with `403 Your request was blocked.` before they reach your computer. Another program of Anthropic's does the login, and that one gets through. So you see tenawa's page, you approve the number, and then Claude tells you that the server refused it. In the Korean interface the notice reads 「tenawa 서버에 로그인하셨지만 이후 서버가 Claude의 요청을 거부했습니다. 해당 서버의 계정에서 Claude의 액세스를 허용하지 않거나 방화벽이 Claude를 차단하고 있을 수 있습니다.」 (you logged in to the server tenawa, but the server then refused Claude's requests; the account there may not allow Claude, or a firewall may be blocking Claude). tenawa gets none of those requests and has nothing about them in its log. This was run on 2026-11-20: the same tenawa and the same Claude account connected as soon as the address was a Tailscale Funnel.
- **With a Cloudflare address of your own, the zone has to let `Claude-User` through.** This was not run. It is what Cloudflare's own pages say: a tunnel's host name inherits the settings of its zone, Cloudflare counts `Claude-User` among the AI assistant bots, and a zone can block those (under Security > Settings, "AI Crawler and Agent access policies", formerly "Block AI bots"; Bot Fight Mode also acts there). Where the zone blocks them, expect the failure described above.
- **A public address is found at once.** While the Funnel address of that day was open, the first request from a stranger arrived three seconds after the first request through it, and about 65 came in the 75 minutes it was open: scanners, and programs that name themselves as browsers, asking for paths such as `/.env` and `/.git/config`. tenawa answered every one with 401 at the address itself and 404 everywhere else. Expect the same whichever tunnel makes your address. What the address offers without a token is in [security.md](security.md#how-a-connection-comes-to-exist).

1. **You, on the main computer:** run the command of your row. The command names the address itself, and `tenawa setup` keeps the role and the capture answer you gave before. So here it asks only for the start mode, and Enter keeps what is there. The language is not asked: it comes from `--language`, else from the settings, else from the locale setup was started in ([tools.md](tools.md#the-language-of-setup)). To run it without a terminal, see [tools.md](tools.md#tenawa-setup).
2. **You:** read the line `Outside address` in what the command prints. With Tailscale, look in the list setup prints at its end for the line that starts with `- Outside address:` and the `undo:` line under it (`macbook.tailnet.example` is the stand-in's address):

   ```text
   - Outside address: https://macbook.tailnet.example (Tailscale Funnel turned on, forwarding to http://127.0.0.1:8362). This is the address to give a chat app as its MCP server address.
       undo: tenawa setup --address none
   ```

   With a tunnel of your own:

   ```text
   $ tenawa address set https://tenawa.example
   Outside address: https://tenawa.example (written by hand). Your tunnel has to forward to http://127.0.0.1:8362. Undo: tenawa setup --address none
   ```

3. **You:** check with `tenawa status` that `Outside address` shows it.

If the `Outside address` line of the list setup prints says `FAILED`, no address was made, and the line says why: the tunnel program you named is not installed, Tailscale is stopped, Funnel did not come on within 60 seconds, something else is served on Tailscale's port 443 (tenawa does not replace it; the line then shows the Tailscale lines that are missing, or says why it shows none, see [An address under a path](#an-address-under-a-path-when-something-else-already-uses-port-443)), or `cloudflared` is not logged in. Fix the cause and run the command again. With `--address auto` and neither tunnel program installed, the line says `none was made` without `FAILED` and lists the ways to get an address.

What a failed run leaves of an address you had before depends on what that address was:

- An address of the same kind as the one you asked for stays as it was. So does an address you wrote by hand, and a tunnel that was forwarding before setup.
- When the tunnel program you named is not installed, nothing is changed at all.
- When you change from one kind of tunnel that setup turned on to the other (from Tailscale to Cloudflare, or back), setup turns the old tunnel off and takes its address out of the settings before it makes the new one. If the new one then cannot be made, there is no outside address until the command succeeds. The line says `FAILED`, and it also says that the old tunnel is off. Running the command again repairs it.
- When the old tunnel cannot be turned off, nothing is changed: the old address stays, and the line gives the command that turns the tunnel off by hand.

To turn the outside address off again: `tenawa setup --address none`. It takes the address out of the settings and turns off the tunnel that setup turned on. Setup remembers the answer and does not ask for an address again. If the tunnel cannot be turned off (Tailscale cannot be reached, for example), the line says `FAILED`, nothing is changed, and the line gives the command that turns the tunnel off by hand; run `tenawa setup --address none` again afterwards. A Tailscale funnel that was already forwarding to tenawa before setup, and a tunnel of your own, are yours: tenawa leaves them running, and they keep passing requests on until you turn them off yourself. For Cloudflare, tenawa stops running the tunnel; the tunnel `tenawa` and its DNS record stay in your Cloudflare account until you delete them there.

### Tailscale is installed as a Mac app

On a Mac, installing the Tailscale app does not put the `tailscale` command on `PATH` by itself, and tenawa finds programs through `PATH` only. So `tenawa setup --address tailscale` can say that `tailscale` was not found on PATH although the app is installed and logged in. There are two ways to get the command. Tailscale's own page on its command line (https://tailscale.com/kb/1080/cli, read 2026-12-16) says:

- With the Standalone variant of the app, the app's settings have a section "CLI integration" that installs the command as `/usr/local/bin/tailscale`.
- With the App Store variant the command is bundled inside the app and is run as `/Applications/Tailscale.app/Contents/MacOS/Tailscale <command>`; the program tells whether it is run as the app or as the command from environment variables, and for a script the page names `TAILSCALE_BE_CLI=1`. To have a `tailscale` on `PATH`, save these two lines as an executable file named `tailscale` in a folder that is on `PATH`, for example `~/.local/bin`:

```sh
#!/bin/sh
TAILSCALE_BE_CLI=1 exec /Applications/Tailscale.app/Contents/MacOS/Tailscale "$@"
```

Run once, on 2026-12-16, on one Mac whose Tailscale app has no App Store receipt folder (so most likely the Standalone variant), with no `tailscale` on `PATH` and no `/usr/local/bin/tailscale`: a file `~/.local/bin/tailscale` made of those two lines (mode 755) made `tailscale version` answer, and `tenawa setup --address tailscale` then ended with exit code 0 and the Funnel on; `tenawa uninstall` turned the Funnel off again through the same file. [NEEDS CONFIRMATION: the Standalone app's "CLI integration" button and the App Store variant were not run: what is said about them comes from Tailscale's page only.] tenawa does not look inside `/Applications` or run the program in the app by itself, and its sentence on this says only "if the Tailscale app is installed on this Mac": it does not know that it is.

### An address under a path, when something else already uses port 443

Tried once by hand, on 2026-11-21, on one Mac whose Tailscale already served nine paths of other services on port 443. With Tailscale's own command-line program, three Funnel lines were added one at a time, each forwarding to tenawa's local port with its own path repeated in the target (`funnel --bg --set-path <path> http://127.0.0.1:8362<path>`), for these three paths: `/tenawa`, `/.well-known/oauth-protected-resource/tenawa` and `/.well-known/oauth-authorization-server/tenawa`. The last two are where the apps look for tenawa's login description. After each line the list of what Tailscale serves was compared with the list before: the other services' lines had not changed and exactly one line had been added. The other services' own lines were written with the path repeated in the target too, so the new ones were written the same way. Through the address `https://<your host>/tenawa`, tenawa answered the two description documents with 200 (every address in them under `/tenawa`) and a request without a key with 401. Those commands were run by hand, once, on that one Mac. Setup itself has never run them, and has not been tried against a real Tailscale that serves other things on 443; what follows about setup is tested with a stand-in for Tailscale.

Setup does not add these lines for you. Tailscale turns Funnel on for a host and a port, not for a path, so a line added to a port 443 that you use inside your tailnet only would open everything on that port to the internet. What setup does:

1. **You:** run `tenawa setup --address tailscale` (or let `--address auto` choose it). When something else is served on 443, this step ends as failed, as before. If 443 of your host is already open to the internet (Funnel is on for it, it is served as HTTPS, and it is one host name), the line now also shows the commands for the Tailscale lines that are missing, filled in with this computer's port. Setup does not run them.
2. **You** run the lines it shows, or tell your agent to run them. They are yours to run or to order: setup only prints them.
3. **You:** run `tenawa setup` again. It finds the three lines, writes the address `https://<your host>/tenawa`, and turns nothing on. It no longer takes `tenawa address set` to write it down.

Setup takes the three lines as one unit, and only when each forwards to tenawa's port with its own path at the end of the target (`http://127.0.0.1:<port><path>`, or with `localhost`): all three have to be there. One or two of them are no address: setup writes none, and shows only the lines that are missing. The address always comes from the `/tenawa` line, never from the other two. A single `/tenawa` line whose target is just `http://127.0.0.1:<port>` is used as it always was, and so is a mixed set (that line decides).

If 443 is not open to the internet (Funnel is off for it: you use it inside your tailnet only), or is not served as HTTPS, or serves more than one host name, or one of the three paths already serves something else, setup shows no commands and says why. Whether that port should be open to the internet is for you to decide; setup does not make that decision.

These lines are yours. Setup does not record them as its own and never turns them off: `tenawa setup --address none` and `tenawa uninstall` take the address out of the settings and leave the three lines running, and say how to turn each of them off yourself (for each path, `tailscale funnel --https=443 --set-path=<path> off`). A line on another port that was made for a try (port 8443 that day) is turned off the same way.

## Connect ChatGPT, Grok or Claude

Tried with the real Claude and the real ChatGPT, on the web, once each (2026-11-20, through a Tailscale Funnel address, with the level `view`): each app found tenawa's login, registered itself, showed the page with the confirmation number, and after the approval got the 9 tools and called `overview` from a chat. Later the same day both were tried again with the level `full`, on the same Mac and through the same kind of address: each was connected, and from a chat each started a test session, sent text and keys to it, read its screen and ended it. All of that went to the sessions started for the test. ChatGPT also read the screens of four other sessions by itself when it was asked what had happened lately; it sent them nothing. The program was the one installed that day, which does not yet have the changed wording of `bypass` or the tool hints (see [the tool hints](tools.md#tools)). On 2026-11-21 all three were connected with the level `full`, with a build that sends the tool hints, through an address on port 443 under a path, to a main computer with a second computer joined to it: Claude and ChatGPT on the web, and Grok Bot, a desktop app. Each started a test session on the main computer, sent text and keys to it, read its screen and ended it, and tenawa's own history shows that every start, text, key and end went to the sessions started for the test. What each app asked before its calls is under [What each app asked](#what-each-app-asked). A little over an hour later (65 to 68 minutes after each approval; tenawa's access token lasts 3600 seconds) each app was asked one more question: the calls were answered ok (Claude 2, ChatGPT 3, Grok Bot 6), with no new login and no error message, and Claude asked before its calls as before while the other two did not. By the rule that a token older than 3600 seconds is answered 401 (a login's access token works for one hour, see [security.md](security.md#how-a-connection-comes-to-exist)), by that rule each app renewed its token; the service log writes no line for a renewal, so the renewal itself was not seen. This was seen once per app, on one day. Not tried: the mobile apps, Grok on the web, a Cloudflare tunnel on a domain of your own, and a login kept for longer than that (a day, or the 30 days of the refresh lifetime). tenawa's side of the steps below is also tested with a stand-in app. The way through each app's menus is under [The way through each app's menus](#the-way-through-each-apps-menus).

Tried once more with the real Claude on the web, on 2026-12-16, on a third Mac, through a Tailscale Funnel that `tenawa setup --address tailscale` had turned on (the program of that day, commit 389a211): Claude added the address alone as a custom connector, registered itself and showed the page with the confirmation number. After `tenawa approve <number> --level view` a chat called `look` on a test session by name, and the app offered 9 tools and no `say`. After `tenawa connections level <id> full` the app went on offering the 9 tools, in the same chat and in new chats, until the connector's menu item 「도구 목록 새로 고침」 (the label of the Korean interface; the English one was not seen) was used and a moment had passed; then `say` typed `echo $((6*7))` into the test session and `look` showed `42`. Afterwards the connection was revoked, `tenawa uninstall` turned the Funnel off and the address stopped answering. Not run there: ChatGPT, Grok, the mobile apps, a real agent, a Cloudflare tunnel.

Tried on 2026-12-17, one run per app, on a Mac that the owner pointed at (the program of commit edb15bc), through a Tailscale Funnel that `tenawa setup --address tailscale` had turned on, in the Korean interface of each app:

- **ChatGPT on the web**, in an account whose page named the plan Plus. It added a custom MCP server (the address alone, OAuth already chosen) with no developer mode asked, and was logged in; at `view` it listed 9 tools and `look` showed the test session. After `tenawa connections level <id> full` the same chat and a new chat kept the 9 tools until 「도구 새로 고침」 on the plugin's settings page was pressed; a new chat then listed 21 tools and `say` typed into the session (`42` on the screen). No confirmation card was seen before `say` in that run. The first try at adding failed, see [If a step fails](#if-a-step-fails).
- **Claude on the web**, in an account whose page named the plan Ultra: added as a custom connector, approved at `full`, 21 tools, `say` and `look` worked.
- **Claude Duet** (`claude.ai/duet`): its 「내 플러그인」 panel already lists the connector that was added in Claude; nothing had to be added in Duet. From a Duet conversation `say` and `look` worked.
- **Gemini on the web**: adding, Google's account-linking window, tenawa's page with the number and the approval worked, and Gemini listed 21 actions. Three calls in two chats then each ended in Gemini's own sentence 「오류가 발생한 것 같습니다.」 and no call reached tenawa (`tenawa history` has none by Gemini). So: it connects and lists; the calls did not arrive. On 2026-12-21, with the program that takes a longer login request, the login went through and one call arrived; steadiness was not tested again. See [Connect Gemini on the web](#connect-gemini-on-the-web).
- **Meta AI**: not tried (not signed in).

Each is one run in one account; none of it shows what another account, plan or day would do.

**Muse on the web (muse.ai), tried twice on 2026-12-17.** The same Mac and the same program as above, a Tailscale Funnel that was on for the test only, in the owner's signed-in browser, driven by an agent (no person typed). Seen, in the Korean interface:

- Muse's settings page for connectors (「커넥터」) is a fixed catalogue with no field for an address. Asked in a chat with the address, Muse made a custom connector itself: a card with a 「연결」 button, then its own dialog, then tenawa's page with the confirmation number. Muse registered itself as an app for logins (`tenawa pending` showed the name `Muse`) and the number was approved at `view`.
- **Muse has a permission of its own, in front of tenawa's.** In the first test every call met a card from Muse with three choices (allow once, always allow this site, refuse). 「한 번만 허용」 was pressed eleven times; requests from Muse did arrive (the connection's last-used time moved during the test) but no tool call was made (`tenawa history` showed none). Why is not known. In the second test 「이 사이트 항상 허용」 was pressed once, and the calls then went through without another card. That layer is Muse's and not tenawa's: what a call may do is still decided by the level that you gave the connection (`view` or `full`).
- At `view`, `look` answered with the session's marker line and Muse said it saw 9 tools. After `tenawa connections level <id> full` on the computer, Muse's next message listed 21 tools without being connected again; it sent one line with `say` and read the result back with `look`. `tenawa history` shows three calls, by `Muse`: `look`, `say`, `look`.
- Afterwards the connector was disconnected in Muse, the site permission set back to asking, the connection revoked, and `tenawa uninstall` and `tenawa uninstall --purge` ended with exit code 0. What the test had put on the Mac was removed by hand; the outside address answered nothing from outside, and the fingerprint of the Mac's state (20 lines) was the same as before.

Not tried: any other tool, file links, waiting with `my_turn`, the desktop or mobile app of Muse, Meta AI outside muse.ai, a second account, a restart, capture, a real agent, joining a second computer. It is one run of each test, in one account.

**The first way: `tenawa connect`.** On the main computer, in a terminal, run `tenawa connect`. It checks that something can be connected here, prints the address to give the app, says where the menu names of each app are written ([The way through each app's menus](#the-way-through-each-apps-menus)) and what to do when the browser on this computer cannot open the app's page. You add the connector in the app (steps 2 and 3 below say what the app then does). Then it asks `Type the number from that page: `, shows who asks, and asks `What may this app do? view (read only), full (everything, including running any command on your computers) or deny; empty to cancel: `. There is no default level: an empty answer approves nothing, and the request keeps waiting. Before you type the number it shows nothing about waiting requests, because anyone who can reach the outside address can open one: the number is typed, and the level chosen, by you on the main computer, and the approval is made by the same code as `tenawa approve`. It does not approve a computer's request to join (that is `tenawa approve <number> --join`). Without a terminal, or with `--json`, it asks nothing, approves nothing and prints the address and the next step; with `--json` that is one object `{"address": ..., "next": ...}`. It was tested against a stand-in app and not yet with a real chat app. If a browser on the main computer itself cannot open the page of the outside address, see the row of the table [below](#if-a-step-fails) that says so.

**The way by hand** is the one for an agent or a script, and it is what `tenawa connect` does in one command: steps 1 to 6 below. An agent may run step 4 for you, but only with the number you read from your own app's page, never one it found itself ([why](security.md#how-a-connection-comes-to-exist)).

1. **You, on the main computer:** run `tenawa status` and copy the `Outside address`. If it says `none`, [get one first](#get-an-outside-address).
2. **You, in the chat app:** add a custom MCP server (some apps call it a connector) and give the address as its URL. The outside address is the MCP address as it is; nothing is added to it. If it has a path (`https://<host>/tenawa`), the path is part of it. Where each app keeps this is [below](#the-way-through-each-apps-menus).

   tenawa takes the standard MCP login (OAuth). It has no password, client secret or API key for you to enter.
3. **The app** opens a browser page from tenawa with the heading "Confirm this connection on your computer". The page shows the app's name and a confirmation number such as `368-831`. It opens where you use the app, which need not be the main computer: read the number there. Nothing is allowed yet.
4. **You, on the main computer:** run `tenawa approve` with that number.

   ```text
   $ tenawa approve 368-831 --level view
   Login request: an app asks to become a connection (368-831)
     App         Chat App
     Returns to  https://chat-app.example/callback
     Asked for   https://tenawa.test
   Approved: connection c_cfadf483 "Chat App" (view). The page that showed the number continues by itself.
   ```

   Approve only a number that your own app has just shown you. `App` is the name the app gave itself, and anyone can give any name. `Returns to` is where the browser goes back after the approval: it should be an address on the app's own site. In the runs of 2026-11-20 it was `https://claude.ai/api/mcp/auth_callback` for Claude and `https://chatgpt.com/connector_platform_oauth_redirect` for ChatGPT. `Asked for` is the address the app wants to use, which is your outside address. Without `--level`, the command shows the same lines and then asks `Level for this connection - view (read only) or full (everything); empty to cancel:`. An agent on the main computer can run the command for you: tell it the number and the level.

   To refuse instead: `tenawa deny 368-831`.
5. **The browser page** goes back to the app by itself within a few seconds. From then on tenawa offers the app its tools: 9 of them for `view`, all 21 for `full`. One of the tools a `full` connection gets is `file_link`, which makes a one-time address from which a browser downloads a file of a session's folder, or by which it uploads one into it, and says what became of an upload (see [tools.md](tools.md#file_link) and [security.md](security.md#file-links)). To try the connection, ask the app to list your sessions (the tool `overview`).
6. **You, on the main computer:** `tenawa connections` shows the new connection.

### The way through each app's menus

The steps for ChatGPT and for Claude are written as they were seen in the apps on the web on 2026-11-20, in one account each and in the Korean interface. A name in quotation marks is the English name the vendor's page has for that item; the label behind it, in 「」, is what the Korean interface showed. The steps for Grok Bot, a desktop app, are written as they were seen on 2026-11-21, in one account; the names of the form's fields come from the translated report of the program that drove the app, not from the screen. The steps for Grok on the web were looked up on xAI's page on 2026-11-19, and nobody has clicked through them. The apps change their menus. If a name below is not there, look for "connector" or "custom MCP server" in the app, and go by the page named under each app.

Three things are tenawa's own and hold in every app, also where the vendor's page says otherwise:

- **The address** is the outside address exactly as `tenawa status` shows it, with its path if it has one, and with no port: an address on port 8443 failed in Claude and in ChatGPT (see [Get an outside address](#get-an-outside-address)). Some pages tell you to give a server's address "including the `/mcp` path", and both apps show an example address that ends in `/mcp`. Do not add it: tenawa serves MCP at the outside address itself and answers nothing at `/mcp` under it.
- **The sign-in** is OAuth, and tenawa has no client id, client secret or API key to hand you. When the app asks to register, tenawa's entrance answers by itself (the pages call this registering automatically, or dynamic client registration). Leave fields for a client id or a secret empty.
- **What you then see** is tenawa's own page with the confirmation number (step 3 above), not a sign-in form. The connection exists once you approve that number on the main computer (step 4).

**ChatGPT, on the web.** Sources: `https://developers.openai.com/api/docs/guides/custom-mcp-server` and `https://developers.openai.com/plugins/deploy/connect-chatgpt`.

ChatGPT files a custom MCP server under its plugins, so the steps speak of a plugin.

1. Open the Plugins page, `chatgpt.com/plugins`.
2. Select the button that adds (「추가」), then "Add custom MCP server" (「사용자 지정 MCP 서버 추가」).
3. Enter a name. Under "Connection" (「연결」) leave the server's address selected (「서버 URL」, not 「터널」) and enter the outside address.
4. Under the authentication (「인증」), "OAuth" was already chosen: leave it, and leave the advanced OAuth settings as they are. ChatGPT registers by itself.
5. Read the risk warning, tick "I understand and want to continue" (「이해했으며 계속 진행하겠습니다」), then select "Create as a plugin" (「플러그인으로 생성」).
6. A small dialog offers to go on to tenawa (「tenawa(으)로 계속」). Select it: the same tab shows tenawa's page with the confirmation number. Approve the number on the main computer.
7. The plugin's page then names the account as connected. Its button for trying the plugin in a chat (「채팅에서 사용해 보기」) opens a new chat with the plugin already in the message box. On 2026-11-21 the tab went back to the plugin list (`chatgpt.com/plugins`) by itself after the approval, not to the plugin's own page; the page, opened from the list, named the account as connected, and the plugin's permission read 「위험도가 낮은 작업 허용」, as it was created.

No `@` and no separate install step were needed. ChatGPT called `overview`, a tool that only reads, without asking first: the plugin's default permission lets tools of low risk through (「위험도가 낮은 도구 허용」). With the level `full` the same day, ChatGPT showed a confirmation card before some calls and not before others. In one run, with the plugin's permission left as it was created, it asked before starting a session and before ending one, before one of two text sends, and not before a key press. (The label of that permission read 「위험도가 낮은 도구 허용」 by day and 「위험도가 낮은 작업 허용」 in the evening.) In two later runs it did not ask before starting a session. So the cards were not the same from time to time: do not count on either. On 2026-12-17 (one run, an account whose page named the plan Plus) no confirmation card was seen before `say`; so "asked before some calls" is not a rule to count on, either way. On 2026-11-21, with a build that sends the tool hints, ChatGPT asked before ending a session and before none of its other calls ([What each app asked](#what-each-app-asked)). Each "Create as a plugin" registers the app with tenawa anew (see [If a step fails](#if-a-step-fails) for what that can lead to). Deleting the app in ChatGPT tells tenawa nothing: end the connection yourself with `tenawa connections revoke <id>`.

What is still not settled for ChatGPT:

- The plans. The account of 2026-11-20 was offered "Add custom MCP server" as it was; which plan it has was not looked up. On 2026-12-17 an account whose page named the plan Plus was offered it too, and added a server, in one run. A summary of OpenAI's help article says: full support on Business and on Enterprise and Edu, on the web only; Pro limited to tools that read; nothing about Plus. The article itself could not be opened. [NEEDS CONFIRMATION: which other ChatGPT plans can add a custom MCP server, and with which limits]
- Developer mode. That account was asked for no developer mode, and neither was the Plus account of 2026-12-17 (one run each). OpenAI's page on tunnels (`https://developers.openai.com/api/docs/guides/secure-mcp-tunnels`) says that developer mode is a workspace permission of its own, which an admin grants on Enterprise and Edu and the user switches on under "Settings → Security and login". [NEEDS CONFIRMATION: whether ChatGPT needs developer mode for a custom MCP server in a workspace of the kinds that page names (Enterprise, Edu); none was needed in the two accounts that were seen]
- The mobile app. [NEEDS CONFIRMATION: whether the ChatGPT mobile app can add or use a custom MCP server]

**Grok Bot, a desktop app of Grok.** Seen on 2026-11-21, in one account, on the main computer itself, with the level `full` and an address under a path on port 443. The app's menus are Korean. The fields of its form are written as the program that was driving the app reported them, translated into English, and were not read off the screen by the person writing this.

1. Open the app's settings, then 「앱 연결」, then 「사용자 지정 커넥터 추가」.
2. The form has these fields: Name, Type (Remote HTTPS or Command), Server URL, HTTP headers (Key, Value) and Client ID. It offers no choice of a login method. Enter the name `tenawa`, choose Remote HTTPS and enter the outside address, as it is. Nothing else was filled in.
3. Confirming the form already added the entry: confirming it a second time, the app said that a server named `tenawa` existed already. In 「앱 연결」 the entry showed no connected state, with two buttons, "Open tenawa" and "Connect". Pressing "Connect" turned that button into "Reconnect".
4. The app registered itself with tenawa, and it did so twice, once when the form was confirmed and once at "Connect". It did not give its own name: in `tenawa pending` and in the service log the app is called `Cursor`, and its return addresses were one under `cursor.com` and one on `localhost` port 8787. The login request in `tenawa pending` showed the `cursor.com` one as `Returns to`. Approve it only if your own app has just shown you the number (see step 4 above), and give the connection a name of your own with `--name`: `tenawa approve <number> --level full --name "Grok Bot"`.
5. The app opens the login address in the browser of the computer it runs on. Here that was the main computer, and the browser could not open tenawa's page: it said "This site can't provide a secure connection … sent an invalid response", no page with a number came up and `tenawa pending` was empty. [The table below](#if-a-step-fails) says why and what was done.
6. After the approval, the browser page said the authentication was complete and the entry in 「앱 연결」 showed as connected, listing 20 tools. The service log shows that the app picked up its login 5 seconds after the approval.
7. The connector's permission setting in the app read 「쓰기 권한」 = 「자동 검토」, and was left as it was. The app asked before none of the 17 calls it made that day.

To use it, the app's main bot was asked to make a bot that uses only the connector `tenawa`: it made one without asking back and without an approval prompt. Whether the connector was switched on for the new bot could not be told from the screen, and the main bot said that keeping a bot to one connector is an instruction to the bot, not something the app enforces. The new bot called `overview` and `my_turn` by itself when it was made, before anyone had written to it, and wrote a session report into its conversation. No way to start a second conversation for the bot was found, so the tests ran in the one that was there. The app showed no tool names in it.

**Grok, on the web.** The steps below come from the vendor's page only; the run above was of the desktop app. Source: `https://docs.x.ai/grok/connectors`.

1. Open `grok.com/connectors`.
2. Click "New Connector", then select "Custom".
3. Enter the outside address as the MCP server URL and complete the authentication it asks for. With tenawa that should be the page with the confirmation number.

The page says that connectors are available to all Grok users, and that on Business and Enterprise a team admin has to provision a connector first (`https://docs.x.ai/grok/connector-management`). It gives the web address only and does not describe what the sign-in of a custom connector looks like. [NEEDS CONFIRMATION: whether Grok on the web shows the same sign-in as the desktop app Grok Bot, and whether the Grok mobile app can add a custom connector]

**Claude** (the chat app, not Claude Code). Source: `https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp`.

1. Open the page of your connectors, `claude.ai/plugins/yours` (in the Korean interface 「플러그인」, then 「내 플러그인」; the vendor's page calls the place "Customize > Connectors").
2. Select the button that adds (「추가」), then "Add custom connector" (「커스텀 커넥터 추가」).
3. In the first of two steps, enter a name and the outside address as the server URL (「MCP 서버 URL」), then select "Continue" (「계속」).
4. In the second step Claude has already read tenawa's login description and marks what it found as detected (「감지됨」). Leave what the dialog has selected; nothing needs to be chosen. Two sightings of 2026-11-20, apart: by day, "Sign in now" (「지금 로그인」) under the authentication and "Register automatically" (「자동으로 등록」) under the OAuth client both carried the mark, and nothing was changed. In the evening this step was reached three times, and two of the notes describe it: "Sign in now" carried the mark (one note says that only it did). One of those two also notes that the OAuth client choice "Use Claude's published identity" (「Claude의 게시된 ID 사용」) stood selected from the start, and it was left as it was (that preselection was written down once). In the daytime sighting and in that evening one, Claude registered with tenawa by itself, tenawa's page with the confirmation number came up, and the connection was made. tenawa does not read an identity that an app publishes (in its login description: `client_id_metadata_document_supported: false`); it registers an app when the app asks. On 2026-11-21, on the address under a path, the second step was reached once more: "Sign in now" and "Register automatically" both carried the mark and both were preselected (this time not "Use Claude's published identity"), and nothing was changed. tenawa's page came up about 5 seconds after "Add".
5. Select "Add" (「추가」). The same tab shows tenawa's page with the confirmation number. Approve the number on the main computer.
6. The page goes back to Claude by itself, and the connector stands in the list with no error line. In a new chat it was already switched on (in the menu that adds files and connectors, 「파일, 커넥터 등 추가」, under 「플러그인」).
7. Before Claude uses a tool of the connector in a chat it asks you, with three answers: refuse (「거부」), always allow (「항상 허용」), allow once (「한 번 허용」). With the level `full`, in the first run of the evening of 2026-11-20, Claude asked before each call, and the question for starting a session showed every argument (the prompt, the agent, the extra arguments, the `bypass` value, the folder, the computer and the name) before it could be allowed. On 2026-11-21 it asked before each of 12 calls again, reads included ([What each app asked](#what-each-app-asked)).

On 2026-12-17 (one run, an account whose page named the plan Ultra) the same steps worked at once: step 4 showed 「OAuth 감지됨」 and 「자동 등록(DCR)」, the page with the number opened at the first try, the connection was approved with `--level full --name Claude`, the connector listed 21 tools, and `say` and `look` worked in a normal chat. No permission question appeared (the message box read 「권한 모드: 자동」 the day before).

**Claude Duet** (`claude.ai/duet`), seen once on 2026-12-17: the plugin panel (「내 플러그인」) lists the connector that was added in Claude (named after the server, kind 「사용자 지정」), so nothing is added in Duet itself. In a Duet conversation the connector showed 21 tools, and `say` (`echo $((20+22))`) and `look` worked, with `42` on the screen. No permission question appeared. Duet's 「새 세션」 button starts a Claude Code session, which is a different thing.

Each time you add the connector, and each time you reconnect it (「다시 연결」), Claude registers with tenawa anew (see [If a step fails](#if-a-step-fails) for what that can lead to).

The following was not seen and is what the vendor's page says. On Team and Enterprise an Owner adds the connector first under "Organization settings > Connectors" ("Add", hover over "Custom", select "Web"). Each member then finds it under "Customize > Connectors" and clicks "Connect". The page lists Free (one custom connector), Pro, Max and Ultra among the plans; which plan the account of that day has was not noted. The page says that the connection comes from Anthropic's cloud and that the server must be public on HTTPS port 443. An outside address with no port in it is on 443. If yours shows another port, the page says that Claude will not connect, and on 2026-11-21 it did not (see the table below). The page does not say whether the mobile app can add a connector. [NEEDS CONFIRMATION: whether the Claude mobile app can add a custom connector]

### What each app asked

Seen once per app on 2026-11-21, in one account each, with a build that sends the tool hints (see [the tool hints](tools.md#tools)) and with each app's own permission setting as it was. The calls are those that tenawa's own history recorded for the app that day.

| App | Calls | It asked before | It asked before none of |
|---|---|---|---|
| Claude, on the web | 12, no error | every call, reads included: `overview`, `my_turn`, `look`, `start_session`, `say`, `press`, `end_session`. Each time with refuse, always allow and allow once (「거부」, 「항상 허용」, 「한 번 허용」); allow once was chosen all 12 times | nothing |
| ChatGPT, on the web, with the plugin's permission 「위험도가 낮은 작업 허용」 as created | 18 on the main computer, one of them an error (`host_unavailable`, see [the second-computer table](#if-a-step-fails-1)) | `end_session`, both times (「항상 허용」, 「거부」, 「한 번만 허용」) | the reads, `start_session`, `say`, `press` |
| Grok Bot, a desktop app, with the connector's permission 「쓰기 권한」 = 「자동 검토」 as it was | 17, no error | nothing | all 17, reads and writes alike |

On 2026-11-20, with the build that had no tool hints, ChatGPT had asked before starting a session, before one of two text sends and before ending a session. Claude asked before reading calls on 2026-11-21 as well: the hints, which tell an app which tools only read, did not take its questions away. Why each app asked what it asked was not measured.

**With `full`, an app may act without asking you.** On 2026-11-21 one app asked before every call, one only before ending a session, and one before none, while each started, typed into and ended a session. Whether an app asks is decided by the app, not by tenawa; why each asked as it did that day was not measured. The level is the only gate tenawa has. Give `full` only to an app you would trust to act without asking, and hide the sessions that no app should touch ([security.md](security.md#the-two-levels)).

### If a step fails

Run `tenawa doctor` first: it says in a few lines what is broken on this computer and how to fix it, and what is only undecided.

| What you see | Why | What to do |
|---|---|---|
| The page says "This request is no longer waiting" | A request waits 10 minutes (setting `login.request_ttl_s`). Waiting requests are also lost when the service restarts. | Start the connection again in the app. It gets a new number. |
| `request 368-831 was already handled: it was approved` (or `denied`) | The number was decided before. | Nothing. `tenawa connections` shows what exists. |
| `the request under 368-831 changed: it is no longer the one that was shown, and nothing was approved.` | Between showing the request and approving it, the number passed to another request. | Look again with `tenawa pending`, then approve the right one. |
| The page says "Too many requests are waiting" or "This app already has requests waiting" | At most 24 requests wait at once, 3 of one app. Anyone who reaches the outside address can open such requests, also under the name of an app you use. | `tenawa pending` lists them. Refuse the ones you do not know with `tenawa deny <number>`, then try again. |
| After you raised the level (`tenawa connections level <id> full`) the app still shows only the tools that read | tenawa answers the new tool list at once, but the app keeps the list it fetched when it connected, and tenawa sends it no notice that the list changed (`notifications/tools/list_changed`). | Refresh the tool list in the app, wait a moment, then open a new chat. With Claude on the web (2026-12-16): the connector's menu item 「도구 목록 새로 고침」, the label of the Korean interface (the English one was not seen); a chat opened 2.5 seconds after the click still had the old list, a later one the new. Disconnecting and connecting the connector again also fetches the list; this was not tried. With ChatGPT on the web (2026-12-17, an account whose page named the plan Plus, one run): the same chat and a new chat kept the old 9 tools until 「도구 새로 고침」 on the plugin's settings page (`chatgpt.com/settings/plugins-settings/<the plugin>`) was pressed (no message appears after the click); a new chat after that listed 21 tools. Grok was not tried. With Muse on the web (2026-12-17, one run) the next message after the level was raised already listed 21 tools, without reconnecting or refreshing; what Muse did to get the list was not looked at, so this does not change the advice above. |
| You approved, but the app is not connected | The page has 120 seconds to pick up an approval and the app 60 seconds after that. A login nobody picked up is removed again. | Start the connection again in the app. |
| After you approved, Claude says that you logged in but the server then refused Claude's requests, and its connector says that the server does not respond (in the Korean interface 「…이후 서버가 Claude의 요청을 거부했습니다…」 and 「서버가 응답하지 않음」). `tenawa connections` shows the new connection as never used | Claude's requests did not reach tenawa. What stands in front of the outside address refused them by the name of the program that sent them, `Claude-User`. A Cloudflare quick tunnel does that ([Get an outside address](#get-an-outside-address)). | Use an address that does not filter by that name: a Tailscale Funnel carried Claude. With a Cloudflare domain of your own, let `Claude-User` through in the zone's settings. Then connect again in Claude; for a new address, remove the connector and add it with that address. End the unused connection with `tenawa connections revoke <id>`. |
| While you add the connector, Claude says that the server cannot be verified (in the Korean interface 「서버를 확인할 수 없습니다」) and offers "Cancel" or "Continue anyway" (「취소」, 「그래도 계속」) | What was seen: on 2026-11-20, on one Mac, Claude said this three times: once it passed when the connector was added again, twice it failed one after the other. For the one that passed on the second try the dialog's check lines were written down: connecting to the server could not be confirmed, and the login steps were skipped. At that time a new connection from the same Mac to the outside address took several seconds each (measured on the Mac, not from Claude's side). The same sentence also came for another server whose own documents say that it takes callers from two other chat apps only. So what causes it is not known, and it is not shown that tenawa is at fault. | Run `tenawa status`: `Service` has to say `running`, and `Outside address` has to be the address you gave Claude. Wait a little, cancel, and add the connector again. "Continue anyway" was not pressed, so what it does with tenawa has not been seen. |
| After you approved, Claude says that authentication failed (in the Korean interface 「tenawa 인증에 실패했습니다…」) and its connector says that it cannot be connected and needs a sign-in (「연결할 수 없음」, 「로그인 필요」). `tenawa connections` shows the new connection as never used | Seen once, on 2026-11-20, at the step where Claude picks up its login after the approval. A few minutes later, connecting again worked. Why it failed that first time is not known. | End the unused connection with `tenawa connections revoke <id>`, wait a few minutes, and connect again in Claude. If it fails again, see the row above about Claude's requests being refused. |
| You give an app an address on port 8443 (the only port other than 443 that was tried). Claude answers after "Continue" (「계속」) with 「이 주소에 연결할 수 없습니다」, then 「이 URL에서 서버가 응답하지 않았습니다. 계속하기 전에 오타가 없는지 확인하세요.」 and 「커넥터를 수동으로 구성하려면 “계속 진행”을 선택하세요.」, with 「취소」 and 「그래도 계속」. ChatGPT, at 「플러그인으로 생성」, says under the address 「OAuth 설정을 찾지 못했습니다. 서버 URL을 확인하거나 설정을 직접 입력하세요.」 | Seen on 2026-11-21 with an address ending in `:8443`, which tenawa itself answered correctly (both description documents 200, a request without a key 401). Claude's help page says that a server must be reachable on port 443 and that Claude cannot connect to a URL that names another port. Claude's second try answered within a second of "Continue", and `tenawa pending` stayed empty. Whether the port caused ChatGPT's sentence was not measured. | Use an address on port 443; a path after the host is fine ([an address under a path](#an-address-under-a-path-when-something-else-already-uses-port-443)). Cancel, and add the connector again with that address. "Continue anyway" was not pressed. After a failed ChatGPT try, its plugin list can show a second card named `tenawa`, which opens to 「플러그인을 불러오지 못했습니다 {"detail":"Plugin not found"}」 and offers no way to remove it: the card that works is the other one. |
| You press "Connect" (or add the connector) in an app that runs on the main computer, and its browser says "This site can't provide a secure connection … sent an invalid response". No page with a number comes up, and `tenawa pending` is empty | Seen on 2026-11-21 with Grok Bot on the main computer, whose outside address was a Tailscale Funnel of that same computer. From that computer its own outside address did not answer: `curl` got no answer within 6 milliseconds, and the name resolved to the computer's own Tailscale address. The same address answered 200 from the other computer, where the page for Claude and ChatGPT opened. | What `tenawa connect` tells you to try first, as a test measured it against the service (not with a real app): replace the start of the address, `https://<host>`, with `http://127.0.0.1:<port>` and press Enter, again each time a page does not open, because the address the app opens and the page with the number (when it reloads itself) send the browser on to the outside address again; once you have approved, load that page through the local port one more time and it goes back to the app. What was done on 2026-11-21, by hand and once: the login address was copied out of the browser on the main computer and followed from the other computer with `curl`: the first page answers 303, and the next is tenawa's waiting page with the confirmation number. On the main computer: `tenawa approve <number> --level full --name "<a name>"`. The waiting page then answered 302 to the app's return address, which carries a code; that address was opened in the browser on the main computer, and the app picked up its login 5 seconds after the approval. Do this only for a login you started yourself. |
| An app cannot be added or reconnected, although adding it worked earlier in the hour | Claude registers anew each time you add or reconnect the connector, ChatGPT each time you create the server, and anyone who reaches the outside address can register as well. tenawa takes 10 registrations an hour from apps that are new to it, and counts an app that registers again apart: 10 an hour for all such apps together. An app registers again when it comes with the name and the return addresses of an app that is already registered. Each of the two hours is a fixed one that starts with its first registration. From the eleventh on, tenawa answers `429` with the words `Too many apps registered lately; try again later.` until that hour is over. So reconnecting one app again and again does not keep an app you have not added before from being added, but it does keep every app that is registered from being added or reconnected again. What each app shows you then has not been seen, and that the two kinds are counted apart was checked with automatic tests only, not with the real apps. | Wait until the hour is over: it takes an hour at most, and the header `Retry-After` of that answer says how long. Then add the app once. Do not keep trying meanwhile, and find out first why the connection failed. Connections that already exist go on working. |
| ChatGPT, at 「플러그인으로 생성」, keeps the form and says 「OAuth 클라이언트를 등록하지 못했습니다. …」, and the service log shows no registration at that time | Seen once, on 2026-12-17, in the Plus account: for about fifteen minutes one of the two public entrance addresses that the name of the Tailscale Funnel resolves to closed every TLS connection (seen from three computers on two networks) while the other answered, and tenawa and the Funnel were fine on the computer; the second try, minutes later, registered at once. That the closed entrance was the cause is likely, not proven. The page with the number could not be opened in the browser for the same time. | Wait a few minutes and add the app again. Do not reinstall or turn the address off and on: that changed nothing. On the main computer `tenawa status` should still say `running` and show the address. |
| The app says it cannot reach the server, or no page with a number opens | Nothing answered at the address the app was given: the service or the tunnel is not running, the computer sleeps, or the address is not exactly the outside address. | On the main computer run `tenawa status`: `Service` has to say `running`, and `Outside address` has to be the address you gave the app, with nothing added. Then see that the tunnel runs ([Get an outside address](#get-an-outside-address)). |
| `tenawa approve` answers `server_unreachable` | The service is not running (or, when an agent ran the command for you inside its sandbox, the sandbox kept the command from the service). | Start it (see [Before you start](#before-you-start)), then repeat. Run the command in a terminal of your own. |
| `Request 368-831 is a login request (an app asks to become a connection), not a request to join, and nothing was approved. ...` | `--join` was given for the request of an app. | Leave `--join` out and give the level: `tenawa approve <number> --level view` or `--level full`. |
| `This computer is joined to a main computer ...` | You are on a joined computer. | Run the command on the main computer. |
| The app is refused with HTTP 403 and the words `Requests from this web page are not taken here.` | The request named the web page it came from (its `Origin` header), and tenawa was not told about that page. tenawa does not record which page it was. | Add the app's origin to `allowed_origins` under `[remote]` in the settings file, `~/.config/tenawa/settings.toml` ([its keys](tools.md#the-settings-file)). An origin is the start of the page's address, `https://` and the site's name with no path: for a page at `https://chat-app.example/settings` it is `https://chat-app.example`. |
| The connection stops working after weeks without use | A login that is not renewed for 30 days ends (setting `login.refresh_ttl_s`). | Connect again. |

### When no request has come in by the address's name

`tenawa doctor` says under the `Outside address` line when a request last came in by the outside address's host name since the service started: `The last request under this address's name since the service started: <time>`. Without a time it says that none has come in yet. `tenawa status` shows the same value (`Last request by the address's name`, and `last_outside_request` in `--json`).

What it counts: a request of any kind that reached the service with the outside address's name as its host, such as an app's, a joined computer's or anybody's, also one that tenawa then refuses (for its `Origin`, say): what counts is that it arrived under that name. A request whose `Host` tenawa does not accept at all is not counted. A request by `127.0.0.1`, `localhost` or `[::1]` is not counted, so opening the page on the main computer through the local port does not show up here. The service remembers only the time, in memory, so it is "none yet" again after the service restarts. It does not say that the address works; it says that a request came in by that name.

When an app has already tried to connect and it still says none, no request of it has reached tenawa under this name. The causes this guide knows are below; it is not a closed list. What to look at, in this order:

1. `tenawa status`: `Service` says `running` and `Outside address` is the address you gave the app, with nothing added.
2. The tunnel runs and points at this computer's port ([Get an outside address](#get-an-outside-address)). For a Tailscale Funnel, `tailscale funnel status` lists the line for this computer's port.
3. The address in the app is exactly the outside address.
4. Try again in the app after a minute, and run `tenawa doctor` again.

Not seen: whether a Cloudflare tunnel passes the outside address's name as the `Host` of a request to tenawa. If it passes another name, this line stays at "none yet" although the requests arrive. A Tailscale Funnel was seen passing it on (the apps connected through one on 2026-11-21), but this line itself was run against test requests only, not against a real tunnel.

## Connect Gemini on the web

**Connected; calls were unsteady in our first tests, and one call arrived in the last. Read this before you rely on it.** On 2026-11-26, with one Google account, on the web, at the level `view`, Gemini took the connection and listed nine tools (`overview`, `my_turn`, `look`, `whats_new`, `history`, `find_conversations`, `accounts`, `engine_functions`, `alert_targets`). Its calls to them did not go steadily. In the first chat four tries were made: one returned an answer (it matched the computer's own list); two reached tenawa, which answered each and wrote it down as ok, while Gemini itself said it had reached its limit for tool calls; one never reached tenawa and was stopped by hand after about six minutes. In two fresh chats no call reached tenawa at all: one spun for more than four minutes, the other answered within half a minute that it had no access to the tool in that session. tenawa showed no error for any of it. We do not know why. This page does not say that it works.

**Tried again on 2026-12-17 (one run, one Google account, the level `full`): connects and lists, calls did not arrive.** Adding worked the same way (the steps below; at `full` the dialog 「맞춤 앱 저장」 listed 21 actions, and its name field was already filled with 「Tenawa」, the name of an app the account had had before, so the new one was renamed to tell them apart). In chats the app was chosen with `@` and its name. Three tries (`say` and `look`; `look` only; `overview` only, in two chats) each ended in Gemini's own sentence 「오류가 발생한 것 같습니다.」, and no call reached tenawa: `tenawa history` shows none by Gemini, and the connection's last use stayed at the second of the first tool listing. Both public entrance addresses of the address answered 200 at the time of the third try. So the failure is between Gemini and the call, not at tenawa's side, as far as one run can show. On 2026-11-26 one of four calls had come back.

**Tried a third time on 2026-12-20 (one run): tenawa itself refused the login before the page with the number.** The login request Gemini sent carried a `state` of 1110 characters, and tenawa's limit then was 1024, so it answered Gemini's return address with `error=invalid_request` and the text "`state` is too long." The limit is now 4096 bytes, and the program has a test in which a `state` of 1110 characters goes through the whole login and comes back unchanged. At the end of that day the connection had not been tried again with the fixed program; the next paragraph is that try. One practical thing that was seen in the same run: when the account already holds a custom app for this address, adding the address again makes Gemini answer that the server is connected already; the existing app's own add button is the way.

**Tried a fourth time on 2026-12-21 (one run, one Google account, on the web, in the Korean interface, the level `view`, against the program built from the commit with the 4096-byte `state` limit): the login went through, and one call arrived.** The old custom app from before (made when the limit was 1024) did not connect any more: after 「연결」 its dialog stayed busy and Google's own account-linking service answered 404; nothing was sent to tenawa. Deleting that custom app in Gemini (its menu, 「삭제」) and making a new one with 「맞춤 앱 만들기」 got past that. With the new app the steps ran as below: the address, 「다음」, the consent box, 「연결」, Google's frame with 「동의 및 계속」, then tenawa's page with the number. The number was the same as the one `tenawa pending` showed, and it was approved with `tenawa approve <number> --level view --name Gemini`; so the login with Google's long `state` went through. About a minute after the approval Gemini showed the dialog 「맞춤 앱 저장」 (the app's name filled in, nine available actions) with a button 「연결」. The app is saved only when that button is pressed. In an earlier attempt of the same day the page was reloaded before that dialog came: tenawa then had a connection that Gemini did not keep (it was revoked with `tenawa connections revoke <id>`), Gemini's list had no app, and the next two attempts to make the app ended in Gemini's sentence 「이 서버에 자동으로 등록하지 못했습니다. 연결하려면 OAuth 클라이언트 ID와 클라이언트 비밀번호를 입력하세요.」 although tenawa had accepted the registration. What cleared it: on the Google account's page of connected apps (`myaccount.google.com/connections`) the entry of this server, shown under a name that starts with 「[맞춤]」 and is made from the address's domain, was removed (「모두 삭제」), and the app was made again. Then, in a new chat, Gemini was asked to call `overview` once and say how many sessions there are; it answered with a number, and tenawa's `history` shows the call (`Gemini`, `overview`). Typing `@` and the app's name did not open a mention menu in that chat; Gemini used the tool anyway. This was one call only: whether calls are steady now (they were not on 2026-11-26) was not tested again, and `full` was not tried. As advice that follows from it: after you approve the number, wait on Gemini's page for the 「맞춤 앱 저장」 dialog and press 「연결」; do not reload the page before it. If a custom app made earlier stays busy, delete it and make a new one. If making the app says it could not register automatically, look for a leftover 「[맞춤]」 entry of this address on the Google account's page of connected apps, remove it, and try again.

What was seen first, on 2026-11-26, is below, once, in one account, in the Korean interface of `gemini.google.com`; the names of the screens are the ones the interface showed, in 「」. Only the level `view` was tried. Google's help page for custom apps (`https://support.google.com/gemini/answer/17209137`) names conditions for who may add one (age, country, kind of Google account). They were not checked; the one account of the test could add the app. [NEEDS CONFIRMATION: who may add a custom app in Gemini] That page also names a click path ("Settings > Connected Apps") that did not match what the interface showed that day.

1. **You, on the main computer:** run `tenawa status` and copy the `Outside address`. If it says `none`, [get one first](#get-an-outside-address).
2. **You, in Gemini on the web:** open 「맞춤설정」, then the tab 「커넥터」, then the button 「맞춤 앱 만들기」. A dialog 「MCP 서버에 연결」 opens with a field for the server address (https only). Under 「추가 설정」, closed at first, are fields for an OAuth client id and secret: leave them empty, tenawa needs none. Enter the outside address as `tenawa status` shows it, and add no path to it (no `/mcp`). Select 「다음」.
3. A second dialog, 「이 MCP 서버 연결」, shows the address and the Google account. Tick the box that says you understand the security and privacy risk and agree to it, then select 「연결」.
4. A Google dialog follows, 「Google 계정과 … 계정 연결하기」, with three entries that can be opened (what they say was not read). Select 「동의 및 계속」.
5. The same tab goes to tenawa's own page with the confirmation number (in Korean in that run). **You, on the main computer,** confirm the number: `tenawa approve <number> --level view --name Gemini`. Approve only a number that your own page has just shown you ([why](security.md#how-a-connection-comes-to-exist)).
6. The tab goes back to Gemini with a dialog 「맞춤 앱 저장」. The name stands filled in as "Tenawa" and the nine tools are listed. Select 「연결」.
7. **Switching the tools on in a chat.** The app is not in the "+" menu. Type `@` and the first letters of its name in the message box and choose 「Tenawa」 under 「커넥터」; a chip with the name appears. In the test no question came before a tool call.

If a call does not come back, stop the answer, and look at `tenawa history`: a call that reached tenawa is written there, and one that is not there never arrived. In the test, choosing the app in the box moved the connection's "last used" time, and still no call was written.

The Gemini app for Mac (1.150.3.1601, looked at on a second Mac) was not tested: its menus and its settings were read through the accessibility interface, no place to add a custom server was seen in what could be read, and the names of the settings' sidebar were not exposed, so that does not show the app has none. The Gemini mobile app was not tried.

## Connect an agent on the same computer

An agent that runs on a computer with tenawa reaches it through the command `tenawa mcp`. The agent starts that command and talks MCP with it over standard input and output, not over the network. Such an agent is an inside caller, that is, one that calls from inside your own computer. It needs no approval and has no level: it can use every tool, sees the sessions you hid, and gets results that are not redacted.

Tried once with a real Claude Code, on one Mac: it was given `tenawa mcp` in an MCP config file and called `overview`. Neither of the first two registration commands below was run. On 2026-11-25 five agents were tried once each, on one Mac, against a separate test instance of tenawa (the command was given by its full path there): Claude Code 2.1.331 (given the command in an MCP config file again), Codex 0.171.0 (run as `codex exec`, with the entry given on its command line as `-c mcp_servers.tenawa.command=…`), Antigravity CLI 1.5.16, OpenCode 1.18.22 and Cursor's terminal agent 2026.11.22 each called `overview` through `tenawa mcp`, and the call is in tenawa's own record as an inside call (the records of that day were lost when the computer was restarted on 2026-11-26). On 2026-11-26 the following were seen again or for the first time, each once, in a test home of its own with an entry of its own in the client's configuration, and each call is in tenawa's record as an inside call: Codex in the terminal (0.171.0), the Codex app, Antigravity CLI 1.5.18, the Antigravity IDE (2.8.0) and app (2.35.1), Grok Build 1.0.70, OpenCode 1.18.22, Cursor's terminal agent (2026.10.19) and the Cursor editor (3.31.15). What each asked before the call is under the client's line below and in the table of [agent-guide.md](agent-guide.md#when-the-command-line-is-closed-to-you). Not tried: the OpenCode app (the installed version refused its free models and the stored sign-ins were expired).

1. **You:** open a new terminal and check that `tenawa --version` prints the version there (`tenawa 0.1.0`, for example). The agent starts `tenawa` by that name, so it must be on the `PATH`.
2. **You:** register the command `tenawa mcp` (no arguments) as a local MCP server in the agent.
   - Claude Code: `claude mcp add tenawa -- tenawa mcp`. That registers it for the project you are in, that is, the folder you run the command in. For all your projects: `claude mcp add --scope user tenawa -- tenawa mcp`. `claude mcp list` shows it, and `claude mcp remove tenawa` takes it away. (Source: `https://code.claude.com/docs/en/mcp`.) A project can also carry the entry itself, in a file `.mcp.json` in its folder: `{ "mcpServers": { "tenawa": { "command": "tenawa", "args": ["mcp"] } } }`. Claude Code in the Claude desktop app (its "Code" area) read such a file, called `overview`, and ran `tenawa my_turn` in its shell (seen once, 2026-11-25).
   - Codex: `codex mcp add tenawa -- tenawa mcp`. `codex mcp list` shows it, and `codex mcp remove tenawa` takes it away. Codex keeps such entries in `~/.codex/config.toml`, each in a table `[mcp_servers.<name>]` with the keys `command` and `args`. Codex in the terminal and the Codex app each called a tool through such an entry on 2026-11-26 without asking first; the entry was written into the `config.toml` of the test home by the test, not by `codex mcp add`. (Sources: `https://developers.openai.com/codex/mcp` and `https://learn.chatgpt.com/docs/developer-commands?surface=cli`.)

   - Antigravity CLI: `agy mcp add tenawa -- tenawa mcp`. `agy mcp list` shows it, and `agy mcp remove tenawa` takes it away. The entry goes into `~/.gemini/config/mcp_config.json`. The Antigravity desktop app reads the same file: with that one entry the app called `overview` too (seen once). The Antigravity IDE (2.8.0) and app (2.35.1) were seen again on 2026-11-26 with an entry in the file of a test home: each asked "Allow using this MCP tool?" at the call with four answers (allow this time, always in this conversation, always, no), and after "allow this time" the call arrived. `agy` writes the whole file again in its own layout when it adds or removes an entry (same content, other line breaks). The agent asks before each call of an MCP tool unless you allow the tool for good. (Seen 2026-11-25; the command is from `agy mcp add --help`.)
   - OpenCode: no command; add the server to OpenCode's configuration (`~/.config/opencode/opencode.json`, or `opencode.json` in a project folder): `"mcp": { "tenawa": { "type": "local", "command": ["tenawa", "mcp"], "enabled": true } }`. (Seen 2026-11-25.)
   - Cursor's terminal agent, and the Cursor editor: add the server to `.cursor/mcp.json` in the project folder, or to `~/.cursor/mcp.json` for all your projects: `{ "mcpServers": { "tenawa": { "command": "tenawa", "args": ["mcp"] } } }`. The agent asks you to approve a new server (`cursor-agent --approve-mcps` approves it at the start) and asks before each tool call. In the one run, the first turn of a new session did not have the tools yet; the next turn did. (Seen 2026-11-25 with the terminal agent and the project file; seen again on 2026-11-26 with the terminal agent, which asked once before the call.) **In the Cursor editor (3.31.15, seen once on 2026-11-26) the project's server stood "Disabled" in the list at first and had to be switched on in the editor's settings, under "Customize" then "MCPs" (then it showed "Connected" with the 20 tools). Switch it on before the first message: an agent that was told to use the tool while the server was off searched the files of the project folder instead.** With the server on, the call arrived and the editor asked nothing before it. A signed-in editor window also lists the Cursor account's own servers, which are not tenawa's.
   - Grok Build: `grok mcp add tenawa -- tenawa mcp` (from `grok mcp add --help`). Its entry can also be given for one project: `grok mcp add -s project tenawa -- tenawa mcp` writes `.grok/config.toml` in the project folder (run once on 2026-11-25; the record of that run was lost). On 2026-11-26 Grok Build 1.0.70 called a tool through an entry in the `config.toml` of a test home; in that fresh home it asked before the call ("Allow … ?"). The form without `-s project`, which changes the user's own configuration, was not run.
   - Devin CLI: not tried. Its help lists a command `devin mcp` ("Connect and log in to Model Context Protocol servers"); how to register `tenawa mcp` with it was not looked up or run here.
   - Gemini CLI: not tried. Its help lists a command `gemini mcp` ("Manage MCP servers"); how to register `tenawa mcp` with it was not looked up or run here.
   - Qwen Code: not tried. Its help lists a command `qwen mcp` ("Manage MCP servers"); how to register `tenawa mcp` with it was not looked up or run here.
   - Kiro CLI: not tried. Its help lists a command `kiro-cli mcp` ("Model Context Protocol (MCP)"); how to register `tenawa mcp` with it was not looked up or run here.
   - GitHub Copilot CLI: not tried. Its help lists a command `copilot mcp` ("Manage MCP servers"); how to register `tenawa mcp` with it was not looked up or run here.
   - Goose: not tried. Its help shows no command for registering a server (its command `goose mcp` "Run one of the mcp servers bundled with goose"); how to register `tenawa mcp` with it was not looked up or run here.
   - Amp: not tried. Its help lists a command `amp mcp add` ("Add an MCP server configuration"); how to register `tenawa mcp` with it was not looked up or run here.
   - Aider: not tried. Its help shows no option or command for MCP servers.
   - pi: not tried. Its help lists a command `pi mcp` ("Manage MCP servers", with `add`, `remove`, `list`, `login`, `logout`, and `add <server> --url <url>` for a Streamable HTTP server); how to register `tenawa mcp` with it was not looked up or run here.
   - Continue CLI: not tried. Its help lists no command for MCP servers but an option `--mcp <slug>` ("Add an MCP server from the hub"); how to register `tenawa mcp` with it was not looked up or run here.
   - Augment CLI: not tried. Its help lists a command `auggie mcp` ("Manage MCP server configurations for Auggie", with `list`, `add`, `add-json` and `remove`); how to register `tenawa mcp` with it was not looked up or run here.
   - Mistral Vibe: not tried. Its help lists a command `vibe mcp` ("Manage MCP server configuration without starting a session") with `add` ("Add an MCP server to the user configuration"); how to register `tenawa mcp` with it was not looked up or run here.
   - Kilo Code CLI: not tried. Its help lists a command `kilo mcp` ("manage MCP (Model Context Protocol) servers"); how to register `tenawa mcp` with it was not looked up or run here.
   - Droid: not tried. Its help lists a command `droid mcp` ("Manage MCP servers"); how to register `tenawa mcp` with it was not looked up or run here.
   - Crush: not tried. Its help shows no command for MCP servers (its configuration is a file; how to register `tenawa mcp` with it was not looked up or run here).
   - Cline CLI: not tried. Its help lists a command `cline mcp` ("Manage MCP servers") and a `plugin` command; how to register `tenawa mcp` with it was not looked up or run here.
   - Notes on the agents that tenawa starts from their help only (nothing was run): (a) a running program is recognised as one of them by its name and nothing else, so another program that is also called `goose`, `amp` or `copilot` would be shown as that agent (such programs exist, from general knowledge, not verified here); (b) Gemini CLI and Qwen Code take the first prompt as `--prompt-interactive=<prompt>`, and the argument parser they ship (read in the installed files, not run) strips a pair of quotes that wraps the whole value, so a prompt entirely inside one pair of quotes arrives without them (nothing is run because of it); (c) how these programs show up to the operating system was written from how such programs usually do and was not seen: the npm launcher of Copilot, a program that restarts itself, Aider under a Python named `python3.12`.

   The first two commands were looked up on those pages on 2026-11-19 and were not run against a real Claude Code or Codex.
3. **You:** start a new session of the agent and ask it to call `overview`. The answer lists your sessions. On a computer where none runs yet, an empty list is the right answer.

If a call through `tenawa mcp` answers `server_unreachable`, the service is not running: start it. (If the error also has `service` set to `stopping` or `starting_over`, the service is there and was ending or restarting: the call was not run, so just send it again shortly.) The agent does not have to be restarted, and it lists the tools even while the service is down. The same answer from a command the agent runs in its own shell (`tenawa overview`) can mean something else: see the next paragraph.

**Waking an agent that runs outside the engine (a preview feature of Claude Code; seen with Claude Code 2.1.332 on one Mac on 2026-11-26 and 2026-11-27).** An alert reaches an agent that runs inside tenawa's engine as a line typed into its terminal (a `terminal` target, see [agent-guide.md](agent-guide.md)). A Claude Code that you started in an ordinary terminal window is not reached that way. There is one more way for it, on the main computer, which rests on a Claude Code preview feature called channels: the MCP server tells Claude Code about an alert and Claude Code takes one turn. It needs two switches and a maker's option:

1. **Register the bridge** under a server name of your own, with a channel name of your own: `claude mcp add tenawa-channel -- tenawa mcp --channel desk` (here the server name is `tenawa-channel` and the channel name is `desk`; the channel name is 1 to 32 letters, digits, `-` and `_`). Keep the plain `tenawa` entry, or use this one for both: it lists the same tools. This command was run, in a test home: it wrote the server into the local scope of that home's Claude Code configuration, and a Claude Code started with the option of the next step received the alert. Its health check (`claude mcp list`) starts the bridge for a moment.
2. **Start Claude Code with the maker's option for development channels**, naming the server: `claude --dangerously-load-development-channels server:tenawa-channel`. The option begins with `--dangerously-` because it is a preview feature. On each of four starts Claude Code asked for a confirmation first (a full-screen warning; choose "I am using this for local development"). On one start it then showed the line "Channels (experimental) messages from server:… inject directly in this session"; on the others that line sat behind "2 more notices hidden".
3. **Add the target**: `tenawa alert_targets --action add --kind channel --value desk`. It gets `needs_you` and `error` only.
4. **Send a test message** and look at Claude Code: `tenawa alert_targets --action test --target-id <id>`. The answer says `ok: true` as soon as the bridge wrote the event to Claude Code, whether or not Claude Code took any notice of it (seen in three cases: the event was taken; the maker's option was missing; telemetry was switched off). Keep another target (a webhook, or a `terminal` target) beside this one.

**What you see.** The event shows in Claude Code as one line, `← <server name>: <line>`, and starts a turn. In the real run the "needs you" alert was written in the same second in which the session began to wait, and the line was on the screen; Claude Code's first tool call (`overview`, then `look`, which it made by itself before asking what to answer) came about six seconds later. The test message was written within the second too (the target showed `ok` and `last_ok_at`), and it showed as a line and started a turn; how long Claude Code took to begin that turn was not timed. The old variable `MCP_PROTOCOL_NEGOTIATION=legacy` is not needed with this build: Claude Code first asked with the newest revision, was told that it is not offered, and then spoke revision 2025-11-25, which the bridge offers (it offers none newer when it is a channel).

**If the test says `ok: true` and nothing shows up,** look at these two causes first, both seen:

- **The maker's option is missing** (or names another server). Claude Code shows nothing at all, and the target still says `ok`.
- **`DISABLE_TELEMETRY=1` is set in Claude Code's environment.** Claude Code then prints that the development channels option is ignored and that channels are not currently available, shows no confirmation screen, and the target still says `ok`. Start Claude Code without that variable.

The bridge says in one line on its standard error why it did not switch the channel on (the name is in use, it runs inside the engine, the service is an older version). **Claude Code did not show those lines anywhere a user would look**, so do not look for them there. What you can look at: `tenawa alert_targets --action list` shows `last_ok_at` and `last_error` of the target, and the test message shows whether the bridge is attached. Seen: with a second Claude Code under the same name, the tools of the second one worked and `/mcp` showed "20 tools", and the line about the name was nowhere on the screen. Inside a terminal of the engine, Claude Code showed "no MCP server configured with that name" for the channel option, the tools worked, and the test message answered `{"ok": false, "error": "unreachable"}`.

**Things to know.** The bridge works only on the main computer and only outside the engine: started inside a terminal of tenawa's engine, or on a joined computer, `tenawa mcp --channel` serves the tools as always and does not switch the channel on (inside the engine use a `terminal` target); the same happens when the environment names an engine terminal that cannot be found. The check reads the environment that Claude Code passes on (`HC_TERMINAL_ID`, `HC_TERMINAL_SOCKET`): Claude Code handed both on to the server it started, so it was recognised inside the engine; a process inside the engine that was started with a scrubbed environment looks like one outside and gets the channel (not tried). Only one bridge waits under a name. Nothing is stored for a bridge that is not there.

- **While Claude Code is busy,** the line appeared on the screen at once, the running turn finished, and then the event got a turn of its own. **Three alerts at once** arrived in order, none lost, and were handled in one turn.
- **While a permission question is on the screen,** the question was left alone (the command had not run) and the event did not answer it. After the question was answered the command ran and Claude Code then took the event: it called `look` on that session (after a second permission question, for the MCP tool, in the manual permission mode) and reported it. The same held for Claude Code's own question dialog. This replaces what the trial build of 2026-11-25 showed (the event was not taken up after the answer); the trial build behaved differently.
- **A hidden session:** nothing about it was written. The stand-in was hidden and waited again, and no notification was written in 20 seconds.
- **Inside the engine** the channel stayed off and the tools worked.
- **With Claude Code closed,** the alert is tried again for as long as the session waits and the target shows `last_error`. In the real run, made with a build from before the fix named below: the first try, 12 seconds after closing, ended as `timeout` (the closed bridge's wait was still open in the service), then came `unreachable`; the retries came about every 25 to 30 seconds (the rule is 5 minutes at most between tries), one more ended as `timeout` because `claude mcp list` had just started and ended a bridge, and after Claude Code was started again the alert arrived 38 seconds after its bridge came up, once. **With the fix** the service notices at once when the connection of a bridge closes, ends its wait and frees the name, so the first try after closing is `unreachable`, and a bridge that lives for a moment (such as that health check) no longer holds the name for up to 25 seconds. That rests on tests with a stopped clock (the service's conversation and the meeting together), not on a real Claude Code.
- **The same alert may come twice** (written, but confirmed too late): by design, and not seen in the real run, where all eleven deliveries (eight alerts and three test messages) arrived once.
- **Not tried in the real run:** a service of an older version, a joined computer, an `error` alert, the reminder, a scrubbed environment inside the engine, how long a second bridge waits to take over a name after the first one closed, adding the target with `done` or `exited` (refused by the tests), Claude Code's desktop app, and `MCP_PROTOCOL_NEGOTIATION=legacy` with this build.

An agent can also skip MCP and run the tools as commands: `tenawa overview`, `tenawa look --id t1`. [agent-guide.md](agent-guide.md) is written for the agent itself. Whether that works depends on where the agent runs its commands: the command reaches the service through a local socket, and an agent that runs its commands in a sandbox may not be allowed to open it. The command then answers `server_unreachable` although the service is running. That is not an outage and starting the service does not help: for such an agent use `tenawa mcp`, which the agent starts itself (in the cases seen, calls through it arrived while the same agent's shell command did not). Seen on 2026-11-25, once each (the records were lost when the computer was restarted on 2026-11-26): Claude Code, OpenCode and Cursor's terminal agent ran `tenawa my_turn` in their own shell and the call arrived. Codex (0.171.0, run without its screen as `codex exec`) did not in its default sandbox (`workspace-write`): the command answered `server_unreachable` while the service was running, and the same command arrived when Codex ran with `-s danger-full-access`. In that same sandboxed run its call through `tenawa mcp` did arrive. Antigravity CLI in its default mode did not: the command answered `server_unreachable` while the service was running (that agent runs its commands in a restricted shell; a program in another folder was refused there with "Operation not permitted"). Started in its mode that asks for nothing (`--dangerously-skip-permissions`, what tenawa adds for the start mode `bypass`), the same command arrived. Its call through `tenawa mcp` arrived in the default mode. On 2026-11-26 this was seen again for Antigravity CLI 1.5.18 (the command ran without a question and answered `server_unreachable`; its own try to run it outside the sandbox was, in its words, blocked by a security policy hook) and for Codex in the terminal (0.171.0: the same answer in its default sandbox; asked to run the command outside the sandbox, Codex showed an approval question and the call arrived after the owner allowed it). The Codex app (a test instance) ran the command inside its sandbox without asking and no call arrived; asked to run it outside, it answered that its approval policy rejects such requests, so only `tenawa mcp` works there, and this is the app's sandbox, not a fault of tenawa. In the Antigravity IDE and app and in the Cursor editor the command arrived without a question; in Grok Build, OpenCode and Cursor's terminal agent it arrived after the client's own question was answered.

## A key for an automation

For a script or an agent that cannot open a login page.

1. **You, on the main computer:** issue a key with a name and a level. Both are required.

   ```text
   $ tenawa keys new --name nightly-report --level view
   tnw_…
   This is the key of connection c_d9a4af16 "nightly-report" (view). It is shown this once: tenawa keeps no copy. Revoke it with `tenawa connections revoke c_d9a4af16`.
   It opens the MCP address https://tenawa.test (as a bearer token).
   ```

   The first line is the key (shortened here). It goes to standard output alone, so a script can take it; the two lines after it go to standard error.
2. **You:** put the key where the automation keeps its secrets. tenawa cannot show it again.
3. **The automation** connects to the MCP address the command printed and sends the key with every request in the HTTP header `Authorization: Bearer tnw_…`. (For whoever writes the automation: the address speaks MCP over streamable HTTP.)

Without an outside address the MCP address is `http://127.0.0.1:8362`, which only programs on the same computer can reach.

If the name is taken, the command refuses: choose another (`tenawa connections` lists them). If a key is lost or leaked, revoke its connection and issue a new one.

## See, change and revoke connections

On the main computer:

```text
$ tenawa connections
ID          NAME            KIND   LEVEL  CREATED                     LAST USED
c_cfadf483  Chat App        login  view   2026-11-19 17:22:15 +09:00  none
c_d9a4af16  nightly-report  key    view   2026-11-19 17:22:15 +09:00  none
```

- To change a level: `tenawa connections level <id> view` or `... full`. It holds from that connection's next request on. tenawa answers the new tool list at once, but an app may keep the list it fetched when it connected: see [the table below](#if-a-step-fails).
- To end a connection: `tenawa connections revoke <id>`. Its next request is refused. A call of it that is running finishes and is recorded, but its answer is not given to the connection any more (`unauthorized`; the entrance asks again every 2 seconds); what that call did stays done.

A joined computer is listed here too, with the kind `member` and no level.

`CREATED` and `LAST USED` are in this computer's local time, to the second, with its offset from UTC behind it (`+09:00` in this example). The other commands show a person their times the same way: `tenawa pending`, `tenawa status` and `tenawa join`. With `--json`, and in every tool result, a time stays in UTC (`2026-11-19T08:22:15.641225Z`).

## Alert targets

tenawa makes an alert when a watched session starts to wait for an answer (`needs_you`), reports an error (`error`), finishes a turn that nobody has answered (`done`), or ends while it was working or waiting (`exited`). It watches a session when the session reports a state, was not started by another session, and is not hidden.

Who gets the alerts:

- **A chat app** cannot be woken up, so it asks: the tool `whats_new` returns the alerts since the last call. `view` is enough and nothing has to be set up. Inside a conversation that is open, an app can also hold one call of `my_turn` with `wait` open until a session starts to wait ([agent-guide.md](agent-guide.md#keep-watch)); that is a wait, not a wake-up, and every call costs the app a step of its work. Seen with one app on 2026-11-27 and 28 (the Codex desktop app, sentences typed): over the remote address it held calls of 45 and 50 seconds and spoke first when a session began to wait (2 of 2). Asked what is running or whether anything is waiting, without the name tenawa, an app whose earlier conversations had been removed used tenawa in 12 of 12 conversations (6 with a `view` key, 6 with a `full` key); with the order the instructions had before, it had been 7 of 24. Three shorter wordings that name neither agents nor computers ("Is something blocked?") were answered by the app's voice without any tool. No other app was tried; the counts are under "Keep watch" in [agent-guide.md](agent-guide.md#keep-watch).
- **A webhook**, a web address of yours, gets each batch of alerts as an HTTP POST.
- **A session** (`terminal`) gets each alert typed into it as a line that starts with `[tenawa alert]` (with the language `ko`: `[tenawa 알림]`). This is for an agent that runs in a session itself and directs other sessions.

To add a webhook or a session as a target:

1. **You** (on any of your computers, or a `full` connection): add the target.

   ```sh
   tenawa alert_targets --action add --kind webhook --value <address> --key <key>
   tenawa alert_targets --action add --kind terminal --value <session id or name>
   ```

   A session's id is in the `ID` column of `tenawa ls`. `--key` is for a receiver that wants one: it is sent as `Authorization: Bearer`, stored, and never shown again. A key needs an `https://` address: with an `http://` address that is not this computer itself, the key would travel unencrypted, and the call is refused. The answer names the target and the kinds it gets. Here the session was given by its name, `boss`, and is stored by its id, `t3`:

   ```text
   $ tenawa alert_targets --action add --kind terminal --value boss
   {
     "created": true,
     "note": "This target gets: needs_you, error. To change that, add it again with the same kind and value and the `kinds` you want (any of: needs_you, error, done, exited).",
     "target": {
       "added_at": "2026-11-19T08:22:15.695699Z",
       "added_by": "cli",
       "has_key": false,
       "kind": "terminal",
       "kinds": [
         "needs_you",
         "error"
       ],
       "last_error": null,
       "last_ok_at": null,
       "target_id": "t_b55f07bd",
       "value_shown": "t3"
     }
   }
   ```

2. **You:** choose the kinds. A new target gets `needs_you` and `error` only. For others, add it again with the same kind and value, and give the option `--kinds` once for each kind you want: `--kinds needs_you --kinds error --kinds done`.
3. **You:** send a test message: `tenawa alert_targets --action test --target_id <target_id>`. The answer is `{target_id, ok}`, with `error` when it failed.

A new target gets the alerts that are made after it was added. A session that is already waiting at that moment is not told to it: look once with `tenawa my_turn` after you add a target.

To see the targets: `tenawa alert_targets --action list`. To remove one: `tenawa alert_targets --action remove --target_id <target_id>`.

What a `terminal` target does not get:

- alerts about itself;
- `done` and `exited` of a session that is itself a `terminal` target (two directing agents would wake each other in turns);
- anything while it waits for an answer itself, or when it reports no state.

It is removed when its session ends.

Every alert typed into a `terminal` target is a message to that agent: it takes a turn for each one. Choose its kinds with that in mind.

If a webhook does not arrive, `list` shows why in `last_error`: `refused`, `http_4xx`, `http_5xx`, `timeout`, `unreachable`, `blocked`, `gone` or `failed`. `tenawa status` shows it too: on its `Alert targets` line, a target whose last delivery failed has `last delivery failed: refused` (or another of these words) behind it, until a delivery arrives again. `needs_you` and `error` are sent again until they arrive or the session leaves that state; `done` and `exited` are tried three times.

## See the sessions tenawa opens in the Herdr app

If the Herdr app runs the engine on your computer (`tenawa status` says `engine_start: external`), a session that tenawa opens (`start_session`, `open_terminal`, `new_project`, `new_branch`) carries the label `herdr.space` = `tenawa`. The app lists a terminal with that label as a tab in a space whose id is `tenawa`, also though it did not start the terminal. **Seen once, on 2026-12-14, on two Macs:** a test shell opened on the main computer showed in the Herdr app of the joined Mac, asked through the app's own listing command, as one new space with the id `tenawa` (the app named it after the folder of the session, not `tenawa`) and one tab holding that terminal, and the space was gone from that listing within 4 seconds after `end_session`. Not seen: the app's window with eyes, the app on the computer the session ran on, a session opened on the same computer whose app is asked, a start that fails once the app keeps the terminal, an engine restart. Only sessions that start after the label is on get it; sessions that already ran before the install, and terminal windows that capture turned into sessions, do not, and are not shown.

- Closing that tab, or the space, in the app ends the session. That is the app's rule; closing it was not tried.
- Hiding a session hides it from connections and alerts, not from your own app: a hidden session that tenawa opened still shows in the app.
- To switch it on or off whatever `engine_start` says, set `herdr_show_opened = true` or `false` in `settings.toml` (see [the settings file](tools.md#the-settings-file)). With `external` chosen on a computer that has no Herdr app, the label is there and does nothing.
- A terminal that was started only to show another one in the app (`hc attach`, a viewing pane) is not a session and is in no list. If you start a program in such a pane later, tenawa does not see it and sends no alert: open a new pane to work in.

## Join a second computer

Joining puts the sessions of another computer into the same list.

**Joining is a decision about trust in both directions.** The main computer can run anything on the joined computer, and whoever uses the joined computer's command line can do everything on every computer. Join only computers that are yours.

Tried for real once, on 2026-11-21, between two Macs with the same build, through the main computer's outside address (a Tailscale Funnel: first on port 8443, then under a path on port 443). `tenawa join` on the joined computer printed a confirmation number and waited. On the main computer `tenawa pending` held exactly one request: a join request with the joined computer's name, that number and the sentence 「승인하면 그 컴퓨터가 모든 컴퓨터에서 무엇이든 할 수 있고, 이 컴퓨터도 그 컴퓨터에서 무엇이든 할 수 있습니다.」 (approving lets that computer do everything on every computer, and this one do everything on it). `tenawa approve <number> --join`, run over SSH without a terminal, answered 「승인했습니다: 컴퓨터 "…" 이(가) 합류했습니다 … 스스로 연결합니다.」, and the join command on the other computer ended by itself with 「합류했습니다: 이 컴퓨터는 대표 컴퓨터 `…` 아래의 `…` 입니다. 서비스가 스스로 연결합니다.」. From then on `tenawa ls` on either Mac listed the sessions of both (201: 166 of the main computer and 35 of the joined one), and the joined computer's captured sessions were still there. From ChatGPT, through the main computer, a test session on the joined computer was started, read, typed into and ended. Through the main computer those calls took 1.2 to 6.4 seconds, where the joined computer's own record of the same calls shows 0.05 to 0.7 seconds, and one `look` failed with `host_unavailable` without reaching the joined computer; why was not found.

Before you start: tenawa is installed and its service runs on both computers, and the main computer has an `https://` outside address. On the second computer, `tenawa setup --role member --main-address <main computer's outside address>` does the preparation and ends with the `tenawa join` command of step 1; setup itself does not join. The role is written to the settings only when the join is approved: until then `tenawa status` on that computer shows `Role: none`.

1. **You, on the second computer:** run `tenawa join <main computer's outside address>`. To give the computer another name than its own, add `--host <name>`. The command prints a confirmation number and the time until which it waits:

   ```text
   Confirmation number: 052-214
   On the main computer run: tenawa approve 052-214
   Waiting for the approval (until 2026-11-19 17:37:19 +09:00) ...
   ```

2. **You, on the main computer:** run `tenawa approve <number>` in a terminal, with the number you read on the second computer. The command shows the request, says what a join grants, and asks. Only the word `yes` approves. Any other answer approves nothing, and the request keeps waiting.

   ```text
   $ tenawa approve 052-214
   Join request: another computer asks to join this one (052-214)
     Computer  mb
     Approving lets that computer do everything on every computer, and this one do everything on it.
   Once it has joined, the computer "mb" sees and steers every session on every computer of yours, hidden ones included, with nothing redacted. Type yes to approve this join; anything else approves nothing: yes
   Approved: the computer "mb" is joined (connection c_ce6865d8). It connects by itself.
   ```

   No level is asked: a joined computer has none. Where nobody can be asked (an agent runs the command, or `--json` is given), the approval itself has to say that it is a join: `tenawa approve <number> --join`. To refuse instead: `tenawa deny <number>`.
3. **The second computer** prints the line that it has joined, with its name and the main computer's. Its service connects by itself; nothing has to be restarted.

   ```text
   Joined: this computer is `mb` under the main computer `studio`. The service connects by itself.
   ```

   In these samples `mb` and `studio` are the names of the test's two computers.
4. **You, on the main computer:** `tenawa status` now has a line `Joined computers`, and `tenawa ls` shows the sessions of the other computer with ids like `<host>/t5`.

To undo: `tenawa leave` on the joined computer, or `tenawa connections revoke <id>` on the main computer. `tenawa uninstall` on a joined computer leaves the main computer first.

Once a computer is joined, requests are still approved, keys issued and connections managed on the main computer only, and outside callers still connect only there.

**Upgrade the computers you join together.** The messages between the computers carry no version mark, and tenawa does not promise that computers of different versions understand each other. One thing is kept for files. A joined computer says in the question it keeps asking (the word `files1`) that it can carry files, and the main computer hands it an order about a file only in the answer to a question that says so. When a joined computer does not say it (it runs an earlier version, or its file module is not ready), the main computer answers `file_link` for a session of that computer with `unsupported` (``The computer "mb" does not say that it can carry files (it runs an earlier version, or is not ready yet); nothing was sent to it.``) and sends it nothing; before it has heard that computer's question since the computer connected, the answer is `host_unavailable`. If the main computer is the one that runs an earlier version, `file_link` for a session of a joined computer is answered by that program: `unsupported` (``Files of a session on another computer are not available yet.``). Tried once, in an isolated space on one computer, with a program built from the commit before file links reached joined computers: in both pairs the line came up, `look` at a session of the joined computer worked through the main computer's address, and `file_link` was answered `unsupported` as above, and a thread of the test asked the older joined computer's own `status`, again and again, from before the first `file_link` to the end of an eight-second pause, and every answer said that it reaches the main computer (the test is skipped unless the older program is named, so a normal check does not run it). Not tried: two real computers, a version older than that, and a real older computer that is handed an order about a file by an unchanged main computer (the main computer is built not to hand it one). Tried with a main computer changed for the test so that it did hand one: in 7 runs with the asking the older computer's line was seen down for a moment (and back by itself) in 7; one earlier run, before the asking was added, saw nothing (by its code, an older computer loses an answer that holds an order it does not know).

### If a step fails

Run `tenawa doctor` first, on the second computer and on the main computer: it says what is broken and how to fix it, and a joined computer that is not connected is one of the things it reports.

| What you see | Why | What to do |
|---|---|---|
| `tenawa join` refuses the address | Only an encrypted address (`https://`) is taken. | Use the main computer's outside address. |
| The certificate of the main address is not trusted | It comes from a certificate authority of your own. | `tenawa join ... --ca-file <PEM file>`. Checking the certificate cannot be switched off. |
| `A computer named "..." is joined already; nothing was approved.` | Names are unique, and letter case does not count. | Join again with `--host <another name>`. |
| `the request ran out before anybody approved it` | Nobody approved in time. | Run `tenawa join` again. |
| `Request 052-214 is a request to join, and nothing was approved. ... To approve it, say that it is a join: ...` | `tenawa approve` had nobody to ask: it ran without a terminal, or with `--json`. | Run it in a terminal and answer `yes`, or add `--join`. |
| `the join was not confirmed, so nothing was approved (request 052-214 still waits; ...)` | The answer to the question was not `yes`. | Run `tenawa approve <number>` again. |
| ``A computer that joins has no level: approve it without `level`.`` | `--level` was given for a request to join. Nothing was approved. | Leave `--level` out. |
| `Too many requests to join are waiting or were made; try again in 60 s.` | Three requests to join can wait at once, and at most six can be opened in a minute. Anyone who reaches the outside address can fill them. | On the main computer, look with `tenawa pending` and refuse the ones that are not yours with `tenawa deny <number>`. Then run `tenawa join` again. |
| `tenawa leave` says the main computer could not be told | The main computer was out of reach. The computer has left all the same. | On the main computer: `tenawa connections`, then `tenawa connections revoke <id>`. |
| After the main computer's outside address changed, `tenawa leave` on the joined computer says 「대표 컴퓨터에 알리지 못했습니다. 대표 컴퓨터에서 이 컴퓨터의 연결을 직접 끊으세요 …」, and a new `tenawa join` is refused with `A computer named "…" is there already; join under another name …`. For a while the main computer's `tenawa status` still says 「합류한 컴퓨터: … (연결됨)」 | Seen on 2026-11-21, when the main computer's address was moved from an address on port 8443 to an address under a path: the joined computer's line still went to the old address, and the main computer's row for that computer stayed. The status line, seen between the change of the address and the leaving of the joined computer (36 seconds), still said connected, and that connection had last been used 39 seconds before the address changed. Whether it said so throughout, and why, was not measured. | In this order, as it was done: `tenawa leave` on the joined computer; on the main computer `tenawa connections`, then `tenawa connections revoke <id>` for that computer's row; on the joined computer `tenawa join <new address> --host <the same name>`; on the main computer `tenawa approve <number> --join`. |
| You want another name for a joined computer | The name is fixed when joining. | `tenawa leave`, then join again with `--host`. |

## The engine cannot find the agent's program

**What you see.** A start of an agent, from a chat app or with `tenawa start_session`, fails with `engine_error` and a sentence that tenawa writes itself (not the engine), for example ``cannot start `claude`: no program of that name is on the search path.`` (seen on 2026-11-21 on a second Mac, where the Claude Code program stood in a folder that only the owner's shell start-up file adds). `tenawa doctor` shows its `start_session` check as `?` with the error code of the last start that failed; it cannot say why, because the call history holds no reason.

**Why.** A definition names the program without a folder (the built-in `claude` and `codex` do) and the engine looks for it on its own search path, which is the environment of whoever started the engine. tenawa starts such a program through `/usr/bin/env` and watches that for a moment: when it ends at once with exit code 127 (no program of that name is on the search path) or 126 (what the search path has under that name cannot be run), tenawa ends the terminal it opened and answers with the sentence above, or with ``cannot start `<program>`: what the search path has under that name cannot be run.`` Where something else starts the engine (`engine_start` is `external`, such as the Herdr app), tenawa does not set that environment.

**The fix by hand,** as it was done on 2026-11-21:

1. Find the program's full path.
2. Make a definition file with a NEW name that holds that path as its `command`. The built-in names `claude` and `codex` cannot be redefined, so the new name cannot be one of them. Put it as `<new name>.toml` into the folder `agents` of tenawa's config folder (`~/.config/tenawa/agents/` unless it was moved). The keys are in [tools.md](tools.md#agent-definition-files); the file below is composed from that table and the built-in `claude` definition, and was not run as it stands (`tenawa agents` is how you check it):

   ```toml
   name = "claude-here"
   programs = ["claude"]
   interpreters = ["node"]
   command = ["<the full path of the program>"]
   prompt_args = ["--", "{prompt}"]
   prompt_at_start = "several_words"
   subcommands = [
       "agents", "attach", "auth", "auto-mode", "doctor", "gateway", "import", "install", "logs", "mcp",
       "plugin", "plugins", "purge", "respawn", "rm", "setup-token", "stop", "kill", "ultrareview", "update",
       "upgrade", "help",
   ]
   bypass_args = ["--dangerously-skip-permissions"]
   limits = "claude"

   [history]
   path = "~/.claude/projects"
   format = "claude"
   ```

   Keep `prompt_at_start` and `subcommands` as the built-in has them. Claude Code runs a prompt that is exactly the name of one of its subcommands, also behind `--`; with these two keys only a prompt that cannot be read as a command name is handed over at the start, and for any other the result says `prompt_sent: false`.

3. `tenawa agents` lists the definitions that were read and the files that were skipped, with the reason.
4. Make it the default: `tenawa setup --default-agent claude-here` (use the name you chose). A start that names no agent then uses it, and so do the chat apps that name none.

A call that names `claude` itself still fails the same way on that computer. Whether tenawa should let a definition set where the program is, or let a definition override a built-in name, is not decided.
