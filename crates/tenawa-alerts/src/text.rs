//! What an alert says: one line per alert in English or Korean, the body of
//! a webhook and the text typed into a `terminal` target. Pure: the time and
//! the language come in as arguments.

use serde_json::{Value, json};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{Alert, AlertKind, Language, Settings};
use tenawa_tools::rfc3339;

/// The `source` of every webhook body.
pub const SOURCE: &str = tenawa_core::names::PROGRAM;

fn kind_word(kind: AlertKind, language: Language) -> &'static str {
    match (language, kind) {
        (Language::En, AlertKind::NeedsYou) => "needs you",
        (Language::En, AlertKind::Error) => "error",
        (Language::En, AlertKind::Done) => "done",
        (Language::En, AlertKind::Exited) => "exited",
        (Language::Ko, AlertKind::NeedsYou) => "답 필요",
        (Language::Ko, AlertKind::Error) => "오류",
        (Language::Ko, AlertKind::Done) => "끝남",
        (Language::Ko, AlertKind::Exited) => "꺼짐",
    }
}

/// The wait kind in the language; a word outside the table stays as it is.
fn wait_word(word: &str, language: Language) -> &str {
    match (language, word) {
        (Language::Ko, "permission") => "권한",
        (Language::Ko, "question") => "질문",
        (Language::Ko, "auth") => "로그인",
        _ => word,
    }
}

/// One alert as one line: kind, wait kind, name, `host/id` and the session's
/// one-line message. Never screen text.
pub fn alert_line(alert: &Alert, language: Language) -> String {
    let mut line = String::new();
    if alert.reminder {
        line.push_str(match language {
            Language::En => "[reminder] ",
            Language::Ko => "[다시 알림] ",
        });
    }
    if alert.after_restart {
        line.push_str(match language {
            Language::En => "[after restart] ",
            Language::Ko => "[재시작 뒤] ",
        });
    }
    line.push_str(kind_word(alert.kind, language));
    if let Some(word) = alert.wait_kind.as_deref() {
        let wait = wait_word(word, language);
        line.push_str(&match language {
            Language::En => format!(" ({wait})"),
            Language::Ko => format!("({wait})"),
        });
    }
    if let Some(name) = alert.name.as_deref().filter(|name| !name.is_empty()) {
        line.push_str(&format!(" · {name}"));
    }
    line.push_str(&format!(" · {}/{}", alert.host, alert.id));
    if let Some(msg) = alert.msg.as_deref().filter(|msg| !msg.is_empty()) {
        line.push_str(&format!(": {msg}"));
    }
    // One alert, one line, whatever its parts hold.
    line.replace(['\n', '\r'], " ")
}

/// The alerts as text: one line each.
pub fn alert_text(alerts: &[Alert], language: Language) -> String {
    alerts.iter().map(|alert| alert_line(alert, language)).collect::<Vec<_>>().join("\n")
}

fn tag(language: Language) -> &'static str {
    match language {
        Language::En => "[tenawa alert]",
        Language::Ko => "[tenawa 알림]",
    }
}

/// What is typed into a `terminal` target: every line marked as an alert.
pub fn terminal_text(alerts: &[Alert], language: Language) -> String {
    alerts
        .iter()
        .map(|alert| format!("{} {}", tag(language), alert_line(alert, language)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The clearly marked line of a test message.
pub fn test_line(language: Language) -> String {
    match language {
        Language::En => "[tenawa test] This is a test message. Nothing needs you.".to_string(),
        Language::Ko => "[tenawa 시험] 시험 알림입니다. 답할 것은 없습니다.".to_string(),
    }
}

/// The remote MCP address a receiver can connect to, when there is one.
pub fn connect_address(settings: &Settings) -> Option<String> {
    settings.outside.as_ref().map(|outside| outside.address.clone())
}

fn body(alerts: &[Alert], text: String, sent_at: DateTime<Utc>, connect: Option<&str>) -> Value {
    json!({
        "source": SOURCE,
        "sent_at": rfc3339(sent_at),
        "alerts": alerts,
        "text": text,
        "connect": connect,
    })
}

/// The body of a webhook: `{source, sent_at, alerts, text, connect}`. It is
/// not redacted yet: pass the whole value through the redaction before it
/// leaves.
pub fn webhook_body(
    alerts: &[Alert],
    sent_at: DateTime<Utc>,
    language: Language,
    connect: Option<&str>,
) -> Value {
    body(alerts, alert_text(alerts, language), sent_at, connect)
}

/// The body of a test message: the same shape, no alerts, a marked text.
pub fn test_body(sent_at: DateTime<Utc>, language: Language, connect: Option<&str>) -> Value {
    body(&[], test_line(language), sent_at, connect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_store::{AddressSource, OutsideAddress};

    fn at(time: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
    }

    fn alert(kind: AlertKind) -> Alert {
        Alert {
            seq: 7,
            at: at("2026-03-01T10:00:00Z"),
            kind,
            wait_kind: (kind == AlertKind::NeedsYou).then(|| "permission".to_string()),
            id: "t5".to_string(),
            host: "studio".to_string(),
            name: Some("api".to_string()),
            title: Some("claude".to_string()),
            msg: Some("wants to run a command".to_string()),
            turn: Some(4),
            reminder: false,
            after_restart: false,
        }
    }

    #[test]
    fn a_line_names_kind_wait_kind_name_place_and_message_in_english() {
        assert_eq!(
            alert_line(&alert(AlertKind::NeedsYou), Language::En),
            "needs you (permission) · api · studio/t5: wants to run a command"
        );
        assert_eq!(
            alert_line(&alert(AlertKind::Error), Language::En),
            "error · api · studio/t5: wants to run a command"
        );
        assert!(alert_line(&alert(AlertKind::Done), Language::En).starts_with("done · api"));
        assert!(alert_line(&alert(AlertKind::Exited), Language::En).starts_with("exited · api"));
    }

    #[test]
    fn a_line_in_korean() {
        assert_eq!(
            alert_line(&alert(AlertKind::NeedsYou), Language::Ko),
            "답 필요(권한) · api · studio/t5: wants to run a command"
        );
        assert!(alert_line(&alert(AlertKind::Error), Language::Ko).starts_with("오류 · api"));
        assert!(alert_line(&alert(AlertKind::Done), Language::Ko).starts_with("끝남 · api"));
        assert!(alert_line(&alert(AlertKind::Exited), Language::Ko).starts_with("꺼짐 · api"));
        let question = Alert { wait_kind: Some("question".to_string()), ..alert(AlertKind::NeedsYou) };
        assert!(alert_line(&question, Language::Ko).starts_with("답 필요(질문)"));
        let auth = Alert { wait_kind: Some("auth".to_string()), ..alert(AlertKind::NeedsYou) };
        assert!(alert_line(&auth, Language::Ko).starts_with("답 필요(로그인)"));
    }

    #[test]
    fn missing_parts_are_left_out_and_marks_are_put_in_front() {
        let bare = Alert { name: None, msg: None, wait_kind: None, ..alert(AlertKind::NeedsYou) };
        assert_eq!(alert_line(&bare, Language::En), "needs you · studio/t5");
        let reminder = Alert { reminder: true, ..bare.clone() };
        assert_eq!(alert_line(&reminder, Language::En), "[reminder] needs you · studio/t5");
        assert_eq!(alert_line(&reminder, Language::Ko), "[다시 알림] 답 필요 · studio/t5");
        let restart = Alert { after_restart: true, ..bare.clone() };
        assert_eq!(alert_line(&restart, Language::En), "[after restart] needs you · studio/t5");
        assert_eq!(alert_line(&restart, Language::Ko), "[재시작 뒤] 답 필요 · studio/t5");
        // A wait kind outside the table is passed on as it is.
        let odd = Alert { wait_kind: Some("riddle".to_string()), ..bare };
        assert_eq!(alert_line(&odd, Language::Ko), "답 필요(riddle) · studio/t5");
    }

    #[test]
    fn every_alert_is_exactly_one_line() {
        let broken = Alert {
            name: Some("two\nlines".to_string()),
            msg: Some("more\r\nlines".to_string()),
            ..alert(AlertKind::Done)
        };
        let alerts = [alert(AlertKind::NeedsYou), broken, alert(AlertKind::Exited)];
        for language in [Language::En, Language::Ko] {
            assert_eq!(alert_text(&alerts, language).lines().count(), 3);
            let typed = terminal_text(&alerts, language);
            assert_eq!(typed.lines().count(), 3);
            assert!(typed.lines().all(|line| line.starts_with(tag(language))), "{typed}");
        }
    }

    #[test]
    fn the_webhook_body_has_exactly_the_five_fields() {
        let alerts = [alert(AlertKind::NeedsYou), alert(AlertKind::Done)];
        let body = webhook_body(
            &alerts,
            at("2026-03-01T10:00:05Z"),
            Language::En,
            Some("https://box.example.ts.net"),
        );
        let mut keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["alerts", "connect", "sent_at", "source", "text"]);
        assert_eq!(body["source"], "tenawa");
        assert_eq!(body["sent_at"], "2026-03-01T10:00:05Z");
        assert_eq!(body["connect"], "https://box.example.ts.net");
        assert_eq!(body["alerts"], serde_json::to_value(&alerts).unwrap());
        let first = body["alerts"][0].as_object().unwrap();
        let mut fields: Vec<&str> = first.keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "after_restart",
                "at",
                "host",
                "id",
                "kind",
                "msg",
                "name",
                "reminder",
                "seq",
                "title",
                "turn",
                "wait_kind"
            ]
        );
        assert_eq!(body["text"].as_str().unwrap().lines().count(), 2);
        assert!(body["text"].as_str().unwrap().starts_with("needs you (permission)"));
        // The language follows the argument; without an address `connect` is null.
        let korean = webhook_body(&alerts, at("2026-03-01T10:00:05Z"), Language::Ko, None);
        assert!(korean["text"].as_str().unwrap().starts_with("답 필요(권한)"));
        assert_eq!(korean["connect"], Value::Null);
    }

    #[test]
    fn a_test_message_is_marked_and_carries_no_alert() {
        for language in [Language::En, Language::Ko] {
            let body = test_body(at("2026-03-01T10:00:05Z"), language, None);
            assert_eq!(body["alerts"], json!([]));
            assert_eq!(body["text"], test_line(language));
            assert!(test_line(language).starts_with("[tenawa "));
            assert_eq!(body.as_object().unwrap().len(), 5);
        }
        assert_ne!(test_line(Language::En), test_line(Language::Ko));
    }

    #[test]
    fn connect_is_the_outside_address_of_the_settings() {
        let mut settings = Settings::default();
        assert_eq!(connect_address(&settings), None);
        settings.outside = Some(OutsideAddress {
            address: "https://box.example.ts.net".to_string(),
            made_by: AddressSource::Manual,
        });
        assert_eq!(connect_address(&settings).as_deref(), Some("https://box.example.ts.net"));
    }
}
