# tenawa

**쓰던 챗 앱에서 내 코딩 에이전트들을 보고 조종합니다.**

Claude Code 나 Codex 같은 코딩 에이전트는 내가 필요해지면 터미널 창 안에서 멈춰 기다립니다. 멈췄다는 사실은 그 창에서만 보이고, 답도 그 창에서만 할 수 있습니다. tenawa 가 있으면 ChatGPT·Claude·Grok 같은 챗 앱이 그 터미널들을 보고, 내가 채팅으로 시키는 대로 답을 넣습니다. 내 컴퓨터에서 내가 승인하기 전에는 아무것도 연결되지 않고, 읽기만 허락할지 전부 허락할지도 내가 고릅니다.

![ChatGPT 에서 「내 에이전트들 어때?」라고 묻자 에이전트 여섯의 상태가 표로 나오고, 기다리는 에이전트의 물음에 채팅에서 답하는 장면](guide/media/ask-in-chat.gif)

맥·리눅스용 · 버전 0.1.0 · 지금은 소스에서 직접 빌드합니다 · Apache 2.0 오픈소스 · English: [README.md](README.md)

## 채팅에서 이렇게 씁니다

| 챗 앱에 하는 말 | tenawa 가 하는 일 |
|---|---|
| 「내 에이전트들 어때?」 | 터미널마다 지금 상태(일하는 중, 답을 기다림, 오류, 끝남)를 보여 줍니다. 컴퓨터가 여러 대면 한데 모아 보여 줍니다 |
| 「그 수정 승인해.」 | 기다리는 에이전트의 화면을 읽고, 내가 말한 선택지를 골라 줍니다 |
| 「에이전트 하나 더 띄워서 사이트의 끊어진 링크를 확인하게 해.」 | 내가 말한 폴더에서 새 에이전트를 시작하고 지시를 넘깁니다 |
| 「지켜보다가 누가 나를 찾으면 알려 줘.」 | 열어 둔 대화에서는 앱이 기다렸다가, 에이전트가 답을 기다리기 시작하면 알려 줍니다 |

**봇이 먼저 묻기도 합니다.** 알림을 웹훅으로 받는 봇이 내가 묻기 전에 먼저 묻는 모습을 그린 장면입니다(Grok Bot).

![봇이 「landing-page 에이전트가 묻습니다: 새 제목은 무엇을 앞세울까요?」라고 먼저 묻고, Speed 를 고르자 터미널의 에이전트가 이어 가는 장면](guide/media/bot-asks-first.gif)

**음성 대화 화면에서도 같습니다.** 「Speed.」, 「Yes.」라는 답이 tenawa 를 거쳐 터미널에 들어갑니다.

![음성 대화 화면에서 「Speed.」, 「Yes.」라고 답하자 터미널의 에이전트가 수정을 마치는 장면](guide/media/by-voice.gif)

세 장면은 소개 영상에서 가져왔습니다. 터미널의 글은 실제 Claude Code 세션을 녹화한 것이고, 채팅 화면은 실제 앱을 본떠 다시 그렸으며, 기다리는 시간은 줄였습니다. 음성 장면의 문장은 촬영할 때 글로 넣었고, 말로 한 문장은 아직 확인하지 못했습니다.

보는 일은 `view` 연결로 되고, 답을 넣거나 에이전트를 띄우는 일은 `full` 연결에서만 됩니다. tenawa 가 챗 앱을 깨우지는 못합니다. 챗 앱은 내가 물을 때와 열어 둔 대화에서 기다리는 동안에만 봅니다. 대화를 닫아 두고도 알림을 받으려면 웹훅(알림을 받도록 내가 정해 둔 웹 주소)으로 보내게 합니다.

같은 컴퓨터에서 도는 다른 에이전트도 같은 일을 하고, 터미널 명령(`tenawa <도구 이름>`)으로도 됩니다. 목록은 [guide/tools.md](guide/tools.md)(영어)에 있습니다.

## 연결은 내가 정합니다

- **바깥에서 오는 요청은 승인 전에는 하나도 연결되지 않습니다.** 챗 앱이 연결을 요청하면 앱이 연 페이지에 확인 번호가 나옵니다. 내 컴퓨터에서 그 번호를 승인해야 연결이 생깁니다. 주소를 아는 누구나 요청은 할 수 있지만, 내가 승인한 연결이 없는 요청은 거절됩니다.
- **어디까지 허락할지 내가 고릅니다.** `view` 는 읽기만 하고, `full` 은 전부 합니다. 기본값은 없고, 나중에 바꾸거나 끊을 수 있습니다.
- **내 컴퓨터에서 돕니다.** tenawa 가 운영하는 서버는 없고, 저장은 그 컴퓨터의 파일뿐입니다.

알고 시작할 것이 셋 있습니다. `full` 연결은 내 컴퓨터에서 어떤 명령이든 실행할 수 있고, tenawa 는 명령의 내용을 보고 거르지 않습니다. 연결한 챗 앱은 터미널 화면의 글을 받습니다(비밀값처럼 생긴 글자는 가리지만 놓치는 것이 있습니다). 챗 앱에 주는 주소는 Tailscale 이나 Cloudflare 의 터널이 내 컴퓨터로 이어 주는 주소이고, 인터넷에 공개되어 있습니다. 전체는 [한계](guide/overview.ko.md#바깥-주소를-열기-전에-알아야-할-한계)에 있습니다.

## 시작하기

먼저 있어야 하는 것: Rust 도구 모음([rustup](https://www.rust-lang.org/tools/install)). 챗 앱을 연결하려면 Tailscale 이나 Cloudflare 의 계정과 프로그램도 필요합니다([바깥 주소 마련하기](guide/connect.ko.md#바깥-주소-마련하기)). 둘은 내 컴퓨터에 `https://` 주소를 붙여 주는 터널 서비스입니다.

```sh
git clone https://github.com/Rayul0325/tenawa.git && cd tenawa
cargo build --release --locked -p tenawa
cp target/release/tenawa ~/.local/bin/   # PATH 에 있는 폴더 어디든

tenawa setup     # 1. 준비: 네 가지를 묻고, 한 일과 되돌리는 법을 보여 줍니다
tenawa doctor    # 2. 확인: 되는 것과 고칠 것을 말합니다
tenawa connect   # 3. 연결: 챗 앱에 넣을 주소를 보여 주고, 앱이 띄운 번호와 허락할 범위를 묻습니다
```

1. `tenawa setup` 이 묻는 네 가지는 이 컴퓨터가 첫 컴퓨터인지, 챗 앱에 줄 주소를 만들지, 새 터미널 창을 tenawa 가 볼 수 있게 열지, 챗 앱이 에이전트를 띄울 때 권한을 묻게 할지입니다.
2. `tenawa connect` 가 보여 준 주소를 챗 앱의 사용자 지정 커넥터(MCP 서버)에 넣습니다. 앱이 번호가 적힌 페이지를 열면 그 번호를 터미널에 치고 `view` 나 `full` 을 고릅니다. 앱마다 메뉴 위치는 [guide/connect.ko.md](guide/connect.ko.md)에 있습니다.
3. 챗 앱에서 「내 에이전트들 어때?」라고 물어봅니다.

같은 컴퓨터의 에이전트만 쓸 거라면 주소도 승인도 필요 없습니다. 내 계정에서 도는 프로그램은 어차피 내 터미널에 직접 닿을 수 있기 때문입니다. Claude Code 라면 `claude mcp add tenawa -- tenawa mcp` 한 줄입니다.

설치를 코딩 에이전트에게 맡기려면 이 문장을 그대로 줍니다.

> `https://github.com/Rayul0325/tenawa` 에서 소스를 받아 그 안의 `guide/install.md` 를 한 단계씩 따라 이 컴퓨터에 tenawa 를 설치해 줘. 그 안내가 주인이 정한다고 한 곳(주인은 나야)마다 넘어가기 전에 나에게 먼저 물어봐 줘.

`tenawa setup` 이 만든 것은 `tenawa uninstall` 이 걷어 냅니다. 걸음마다의 설명은 [guide/setup.ko.md](guide/setup.ko.md)에 있습니다.

## 지금 상태

- 맥과 리눅스에서 돕니다. 윈도우에서는 만들어 두었고, 그 일부를 깃허브 윈도우 실행기의 검사 작업에서 돌려 보았습니다(사람의 컴퓨터는 아닙니다). 만든 것: 창을 열어 둔 채 도는 `tenawa serve` 와, 명령줄에서 읽기만 하는 도구(`overview`, `look`, `my_turn`, `whats_new`, `history`, `find_conversations`, `engine_functions`)와 `hide`, `unhide` 를, 사람이 보통 창에서 켠 엔진에 대해 쓰도록 만들었습니다(엔진은 사람이 손으로 켜야 하고 설치 프로그램은 없습니다). stdio(`tenawa mcp`)로는 그 읽는 도구만 목록에 나오고, 목록에 없는 도구를 이름으로 부르면 `unsupported` 로 거절됩니다. Windows 가 엔진의 파이프를 열어 주지 않으면(접근 거부) `tenawa doctor` 가 그렇게 말하고, 보통 권한에서는 가능성이 큰 까닭으로 관리자 창에서 켠 엔진을 듭니다. 그 엔진을 끄고 보통 창에서 다시 켜면 됩니다. 깃허브 윈도우 실행기의 검사 작업에서 돌려 본 것(실행 50100158028, 2026-12-18)은 사람이 아니라 시험 틀이 보통 수준으로 켠 엔진에 대한 것입니다: 보통 무결성의 `serve`, `status`, `overview`, `look`, `hide`·`unhide`, stdio 로 바꾸는 도구가 거절되는 것, stdio 의 도구 일곱 목록과 그 `look`, `doctor`(이것만 시험 틀이 높은 수준으로 켠 엔진에 대해서). 자세히: 진짜 서비스가 자기 파이프로 `status` 에 답했고 `overview`·`look` 이 세션의 `42` 를 보였고, `hide`·`unhide` 가 되었고, 파이프는 그 계정만의 것이었고, 두 번째 `serve` 는 잘 끝나(종료 코드 0) 이미 서비스가 돌고 있다고 말했고 첫 서비스는 계속 돌았고, 원격 클라이언트는 거절됐고, CTRL+BREAK 로 서비스가 끝났고, TCP·UDP 로 듣는 것은 없었고, 관리자 창의 `serve` 는 거절됐고, `tenawa mcp` 는 읽는 도구 일곱을 목록에 냈고 `look` 이 `42` 를 보였고 이름으로 부른 바꾸는 도구는 화면이 그대로인 채 `unsupported` 로 거절됐고, 보통 무결성의 `doctor` 는 관리자 창에서 켠 엔진을 까닭으로 말했습니다. 거기서 돌리지 않은 것: `whats_new`, `history`, `find_conversations`, `engine_functions`, 그리고 서비스가 없을 때의 답을 넘는 `my_turn`. 두 번째 실행(실행 50113806096, 2026-12-18. 같은 종류의 실행기, 엔진은 시험 틀이 켠 것)에서는 이것도 보았습니다: 높은 무결성의 명령줄이 보통 무결성의 서비스와 말했고(`status` 는 돈다고 했고 `overview` 는 세션을 목록에 냈습니다), 명령줄을 거친 `say` 와 `press` 는 화면이 그대로인 채 `unsupported` 로 거절됐습니다(`press` 에는 `look` 의 화면 표식을 주었습니다). 세 번째 실행(실행 50120745509, 2026-12-18)에서는 입력이 닫힐 때 stdio 서버가 0 으로 끝나는 것도 보았습니다(실행 50100158028 에서 30초 뒤에도 돌고 있던 것은 시험이 파이프의 자기 쪽을 닫은 방식의 결함이었습니다). 그 밖의 것은 「윈도우에서는 아직 지원하지 않는다」고 답하거나, 윈도우의 서비스에 없는 바깥 입구의 일이라고 답합니다: 세션을 바꾸는 도구도, 준비·제거·자동 시작도, 바깥 주소도, 알림도, 붙잡기도, 컴퓨터 합류도 없고, 엔진을 대신 켜 주지도 않습니다. 관리자 창에서는 서비스가 거절되고, 관리자 창에서 켠 엔진은 열 수 없습니다. 릴리스, 패키지, 설치 스크립트는 없습니다: 직접 빌드해야 합니다. 윈도우 11 컴퓨터의 WSL2 안에서 리눅스용 빌드를 한 번 돌렸습니다([guide/setup.ko.md](guide/setup.ko.md#윈도우에서-wsl-안에서)).
- 실제로 써 본 곳은 맥뿐입니다(세 대). 실제 Claude·ChatGPT·Grok Bot 앱을 Tailscale 주소로 연결해 보았습니다. Cloudflare 주소로는 연결된 적이 없습니다. 임시 터널로는 Claude 가 붙지 못했고, 내 도메인의 터널은 해 보지 못했습니다.
- 리눅스에서는 자동 시험과, 깃허브가 빌려주는 일회용 시험 컴퓨터에서 한 설치·준비·제거, 그리고 윈도우 11 컴퓨터 한 대의 WSL2 안에서 한 번 한 설치·준비·첫 세션·제거만 돌았습니다.
- Claude Code, Codex, Antigravity CLI, Grok Build 는 자기 상태(일하는 중, 기다림, 끝남)를 알립니다. OpenCode 와 Cursor 의 터미널 에이전트는 띄우고 지시할 수 있지만 상태를 알리지 않습니다(OpenCode 는 플러그인을 두면 알립니다). Devin CLI, Gemini CLI, Qwen Code, Kiro CLI, GitHub Copilot CLI, Goose, Amp, Aider 는 도움말에서 읽은 옵션으로 띄우고 지시하며, 2026-12-17 에 시험용 공간에서 한 번씩 진짜로 띄워 보았습니다. Cline CLI, Crush, Droid, Kilo Code CLI, Mistral Vibe, Augment CLI, Continue CLI, pi 도 도움말에서 읽은 옵션으로 띄우고 지시하지만 진짜로 띄워 본 적은 없습니다. Devin CLI 는 자기 상태를 알렸고 Qwen Code 0.30.3 도 알렸습니다(0.22.0 과 Gemini CLI 는 알리지 않았습니다). 나머지는 로그인하지 않은 채여서 첫 질문(폴더 신뢰, 로그인, 동의)까지만 보았으므로, 그 상태와 지시 글에 대한 반응은 아무것도 주장하지 않습니다. 이 프로그램들 가운데 여럿은 첫 지시 글을 받기 전에 그런 질문을 먼저 합니다.

날짜별로 해 본 것과 해 보지 못한 것은 [guide/tried.ko.md](guide/tried.ko.md)에 있습니다.

## 문서

| 문서 | 내용 |
|---|---|
| [guide/overview.ko.md](guide/overview.ko.md) | 할 수 있는 일, 구성, 한계 |
| [guide/setup.ko.md](guide/setup.ko.md) | 설치, `tenawa setup` 이 묻는 것, 확인, 걷어 내기 |
| [guide/connect.ko.md](guide/connect.ko.md) | 챗 앱, 에이전트, 열쇠, 알림 보낼 곳, 두 번째 컴퓨터를 연결하는 법 |
| [guide/security.ko.md](guide/security.ko.md) | 무엇이 보호되고 무엇이 보호되지 않는지 |
| [guide/tried.ko.md](guide/tried.ko.md) | 실제로 해 본 것과 해 보지 못한 것 |
| [guide/tools.md](guide/tools.md) | 찾아보기(영어): 도구, 오류 코드, 명령, 설정, 파일 |
| [guide/install.md](guide/install.md) · [guide/agent-guide.md](guide/agent-guide.md) | 에이전트가 읽는 글(영어): 설치를 맡았을 때, tenawa 를 쓸 때 |
| [CHANGELOG.ko.md](CHANGELOG.ko.md) | 버전마다 바뀐 것 |

## 기여와 라이선스

빌드하고 검사하고 변경을 제안하는 법은 [CONTRIBUTING.ko.md](CONTRIBUTING.ko.md)에, 취약점을 비공개로 신고하는 법은 [SECURITY.ko.md](SECURITY.ko.md)에 있습니다.

Apache 2.0 입니다([LICENSE](LICENSE)). tenawa 가 쓰는 패키지들의 라이선스는 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)에 있습니다.
