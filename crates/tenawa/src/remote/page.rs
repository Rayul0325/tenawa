//! The pages a person's browser sees: during a login, and for a file link.
//!
//! Plain HTML that carries everything it needs: no script (but the one of the
//! upload page), and no font, image or style sheet from anywhere else. A page of the login never asks
//! for a password and never approves anything: it shows the confirmation
//! number, says what to run on the computer that runs tenawa, and looks
//! again by itself every few seconds until the person there has decided.
//! (These pages of the login have no form and no script, and
//! `every_page_is_self_contained_and_asks_for_nothing` keeps it so.) The
//! pages of a file link ([`download`], [`upload`], [`link_gone`]) are the only
//! pages with a form or a script, and the entrance gives them headers of their
//! own. The page of an upload has the one script that exists in this program
//! ([`upload`]): fixed text, in the page and in the script, and nothing of the
//! request is put into either; its headers allow that script by its hash.
//!
//! Every word that came from outside (the app's name) is cleaned before it
//! is shown ([`clean_name`]) and escaped where it is put into the page.

use super::approvals::Outcome;
use super::limits::{MAX_FILE_BYTES, MAX_NAME_CHARS};
use crate::lang::Lang;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

/// How often the waiting page looks again, in seconds.
pub const LOOK_AGAIN_S: u32 = 3;

/// The name of an app that gave none (or none that can be shown).
pub const NAMELESS_APP: &str = "unnamed app";

/// Whether `c` may be part of a name that is shown or saved: not a control
/// character, not a mark that turns a name around (direction controls), not
/// a mark that cannot be seen (zero-width). The one list of what is left
/// out: the page and the header of a download both use it.
pub fn is_shown(c: char) -> bool {
    !c.is_control()
        && !matches!(
            u32::from(c),
            0x061C | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB
        )
}

/// `name` without the characters that [`is_shown`] leaves out, and nothing
/// else changed (blanks and length stay): for a name that is saved.
pub fn without_marks(name: &str) -> String {
    name.chars().filter(|c| is_shown(*c)).collect()
}

/// A name from outside as it may be shown to a person: no control
/// characters, no line breaks, no direction marks, runs of blanks as one,
/// at most [`MAX_NAME_CHARS`] characters. `None` when nothing is left.
pub fn clean_name(name: &str) -> Option<String> {
    let kept: String =
        name.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| is_shown(*c)).collect();
    let cleaned: String = kept.split(' ').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    let bounded: String = cleaned.chars().take(MAX_NAME_CHARS).collect();
    let bounded = bounded.trim_end().to_string();
    (!bounded.is_empty()).then_some(bounded)
}

/// `text` with the characters that mean something in HTML written out.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

const STYLE: &str = "body{font-family:system-ui,sans-serif;max-width:34rem;margin:3rem auto;padding:0 1rem;\
line-height:1.5;color:#1c1c1c;background:#fafafa}h1{font-size:1.3rem}\
.number{font-size:2.6rem;font-weight:700;letter-spacing:.12em;margin:1rem 0}\
code{background:#ececec;padding:.15rem .4rem;border-radius:.25rem}.quiet{color:#5c5c5c;font-size:.9rem}\
button{font:inherit;padding:.6rem 1.4rem;margin:1rem 0}.file{font-size:1.2rem;font-weight:700;word-break:break-all}";

/// One whole page. `head` is put into the head as it is; `body` is the
/// finished inside of the body.
fn document(lang: Lang, title: &str, head: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
         <meta name=\"robots\" content=\"noindex\">\n{head}<title>{}</title>\n<style>{STYLE}</style>\n</head>\n\
         <body>\n{body}\n</body>\n</html>\n",
        lang.pick("en", "ko"),
        escape(title)
    )
}

/// The page that shows the confirmation number and waits. `look_again` is
/// the address of this same page; `minutes` is how long the request still
/// waits.
pub fn waiting(lang: Lang, app: &str, number: &str, look_again: &str, minutes: i64) -> String {
    let (app, number, look_again) = (escape(app), escape(number), escape(look_again));
    let head = format!("<meta http-equiv=\"refresh\" content=\"{LOOK_AGAIN_S};url={look_again}\">\n");
    let body = match lang {
        Lang::En => format!(
            "<h1>Confirm this connection on your computer</h1>\n\
             <p>The app <strong>{app}</strong> asks to connect to tenawa. Nothing is allowed yet.</p>\n\
             <p>Your confirmation number:</p>\n<p class=\"number\">{number}</p>\n\
             <p>On the computer that runs tenawa, run:</p>\n<p><code>tenawa approve {number}</code></p>\n\
             <p>It shows who is asking and lets you choose what the app may do \
             (<code>view</code>: read only, <code>full</code>: everything). \
             An agent on that computer can run it for you: tell it the number and the level you choose. \
             To refuse, run <code>tenawa deny {number}</code>.</p>\n\
             <p class=\"quiet\">This page asks for no password and continues by itself once you have decided. \
             The request waits for about {minutes} more minute(s). \
             <a href=\"{look_again}\">Look again now</a>.</p>"
        ),
        Lang::Ko => format!(
            "<h1>내 컴퓨터에서 이 연결을 확인하세요</h1>\n\
             <p><strong>{app}</strong> 앱이 tenawa 에 연결하려고 합니다. 아직 아무것도 허락되지 않았습니다.</p>\n\
             <p>확인 번호:</p>\n<p class=\"number\">{number}</p>\n\
             <p>tenawa 가 도는 컴퓨터에서 다음을 실행하세요:</p>\n<p><code>tenawa approve {number}</code></p>\n\
             <p>누가 요청했는지 보여 주고, 그 앱이 할 수 있는 일을 고르게 합니다 \
             (<code>view</code>: 읽기만, <code>full</code>: 전부). \
             그 컴퓨터의 에이전트에게 번호와 고른 단계를 알려 주고 대신 실행하게 해도 됩니다. \
             거절하려면 <code>tenawa deny {number}</code> 를 실행하세요.</p>\n\
             <p class=\"quiet\">이 페이지는 비밀번호를 묻지 않으며, 결정하면 저절로 넘어갑니다. \
             요청은 약 {minutes}분 더 기다립니다. \
             <a href=\"{look_again}\">지금 다시 확인</a>.</p>"
        ),
    };
    document(lang, lang.pick("tenawa: confirm this connection", "tenawa: 연결 확인"), &head, &body)
}

/// A page with a heading and one paragraph.
fn notice(lang: Lang, heading: &str, text: &str) -> String {
    let body = format!("<h1>{}</h1>\n<p>{}</p>", escape(heading), escape(text));
    document(lang, &format!("tenawa: {heading}"), "", &body)
}

/// The page of a request that was decided and has sent this page on before.
pub fn left(lang: Lang, outcome: Outcome) -> String {
    match outcome {
        Outcome::Approved => notice(
            lang,
            lang.pick("This request was approved", "이 요청은 승인되었습니다"),
            lang.pick(
                "This page has done its part and can be closed. If the app did not connect, start the connection again in the app.",
                "이 페이지는 할 일을 마쳤으니 닫아도 됩니다. 앱이 연결되지 않았다면 앱에서 연결을 다시 시작하세요.",
            ),
        ),
        Outcome::Denied => notice(
            lang,
            lang.pick("This request was refused", "이 요청은 거절되었습니다"),
            lang.pick("Nothing was allowed. This page can be closed.", "아무것도 허락되지 않았습니다. 이 페이지는 닫아도 됩니다."),
        ),
    }
}

/// The page for a ticket no request waits under (any more).
pub fn gone(lang: Lang) -> String {
    notice(
        lang,
        lang.pick("This request is no longer waiting", "이 요청은 더 이상 기다리고 있지 않습니다"),
        lang.pick(
            "It ran out before it was approved, or it is not known here. Nothing was allowed. Start the connection again in the app.",
            "승인되기 전에 시간이 지났거나 여기서 알지 못하는 요청입니다. 아무것도 허락되지 않았습니다. 앱에서 연결을 다시 시작하세요.",
        ),
    )
}

/// The page for a login that cannot even begin. `why` is tenawa's own
/// sentence, never a word of the request.
pub fn cannot_begin(lang: Lang, why: &str) -> String {
    notice(lang, lang.pick("This connection cannot be started", "이 연결은 시작할 수 없습니다"), why)
}

/// The page when too many requests wait already.
pub fn busy(lang: Lang) -> String {
    notice(
        lang,
        lang.pick("Too many requests are waiting", "기다리는 요청이 너무 많습니다"),
        lang.pick(
            "tenawa takes no more requests until some of the waiting ones are approved, denied or run out. \
             On the computer that runs tenawa, `tenawa pending` shows them. Try again in a few minutes.",
            "기다리는 요청이 승인·거절되거나 시간이 지날 때까지 새 요청을 받지 않습니다. \
             tenawa 가 도는 컴퓨터에서 `tenawa pending` 으로 볼 수 있습니다. 몇 분 뒤에 다시 시도하세요.",
        ),
    )
}

/// The page when the asking app has its share of waiting requests already.
pub fn busy_app(lang: Lang) -> String {
    notice(
        lang,
        lang.pick("This app already has requests waiting", "이 앱의 요청이 이미 기다리고 있습니다"),
        lang.pick(
            "tenawa takes no further request of this app until one of its waiting ones is approved, denied or runs out. \
             On the computer that runs tenawa, `tenawa pending` shows them. Try again in a few minutes.",
            "이 앱의 기다리는 요청이 승인·거절되거나 시간이 지날 때까지 이 앱의 새 요청을 받지 않습니다. \
             tenawa 가 도는 컴퓨터에서 `tenawa pending` 으로 볼 수 있습니다. 몇 분 뒤에 다시 시도하세요.",
        ),
    )
}

/// How a size is told to a person: bytes below a kibibyte, then KiB and MiB
/// with one decimal.
pub fn human_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    // Tenths, rounded down, so that "64.0 MiB" is never shown for less.
    match bytes {
        0..KIB => format!("{bytes} bytes"),
        KIB..MIB => format!("{}.{} KiB", bytes / KIB, bytes % KIB * 10 / KIB),
        _ => format!("{}.{} MiB", bytes / MIB, bytes % MIB * 10 / MIB),
    }
}

/// The name of a file that has none that can be shown.
pub const NAMELESS_FILE: &str = "(no name)";

/// The page of a file link that waits: the file's name and size, and one
/// button that sends the file. `action` is the address of this same link.
/// Opening the page does not use the link up; pressing the button does.
pub fn download(lang: Lang, name: &str, size: u64, action: &str) -> String {
    let shown = escape(&clean_name(name).unwrap_or_else(|| NAMELESS_FILE.to_string()));
    let (size, action) = (escape(&human_size(size)), escape(action));
    let body = match lang {
        Lang::En => format!(
            "<h1>A file from your computer</h1>\n<p class=\"file\">{shown}</p>\n<p>{size}</p>\n\
             <form method=\"post\" action=\"{action}\"><button type=\"submit\">Download</button></form>\n\
             <p class=\"quiet\">The file is sent once, and then this address stops working. \
             Opening this page alone uses nothing up.</p>"
        ),
        Lang::Ko => format!(
            "<h1>내 컴퓨터의 파일</h1>\n<p class=\"file\">{shown}</p>\n<p>{size}</p>\n\
             <form method=\"post\" action=\"{action}\"><button type=\"submit\">받기</button></form>\n\
             <p class=\"quiet\">파일은 한 번만 보내지고, 그 뒤에는 이 주소가 더 이상 동작하지 않습니다. \
             이 페이지를 여는 것만으로는 아무것도 쓰이지 않습니다.</p>"
        ),
    };
    document(lang, lang.pick("tenawa: a file", "tenawa: 파일"), "", &body)
}

/// The page of an upload link that waits, with the hash of its script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadPage {
    /// The whole page.
    pub html: String,
    /// What the headers of this page name as the one script they allow:
    /// `'sha256-<the SHA-256 of the script's text, in base64>'`, quotes
    /// included.
    pub script_source: String,
}

/// The fixed texts of the upload page's script, in one language. They hold
/// no quote, no backslash and no `<`, so that they stand in a script as they
/// are.
struct Said {
    none: &'static str,
    empty: &'static str,
    big: &'static str,
    sending: &'static str,
    done: &'static str,
    bad: &'static str,
    gone: &'static str,
    slow: &'static str,
    busy: &'static str,
    lost: &'static str,
}

const SAID_EN: Said = Said {
    none: "Choose a file first.",
    empty: "That file is empty, so nothing was sent.",
    big: "That file is too large to send, so nothing was sent.",
    sending: "Sending...",
    done: "The file was sent. This page has done its part and can be closed.",
    bad: "The file could not be read, or it is empty. Nothing was saved. This address may have been used; ask for a new one.",
    gone: "This address does not work any more: it ran out, or it was used already. Ask for a new one.",
    slow: "Too many tries with addresses that do not work. Wait a minute and try again.",
    busy: "This computer is receiving as many files as it takes at once. Press the button again in a moment.",
    lost: "The file did not arrive. This address may have been used or run out; ask for a new one.",
};

const SAID_KO: Said = Said {
    none: "먼저 파일을 고르세요.",
    empty: "빈 파일이라서 보내지 않았습니다.",
    big: "파일이 너무 커서 보내지 않았습니다.",
    sending: "보내는 중입니다...",
    done: "파일을 보냈습니다. 이 페이지는 할 일을 마쳤으니 닫아도 됩니다.",
    bad: "파일을 읽지 못했거나 빈 파일입니다. 아무것도 저장되지 않았습니다. 이 주소는 쓰였을 수 있으니 새 주소를 받으세요.",
    gone: "이 주소는 더 이상 동작하지 않습니다. 시간이 지났거나 이미 쓰였습니다. 새 주소를 받으세요.",
    slow: "동작하지 않는 주소로 너무 많이 시도했습니다. 1분 뒤에 다시 시도하세요.",
    busy: "이 컴퓨터가 한꺼번에 받을 수 있는 만큼 받고 있습니다. 잠시 뒤에 단추를 다시 누르세요.",
    lost: "파일이 도착하지 않았습니다. 이 주소는 쓰였거나 시간이 지났을 수 있으니 새 주소를 받으세요.",
};

/// The one script of the upload page. It reads nothing of the request but
/// the address of the page itself (`location`), which it sends to: what the
/// browser loaded is what it sends to. The name goes into `x-file-name`
/// written with `encodeURIComponent`, taken before the button is disabled: a
/// name the browser refuses to write (a lone surrogate) is sent without the
/// header (the file is then saved as `upload`), and the page does not stay at
/// "Sending...". That it refuses an empty file and one
/// over the size the entrance takes is a courtesy: the entrance checks both
/// too, and an answer that comes before the body was read may show as a
/// failed request, not as its status.
fn upload_script(said: &Said) -> String {
    format!(
        "(function(){{\n\
var pick=document.getElementById('pick'),go=document.getElementById('go'),say=document.getElementById('say');\n\
var MAX={MAX_FILE_BYTES};\n\
function show(text){{say.textContent=text;}}\n\
go.addEventListener('click',function(){{\n\
var file=pick.files&&pick.files[0];\n\
if(!file){{show('{none}');return;}}\n\
if(file.size===0){{show('{empty}');return;}}\n\
if(file.size>MAX){{show('{big}');return;}}\n\
var headers={{}};try{{headers['x-file-name']=encodeURIComponent(file.name);}}catch(e){{}}\n\
go.disabled=true;show('{sending}');\n\
fetch(location.pathname+location.search,{{method:'PUT',body:file,headers:headers}}).then(function(answer){{\n\
if(answer.status===201){{show('{done}');return;}}\n\
go.disabled=false;\n\
if(answer.status===400){{show('{bad}');}}\n\
else if(answer.status===404){{show('{gone}');}}\n\
else if(answer.status===413){{show('{big}');}}\n\
else if(answer.status===429){{show('{slow}');}}\n\
else if(answer.status===503&&answer.headers.get('retry-after')){{show('{busy}');}}\n\
else{{show('{lost}');}}\n\
}}).catch(function(){{go.disabled=false;show('{lost}');}});\n\
}});\n\
}})();\n",
        none = said.none,
        empty = said.empty,
        big = said.big,
        sending = said.sending,
        done = said.done,
        bad = said.bad,
        gone = said.gone,
        slow = said.slow,
        busy = said.busy,
        lost = said.lost,
    )
}

/// What a header names to allow exactly this script: `'sha256-…'`.
fn script_source(script: &str) -> String {
    format!("'sha256-{}'", STANDARD.encode(Sha256::digest(script.as_bytes())))
}

/// The page of an upload link that waits: one place to choose a file, one
/// button, and the script that sends the file with `PUT` to the address the
/// page was loaded from. The text is fixed: nothing of the link or the
/// request is in it, and it says nothing of the session, the folder or the
/// computer. Opening the page uses nothing up.
pub fn upload(lang: Lang) -> UploadPage {
    let (script, size) = (
        upload_script(match lang {
            Lang::En => &SAID_EN,
            Lang::Ko => &SAID_KO,
        }),
        human_size(MAX_FILE_BYTES),
    );
    let body = match lang {
        Lang::En => format!(
            "<h1>Send a file to your computer</h1>\n\
             <p>Choose one file (up to {size}) and press the button. It goes to the computer that gave you this address.</p>\n\
             <p><input type=\"file\" id=\"pick\"></p>\n<p><button type=\"button\" id=\"go\">Send</button></p>\n\
             <p id=\"say\" class=\"file\"></p>\n\
             <p class=\"quiet\">The file is sent once, and then this address stops working. \
             Opening this page alone uses nothing up. This page needs a browser that runs its script.</p>\n\
             <script>{script}</script>"
        ),
        Lang::Ko => format!(
            "<h1>내 컴퓨터로 파일 보내기</h1>\n\
             <p>파일 하나(최대 {size})를 고르고 단추를 누르세요. 이 주소를 준 컴퓨터로 갑니다.</p>\n\
             <p><input type=\"file\" id=\"pick\"></p>\n<p><button type=\"button\" id=\"go\">보내기</button></p>\n\
             <p id=\"say\" class=\"file\"></p>\n\
             <p class=\"quiet\">파일은 한 번만 보내지고, 그 뒤에는 이 주소가 더 이상 동작하지 않습니다. \
             이 페이지를 여는 것만으로는 아무것도 쓰이지 않습니다. 이 페이지는 스크립트가 도는 브라우저가 필요합니다.</p>\n\
             <script>{script}</script>"
        ),
    };
    UploadPage {
        html: document(lang, lang.pick("tenawa: send a file", "tenawa: 파일 보내기"), "", &body),
        script_source: script_source(&script),
    }
}

/// The page of an address that opens nothing: it was never made, ran out,
/// was used, or its file is not to be sent. One page for all of these, so
/// that the page tells nobody which.
pub fn link_gone(lang: Lang) -> String {
    notice(
        lang,
        lang.pick("This address does not open a file", "이 주소로는 파일을 받을 수 없습니다"),
        lang.pick(
            "It ran out, it was used already, or it is not known here. Ask for a new address.",
            "시간이 지났거나, 이미 쓰였거나, 여기서 알지 못하는 주소입니다. 새 주소를 받으세요.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_outside_are_cleaned_and_bounded() {
        assert_eq!(clean_name("  Chat   App \n").as_deref(), Some("Chat App"));
        assert_eq!(clean_name("Chat\u{1b}[31mApp\u{7}").as_deref(), Some("Chat[31mApp"));
        assert_eq!(clean_name("a\r\nb\tc").as_deref(), Some("a b c"));
        // Marks that would turn the text around or hide a part of it.
        assert_eq!(clean_name("safe\u{202e}txt.exe\u{200b}").as_deref(), Some("safetxt.exe"));
        assert_eq!(clean_name("safe\u{61c}txt").as_deref(), Some("safetxt"), "the Arabic letter mark");
        assert_eq!(clean_name("채팅 앱").as_deref(), Some("채팅 앱"));
        let long = clean_name(&"x".repeat(500)).unwrap();
        assert_eq!(long.chars().count(), MAX_NAME_CHARS);
        let wide = clean_name(&"가".repeat(500)).unwrap();
        assert_eq!(wide.chars().count(), MAX_NAME_CHARS);
        for nothing in ["", "   ", "\n\t", "\u{0}\u{1b}", "\u{200b}\u{feff}"] {
            assert_eq!(clean_name(nothing), None, "{nothing:?}");
        }
    }

    #[test]
    fn what_came_from_outside_cannot_become_markup() {
        assert_eq!(
            escape("<script>alert('x')&\"</script>"),
            "&lt;script&gt;alert(&#39;x&#39;)&amp;&quot;&lt;/script&gt;"
        );
        let page = waiting(
            Lang::En,
            "<img src=x onerror=alert(1)>",
            "123-456",
            "https://box.example/oauth/wait?ticket=ab",
            9,
        );
        assert!(!page.contains("<img"), "{page}");
        assert!(page.contains("&lt;img src=x onerror=alert(1)&gt;"), "{page}");
    }

    #[test]
    fn the_waiting_page_shows_the_number_and_what_to_run_and_looks_again_by_itself() {
        let page =
            waiting(Lang::En, "Chat App", "123-456", "https://box.example/oauth/wait?ticket=ab&x=1", 9);
        assert!(page.contains("<p class=\"number\">123-456</p>"), "{page}");
        assert!(page.contains("<code>tenawa approve 123-456</code>"), "{page}");
        assert!(page.contains("<code>tenawa deny 123-456</code>"), "{page}");
        assert!(page.contains("<strong>Chat App</strong>"), "{page}");
        assert!(
            page.contains("<meta http-equiv=\"refresh\" content=\"3;url=https://box.example/oauth/wait?ticket=ab&amp;x=1\">"),
            "{page}"
        );
        assert!(page.contains("no password"), "{page}");
        assert!(page.contains("lang=\"en\""), "{page}");

        let korean = waiting(Lang::Ko, "채팅 앱", "123-456", "https://box.example/oauth/wait?ticket=ab", 9);
        assert!(korean.contains("<code>tenawa approve 123-456</code>"), "{korean}");
        assert!(korean.contains("확인 번호") && korean.contains("lang=\"ko\""), "{korean}");
        assert!(!korean.contains("Confirm this connection"), "{korean}");
    }

    #[test]
    fn every_page_is_self_contained_and_asks_for_nothing() {
        let pages = [
            waiting(Lang::En, "Chat App", "123-456", "https://box.example/oauth/wait?ticket=ab", 9),
            waiting(Lang::Ko, "Chat App", "123-456", "https://box.example/oauth/wait?ticket=ab", 9),
            left(Lang::En, Outcome::Approved),
            left(Lang::Ko, Outcome::Denied),
            gone(Lang::En),
            gone(Lang::Ko),
            cannot_begin(Lang::En, "This app is not registered here."),
            busy(Lang::Ko),
            busy_app(Lang::En),
        ];
        for page in pages {
            let lower = page.to_lowercase();
            for forbidden in [
                "<script",
                "<form",
                "<input",
                "<button",
                "<img",
                "<link",
                "<iframe",
                "@import",
                "url(",
                "onclick",
                "javascript:",
            ] {
                assert!(!lower.contains(forbidden), "`{forbidden}` in:\n{page}");
            }
            // The only addresses in a page are the page's own.
            for (start, _) in lower.match_indices("http") {
                assert!(
                    lower[start..].starts_with("https://box.example/oauth/wait")
                        || lower[start..].starts_with("http-equiv"),
                    "{page}"
                );
            }
            assert!(page.starts_with("<!doctype html>"), "{page}");
        }
    }

    #[test]
    fn the_download_page_shows_the_file_and_one_button_that_posts_to_the_link() {
        let action = "https://box.example/file?ticket=ab&x=1";
        let page = download(Lang::En, "chart.png", 125_952, action);
        assert!(page.contains("<p class=\"file\">chart.png</p>"), "{page}");
        assert!(page.contains("<p>123.0 KiB</p>"), "{page}");
        assert!(
            page.contains("<form method=\"post\" action=\"https://box.example/file?ticket=ab&amp;x=1\">"),
            "{page}"
        );
        assert_eq!(page.matches("<button").count(), 1, "{page}");
        assert!(!page.to_lowercase().contains("<script"), "{page}");
        assert!(page.contains("lang=\"en\"") && page.contains(">Download<"), "{page}");

        let korean = download(Lang::Ko, "차트.png", 10, action);
        assert!(
            korean.contains("lang=\"ko\"") && korean.contains(">받기<") && korean.contains("차트.png"),
            "{korean}"
        );
        assert!(!korean.contains(">Download<"), "{korean}");
    }

    #[test]
    fn what_a_file_is_called_cannot_become_markup_on_the_download_page() {
        let page = download(
            Lang::En,
            "<img src=x onerror=alert(1)>\u{202e}.png",
            1,
            "https://box.example/file?ticket=a",
        );
        assert!(!page.contains("<img"), "{page}");
        assert!(page.contains("&lt;img src=x onerror=alert(1)&gt;.png"), "{page}");
        assert!(!page.contains('\u{202e}'), "no mark that turns the name around");
        // A name with nothing to show.
        let nameless = download(Lang::En, "\u{1b}\u{7}", 1, "https://box.example/file?ticket=a");
        assert!(nameless.contains(&format!("<p class=\"file\">{NAMELESS_FILE}</p>")), "{nameless}");
    }

    #[test]
    fn sizes_are_told_in_bytes_kibibytes_and_mebibytes_rounded_down() {
        for (bytes, told) in [
            (0, "0 bytes"),
            (1023, "1023 bytes"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1_048_575, "1023.9 KiB"),
            (1_048_576, "1.0 MiB"),
            (1_572_864, "1.5 MiB"),
            (2_621_440, "2.5 MiB"),
            (64 * 1024 * 1024, "64.0 MiB"),
            (64 * 1024 * 1024 - 1, "63.9 MiB"),
        ] {
            assert_eq!(human_size(bytes), told, "{bytes}");
        }
    }

    #[test]
    fn the_page_of_an_address_that_opens_nothing_says_in_both_languages_that_it_does_not() {
        for lang in [Lang::En, Lang::Ko] {
            let page = link_gone(lang);
            assert!(page.starts_with("<!doctype html>") && !page.to_lowercase().contains("<form"), "{page}");
        }
        assert!(link_gone(Lang::En).contains("does not open a file"));
        assert!(
            link_gone(Lang::Ko).contains("받을 수 없습니다")
                && !link_gone(Lang::Ko).contains("does not open")
        );
    }

    #[test]
    fn the_upload_page_is_fixed_text_with_one_inline_script_no_handler_and_nothing_from_outside() {
        for lang in [Lang::En, Lang::Ko] {
            let page = upload(lang).html;
            let lower = page.to_lowercase();
            // One script, inline.
            assert_eq!(lower.matches("<script").count(), 1, "{page}");
            assert_eq!(lower.matches("</script>").count(), 1, "{page}");
            assert!(!lower.contains("<script src") && !lower.contains("<script type"), "{page}");
            // No event-handler attribute (` on…=`) in the markup outside the script.
            let markup = format!(
                "{}{}",
                lower.split("<script>").next().unwrap(),
                lower.split("</script>").nth(1).unwrap()
            );
            for (at, _) in markup.match_indices(" on") {
                let word: String = markup[at + 1..].chars().take_while(char::is_ascii_alphabetic).collect();
                assert!(
                    !markup[at + 1 + word.len()..].trim_start().starts_with('='),
                    "handler `{word}` in:\n{page}"
                );
            }
            // Nothing from anywhere else: no address at all, no form, no frame, no image.
            for forbidden in [
                "http",
                "<form",
                "<iframe",
                "<img",
                "<link",
                "@import",
                "url(",
                "src=",
                "href=",
                "javascript:",
            ] {
                assert!(!lower.contains(forbidden), "`{forbidden}` in:\n{page}");
            }
            assert!(page.starts_with("<!doctype html>") && page.contains("type=\"file\""), "{page}");
            assert!(
                page.contains(&human_size(MAX_FILE_BYTES)),
                "the page says how large a file may be: {page}"
            );
            assert_eq!(page.matches("<button").count(), 1, "{page}");
        }
        assert!(
            upload(Lang::En).html.contains("lang=\"en\"") && upload(Lang::Ko).html.contains("lang=\"ko\"")
        );
        // Each language has its own script, with its own sentences.
        assert!(
            upload(Lang::Ko).html.contains(SAID_KO.none) && !upload(Lang::Ko).html.contains(SAID_EN.none)
        );
        assert!(
            upload(Lang::En).html.contains(SAID_EN.none) && !upload(Lang::En).html.contains(SAID_KO.none)
        );
        // Fixed: nothing of a request can be in it, because it is made from nothing but the language.
        assert_eq!(upload(Lang::En), upload(Lang::En));
        assert_ne!(upload(Lang::En).html, upload(Lang::Ko).html);
    }

    #[test]
    fn the_script_sends_the_file_to_the_address_it_was_loaded_from_with_its_name_encoded() {
        let script = upload_script(&SAID_EN);
        assert!(
            script.contains("fetch(location.pathname+location.search,{method:'PUT',body:file"),
            "{script}"
        );
        assert!(script.contains("headers['x-file-name']=encodeURIComponent(file.name)"), "{script}");
        // It knows no address and no ticket of its own.
        assert!(!script.contains("http") && !script.contains("ticket"), "{script}");
        // It reads the file chosen, and nothing else of the page.
        assert!(script.contains("pick.files"), "{script}");
    }

    #[test]
    fn the_script_takes_the_name_before_it_disables_the_button_and_goes_on_without_one_it_cannot_write() {
        let script = upload_script(&SAID_EN);
        let (try_it, catch_it) = (script.find("try{headers["), script.find("catch(e){}"));
        let disables = script.find("go.disabled=true");
        assert!(try_it < catch_it && catch_it < disables, "{script}");
        assert!(try_it.is_some() && catch_it.is_some() && disables.is_some(), "{script}");
    }

    #[test]
    fn the_script_refuses_an_empty_file_and_one_over_the_bound_before_it_sends_anything() {
        // A courtesy: the entrance checks both too. What it refuses is what the entrance refuses.
        let script = upload_script(&SAID_EN);
        assert!(script.contains(&format!("var MAX={MAX_FILE_BYTES};")), "{script}");
        assert!(script.contains("if(file.size===0){show('That file is empty"), "{script}");
        assert!(script.contains("if(file.size>MAX){show('That file is too large"), "{script}");
        // (And before the `fetch`.)
        assert!(script.find("file.size===0").unwrap() < script.find("fetch(").unwrap());
        assert!(script.find("file.size>MAX").unwrap() < script.find("fetch(").unwrap());
    }

    #[test]
    fn the_script_says_in_words_what_each_answer_means_and_for_what_it_cannot_name_that_a_new_address_may_be_needed()
     {
        for (said, lang) in [(&SAID_EN, Lang::En), (&SAID_KO, Lang::Ko)] {
            let script = upload_script(said);
            for status in ["201", "400", "404", "413", "429", "503"] {
                assert!(script.contains(&format!("answer.status==={status}")), "{status} in {script}");
            }
            // The busy 503 (which tells when to come again) is not the failed one (which does not).
            assert!(script.contains("answer.headers.get('retry-after')"), "{script}");
            // Every failure it cannot name, and a request that never arrived, say the same thing.
            assert_eq!(script.matches(said.lost).count(), 2, "{script}");
            let (used, again) = match lang {
                Lang::En => ("used", "new one"),
                Lang::Ko => ("쓰였", "새 주소"),
            };
            assert!(said.lost.contains(used) && said.lost.contains(again), "{}", said.lost);
            // No sentence holds what would end a script string.
            for text in [
                said.none,
                said.empty,
                said.big,
                said.sending,
                said.done,
                said.bad,
                said.gone,
                said.slow,
                said.busy,
                said.lost,
            ] {
                assert!(!text.contains(['\'', '\\', '<', '\n']), "{text}");
            }
        }
        assert!(
            !upload_script(&SAID_KO).contains("Choose a file"),
            "the Korean script has no English sentence"
        );
    }
}
