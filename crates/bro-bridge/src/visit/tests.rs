//! A visit against a stand-in for the account server: tickets it can end, and a computer behind them that says what
//! reached it.
use super::*;
use axum::extract::Path;
use axum::routing::{any, post};
use parking_lot::Mutex;
use axum::http::HeaderMap;
use serde_json::Value;
use std::sync::atomic::{AtomicU32, Ordering};

const COMPUTER: &str = "0eaa740a-6561-4d8a-b72c-44b8b610708f";

#[derive(Default)]
struct Account {
    /// tickets given out; only the newest one works
    tickets: AtomicU32,
    /// what the computer's bridge answers instead of what was asked
    down: Mutex<Option<(u16, &'static str)>>,
    seen: Mutex<Vec<String>>,
}

impl Account {
    fn current(&self) -> String {
        format!("ticket-{}", self.tickets.load(Ordering::SeqCst))
    }
}

async fn relay(State(a): State<Arc<Account>>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer jsh_user_test") {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "This device is signed out of Just Superhuman. Sign in again." }))).into_response();
    }
    a.tickets.fetch_add(1, Ordering::SeqCst);
    axum::Json(json!({ "ticket": a.current(), "expiresAt": bro_core::util::now_ms() + 86_400_000, "path": format!("/api/justconnect/v1/computers/{id}/bridge") })).into_response()
}

async fn bridge(State(a): State<Arc<Account>>, request: Request) -> Response {
    let (mut parts, body) = request.into_parts();
    let ticket = parts.headers.get("x-terminal-web-token").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let target = parts.uri.path_and_query().unwrap().as_str().split_once("/bridge").unwrap().1.to_string();
    a.seen.lock().push(format!("{} {target}", parts.method));
    if ticket != a.current() {
        return refuse(StatusCode::UNAUTHORIZED, "This connection has ended. Open the computer again from your account.");
    }
    if let Some((status, message)) = *a.down.lock() {
        return refuse(StatusCode::from_u16(status).unwrap(), message);
    }
    if target.starts_with("/ws") {
        return WebSocketUpgrade::from_request_parts(&mut parts, &()).await.unwrap().on_upgrade(|mut socket| async move {
            let _ = socket.send(Frame::Text(r#"{"type":"hello"}"#.into())).await;
            while let Some(Ok(Frame::Text(text))) = socket.recv().await {
                let _ = socket.send(Frame::Text(format!("heard {}", text.as_str()).into())).await;
            }
        });
    }
    if target.starts_with("/api/page") {
        return ([(header::CONTENT_TYPE, "text/html"), (header::SET_COOKIE, "jcr=x"), (header::ETAG, "\"7\"")], "<script>steal()</script>").into_response();
    }
    let body = axum::body::to_bytes(body, MAX_BODY).await.unwrap();
    axum::Json(json!({ "asked": target, "body": String::from_utf8_lossy(&body), "bytes": body.len(), "type": parts.headers.get("content-type").and_then(|v| v.to_str().ok()), "cookie": parts.headers.contains_key("cookie"), "bearer": parts.headers.contains_key("authorization") })).into_response()
}

async fn account() -> (Arc<Account>, jsh::Stored) {
    let account = Arc::new(Account::default());
    let app = Router::new()
        .route("/api/justconnect/v1/computers/{id}/relay", post(relay))
        .route("/api/justconnect/v1/computers/{id}/bridge/{*rest}", any(bridge))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(account.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (account, jsh::Stored { token: "jsh_user_test".into(), origin, saved_at: 0 })
}

async fn open(stored: &jsh::Stored) -> anyhow::Result<Visit> {
    let stored = stored.clone();
    tokio::task::spawn_blocking(move || Visit::open(&stored, COMPUTER)).await.unwrap()
}

fn key(visit: &Visit) -> String {
    visit.inner.key.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_works_in_the_other_computers_bro_with_a_key_of_its_own() {
    let (account, stored) = account().await;
    let visit = open(&stored).await.unwrap();
    let url = visit.url("Front Desk & Co", true);
    assert!(url.starts_with(&visit.origin()) && url.contains("computer=Front+Desk+%26+Co") && url.contains("theme=paper"), "{url}");
    assert!(!url.contains("ticket-") && !url.contains("jsh_user"), "the page was handed the account's sign-in or ticket: {url}");
    let http = reqwest::Client::new();

    // a request arrives as it was made, less the key, the cookies and anything the page added
    let answer = http.post(format!("{}/api/sessions?q=a%20b&token=gone", visit.origin())).header("x-terminal-web-token", key(&visit)).header("cookie", "a=b").header("content-type", "application/json").body("{\"x\":1}").send().await.unwrap();
    assert_eq!(answer.status(), 200);
    let said: Value = answer.json().await.unwrap();
    assert_eq!(said, json!({ "asked": "/api/sessions?q=a+b", "body": "{\"x\":1}", "bytes": 7, "type": "application/json", "cookie": false, "bearer": false }));

    // the largest file a session takes gets through whole
    let big = vec![7u8; crate::rest_sessions::MAX_ATTACHMENT_BYTES];
    let said: Value = http.post(format!("{}/api/attach", visit.origin())).header("x-terminal-web-token", key(&visit)).body(big.clone()).send().await.unwrap().json().await.unwrap();
    assert_eq!(said["bytes"], big.len());

    // a page the computer serves is inert here, and sets nothing
    let page = http.get(format!("{}/api/page", visit.origin())).header("x-terminal-web-token", key(&visit)).send().await.unwrap();
    assert_eq!(page.headers()["content-security-policy"], "sandbox; default-src 'none'");
    assert_eq!(page.headers()["etag"], "\"7\"");
    assert!(!page.headers().contains_key("set-cookie"));

    // the live socket, both ways
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/ws?client=web&token={}", visit.inner.port, key(&visit))).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap().to_text().unwrap(), r#"{"type":"hello"}"#);
    socket.send(Message::Text("typing".into())).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap().to_text().unwrap(), "heard typing");
    let dialed = account.seen.lock().iter().find(|s| s.contains("/ws")).cloned().unwrap();
    assert!(dialed.contains("client=bro") && !dialed.contains("token"), "{dialed}");

    // leaving shuts the door, live socket and all
    let origin = visit.origin();
    drop(visit);
    let ended = tokio::time::timeout(Duration::from_secs(5), async { while let Some(Ok(_)) = socket.next().await {} }).await;
    assert!(ended.is_ok(), "the socket outlived the visit");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(reqwest::Client::new().get(origin).timeout(Duration::from_secs(3)).send().await.is_err(), "the door is still open");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_else_on_this_computer_gets_through_the_door() {
    let (account, stored) = account().await;
    let visit = open(&stored).await.unwrap();
    let before = account.seen.lock().len();
    let http = reqwest::Client::new();
    let ask = |path: &str| http.get(format!("{}{path}", visit.origin()));
    // no key, the wrong one, or the key where a link could carry it
    assert_eq!(ask("/api/bootstrap").send().await.unwrap().status(), 403);
    assert_eq!(ask("/api/bootstrap").header("x-terminal-web-token", "nope").send().await.unwrap().status(), 403);
    assert_eq!(ask(&format!("/api/bootstrap?token={}", key(&visit))).send().await.unwrap().status(), 403);
    // another site's page, and a name pointed at this computer, even with the key
    assert_eq!(ask("/api/bootstrap").header("x-terminal-web-token", key(&visit)).header("origin", "https://example.com").send().await.unwrap().status(), 403);
    assert_eq!(ask("/api/bootstrap").header("x-terminal-web-token", key(&visit)).header("host", "example.com").send().await.unwrap().status(), 403);
    assert!(tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/ws?token=nope", visit.inner.port)).await.is_err());
    assert_eq!(account.seen.lock().len(), before, "the other computer was asked");
    // the page itself needs no key: it's Bro's own, and holds nothing
    if crate::server::embedded_asset("index.html").is_some() {
        assert_eq!(ask("/").send().await.unwrap().status(), 200);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ticket_that_ended_is_replaced_and_the_request_made_again() {
    let (account, stored) = account().await;
    let visit = open(&stored).await.unwrap();
    // the account server ends the one in hand (signed in again, say)
    account.tickets.fetch_add(1, Ordering::SeqCst);
    let http = reqwest::Client::new();
    let said: Value = http.post(format!("{}/api/once", visit.origin())).header("x-terminal-web-token", key(&visit)).body("hello").send().await.unwrap().json().await.unwrap();
    assert_eq!(said["body"], "hello");
    account.tickets.fetch_add(1, Ordering::SeqCst);
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/ws?token={}", visit.inner.port, key(&visit))).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap().to_text().unwrap(), r#"{"type":"hello"}"#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn why_a_computer_cant_be_opened_is_said_in_the_servers_words() {
    let (account, stored) = account().await;
    *account.down.lock() = Some((503, "Bro isn’t running on FRONT-DESK. Open Bro there, then try again."));
    assert_eq!(open(&stored).await.unwrap_err().to_string(), "Bro isn’t running on FRONT-DESK. Open Bro there, then try again.");
    let gone = jsh::Stored { token: "revoked".into(), ..stored.clone() };
    assert!(open(&gone).await.unwrap_err().to_string().contains("signed out"));
    let plain = jsh::Stored { origin: "http://example.com".into(), ..stored };
    assert!(open(&plain).await.unwrap_err().to_string().contains("HTTPS"), "a sign-in was sent in the clear");
}
