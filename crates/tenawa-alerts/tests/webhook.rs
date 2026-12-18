#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The real webhook sender against a local receiver on a port the system
//! chose. Nothing here leaves this computer.

mod common;

use common::{Answer, KEY, Receiver};
use serde_json::json;
use std::time::{Duration, Instant};
use tenawa_alerts::{HttpWebhookSender, WebhookRequest, WebhookSender};
use tenawa_store::{DeliveryError, Secret};
use tokio::net::TcpListener;

fn request(url: String, key: Option<&str>) -> WebhookRequest {
    WebhookRequest {
        url,
        key: key.map(Secret::new),
        body: json!({"source": "tenawa", "text": "needs you · api · studio/t5", "alerts": [{"seq": 1}]}),
        wait: Duration::from_secs(10),
    }
}

#[tokio::test]
async fn a_2xx_answer_is_a_delivery_and_the_receiver_gets_the_body_as_json() {
    let receiver = Receiver::start(Answer::Status(200)).await;
    let sender = HttpWebhookSender::new().unwrap();
    assert_eq!(sender.post(request(receiver.url("/hook/abc"), None)).await, Ok(()));
    let got = receiver.received();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].method.as_str(), got[0].path.as_str()), ("POST", "/hook/abc"));
    assert_eq!(got[0].headers.get("content-type").map(String::as_str), Some("application/json"));
    assert_eq!(got[0].headers.get("authorization"), None, "no key, no header");
    assert!(got[0].headers.get("user-agent").unwrap().starts_with("tenawa/"));
    assert_eq!(
        got[0].json(),
        json!({"source": "tenawa", "text": "needs you · api · studio/t5", "alerts": [{"seq": 1}]})
    );
    // Any 2xx counts.
    receiver.set(Answer::Status(204));
    assert_eq!(sender.post(request(receiver.url("/hook/abc"), None)).await, Ok(()));
}

#[tokio::test]
async fn the_key_goes_out_as_a_bearer_authorization() {
    let receiver = Receiver::start(Answer::Status(202)).await;
    let sender = HttpWebhookSender::new().unwrap();
    assert_eq!(sender.post(request(receiver.url("/hook"), Some(KEY))).await, Ok(()));
    let got = receiver.received();
    assert_eq!(got[0].headers.get("authorization"), Some(&format!("Bearer {KEY}")));
}

#[tokio::test]
async fn an_answer_that_is_not_2xx_is_the_listed_failure() {
    let receiver = Receiver::start(Answer::Status(404)).await;
    let sender = HttpWebhookSender::new().unwrap();
    assert_eq!(sender.post(request(receiver.url("/x"), None)).await, Err(DeliveryError::Http4xx));
    receiver.set(Answer::Status(401));
    assert_eq!(sender.post(request(receiver.url("/x"), Some(KEY))).await, Err(DeliveryError::Http4xx));
    receiver.set(Answer::Status(503));
    assert_eq!(sender.post(request(receiver.url("/x"), None)).await, Err(DeliveryError::Http5xx));
}

#[tokio::test]
async fn a_redirect_is_not_followed_and_is_not_a_delivery() {
    let elsewhere = Receiver::start(Answer::Status(200)).await;
    let receiver = Receiver::start(Answer::Redirect(elsewhere.url("/stolen"))).await;
    let sender = HttpWebhookSender::new().unwrap();
    assert_eq!(sender.post(request(receiver.url("/x"), Some(KEY))).await, Err(DeliveryError::Failed));
    assert_eq!(receiver.received().len(), 1);
    assert!(elsewhere.received().is_empty(), "the key must not travel on");
}

#[tokio::test]
async fn a_receiver_that_does_not_answer_in_time_is_a_timeout() {
    let receiver = Receiver::start(Answer::Silence).await;
    let sender = HttpWebhookSender::new().unwrap();
    let started = Instant::now();
    let slow = WebhookRequest { wait: Duration::from_millis(200), ..request(receiver.url("/x"), None) };
    let outcome = tokio::time::timeout(Duration::from_secs(5), sender.post(slow)).await;
    assert_eq!(outcome, Ok(Err(DeliveryError::Timeout)), "it waits as long as the request says, no longer");
    assert!(started.elapsed() >= Duration::from_millis(200), "and no shorter");
    assert_eq!(receiver.received().len(), 1, "it did get the request");
}

#[tokio::test]
async fn nobody_listening_is_refused() {
    // A port that was free a moment ago and has no listener now.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let sender = HttpWebhookSender::new().unwrap();
    let outcome = sender.post(request(format!("http://127.0.0.1:{port}/x"), Some(KEY))).await;
    assert_eq!(outcome, Err(DeliveryError::Refused));
}

#[tokio::test]
async fn a_receiver_that_cannot_be_talked_to_is_unreachable() {
    // It accepts and hangs up at once: no secure connection comes about.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hanging_up = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            drop(stream);
        }
    });
    let sender = HttpWebhookSender::new().unwrap();
    let outcome = sender.post(request(format!("https://127.0.0.1:{port}/x"), Some(KEY))).await;
    assert_eq!(outcome, Err(DeliveryError::Unreachable));
    hanging_up.abort();
}

#[tokio::test]
async fn an_address_that_is_none_fails_without_a_word_about_it() {
    let sender = HttpWebhookSender::new().unwrap();
    assert_eq!(
        sender.post(request("not an address".to_string(), Some(KEY))).await,
        Err(DeliveryError::Failed)
    );
    assert_eq!(
        sender.post(request("ftp://files.example.com/x".to_string(), None)).await,
        Err(DeliveryError::Failed)
    );
}
