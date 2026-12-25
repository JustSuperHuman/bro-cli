//! Working in another computer's Bro from this one.
//!
//! The person's account server already carries requests to a computer's bridge ([`crate::relay`] is the far end of
//! that; the phone app is its usual client). [`Visit`] is the desktop's client: a door on this computer's
//! loopback that serves Bro's own web client and passes everything it asks for on to the chosen computer. The
//! window shows that page, so the other computer's projects, sessions, terminals and files are worked in as they
//! are there, whatever versions of Bro the two run.
//!
//! - The page comes from this Bro, never from the other computer: what a computer serves is up to whoever runs
//!   it, so an answer is passed on as data, marked inert should anything try to show it as a page.
//! - The page never holds the account's sign-in or the ticket for the computer. It has a key of its own, made for
//!   this visit and good only at this door; the door swaps it for the ticket.
//! - The door answers only to its own address and origin and only with that key, so another page in a browser on
//!   this computer, or another program, can't use it. It shuts when the [`Visit`] is dropped.

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as Frame, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::{HeaderName, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use crate::reach::{Reach, runtime};
use bro_core::{jsh, justconnect as jc};
use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

/// A file sent to a session there, and a little over.
const MAX_BODY: usize = crate::rest_sessions::MAX_ATTACHMENT_BYTES + 4096;
/// The computer's bridge pings every 30 s; this long with nothing means the line is dead.
const SILENCE: Duration = Duration::from_secs(95);
/// What of its answer the page needs to see.
const ANSWERED: [HeaderName; 10] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::CONTENT_ENCODING,
    header::CONTENT_RANGE,
    header::CONTENT_DISPOSITION,
    header::ACCEPT_RANGES,
    header::CACHE_CONTROL,
    header::ETAG,
    header::LAST_MODIFIED,
    header::VARY,
];

/// Another computer's Bro, open here until this is dropped.
pub struct Visit {
    inner: Arc<Inner>,
    stop: tokio::sync::watch::Sender<bool>,
}

impl std::fmt::Debug for Visit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Visit({} at 127.0.0.1:{})", self.inner.reach.computer, self.inner.port)
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}

struct Inner {
    reach: Reach,
    key: String,
    port: u16,
}

impl Visit {
    /// Reach `computer`, on `stored`'s account, and open the door to it. Blocks until its Bro has answered; the
    /// error says what stands in the way, in the account server's own words where it has them.
    pub fn open(stored: &jsh::Stored, computer: &str) -> anyhow::Result<Visit> {
        let ticket = jc::open_computer(stored, computer)?;
        runtime().block_on(async {
            let reach = Reach::new(stored, computer, ticket)?;
            reach.hello().await?;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::rng().random::<[u8; 32]>());
            let inner = Arc::new(Inner { reach, key, port: listener.local_addr()?.port() });
            let (stop, mut stopped) = tokio::sync::watch::channel(false);
            let app = Router::new().fallback(serve).with_state(Door { inner: inner.clone(), stop: stopped.clone() });
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).with_graceful_shutdown(async move {
                    let _ = stopped.wait_for(|stop| *stop).await;
                }).await;
            });
            Ok(Visit { inner, stop })
        })
    }

    /// The page to show: `name` is what it calls the computer, `light` the theme it opens in.
    pub fn url(&self, name: &str, light: bool) -> String {
        let query: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("token", &self.inner.key)
            .append_pair("computer", name)
            .append_pair("theme", if light { "paper" } else { "graphite" })
            .finish();
        format!("{}/?{query}", self.origin())
    }

    /// Where the page lives; anything else it leads to belongs in the browser.
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.inner.port)
    }
}

#[derive(Clone)]
struct Door {
    inner: Arc<Inner>,
    stop: tokio::sync::watch::Receiver<bool>,
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({ "message": message }))).into_response()
}

/// `a == b` in a time that doesn't tell how much of it matched.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// The query without the visit's key, for the other computer.
fn without_key(query: &str) -> String {
    let kept: String = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(url::form_urlencoded::parse(query.as_bytes()).filter(|(k, _)| k != "token" && k != "access_token")).finish();
    if kept.is_empty() { kept } else { format!("?{kept}") }
}

async fn serve(State(door): State<Door>, request: Request) -> Response {
    let (mut parts, body) = request.into_parts();
    let own = format!("127.0.0.1:{}", door.inner.port);
    let text = |name: HeaderName| parts.headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    // a page elsewhere whose name was pointed at this computer still asks for that name
    if text(header::HOST).as_deref() != Some(own.as_str()) || text(header::ORIGIN).is_some_and(|o| o != format!("http://{own}")) {
        return refuse(StatusCode::FORBIDDEN, "This address belongs to Bro’s window.");
    }
    let (path, query) = (parts.uri.path(), parts.uri.query().unwrap_or(""));
    let (socket, api) = (path == "/ws", path.starts_with("/api/"));
    if !socket && !api {
        return if parts.method == Method::GET { crate::server::client_asset(path) } else { StatusCode::METHOD_NOT_ALLOWED.into_response() };
    }
    let key = if socket {
        // a browser can't put a header on a socket
        url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "token").map(|(_, v)| v.into_owned())
    } else {
        parts.headers.get("x-terminal-web-token").and_then(|v| v.to_str().ok()).map(str::to_string)
    };
    if !key.is_some_and(|key| same(&key, &door.inner.key)) {
        return refuse(StatusCode::FORBIDDEN, "This address belongs to Bro’s window.");
    }
    if socket {
        return match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(upgrade) => upgrade.on_upgrade(move |page| carry(page, door)),
            Err(refused) => refused.into_response(),
        };
    }
    let target = format!("{path}{}", without_key(query));
    let Ok(body) = axum::body::to_bytes(body, MAX_BODY).await else {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "That file is too large to send (32 MB at most).");
    };
    match door.inner.reach.ask(parts.method, &target, &parts.headers, body).await {
        Ok(answer) => pass_on(answer),
        Err(why) => refuse(StatusCode::BAD_GATEWAY, &why),
    }
}

/// The computer's answer, for the page: its body as it streams in, the headers that describe it, and nothing that
/// would let it run or be kept as this address's own.
fn pass_on(answer: reqwest::Response) -> Response {
    // the page takes a 401 as its own key being wrong; here it means the account no longer opens this computer
    let status = if answer.status() == StatusCode::UNAUTHORIZED { StatusCode::FORBIDDEN } else { answer.status() };
    let mut out = Response::builder().status(status);
    for name in ANSWERED {
        if let Some(value) = answer.headers().get(&name) {
            out = out.header(name, value);
        }
    }
    out.header("content-security-policy", "sandbox; default-src 'none'")
        .header("x-content-type-options", "nosniff")
        .body(Body::from_stream(answer.bytes_stream()))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// The page's socket and the computer's, joined until either ends (the page then dials again by itself).
async fn carry(page: WebSocket, mut door: Door) {
    let Ok(there) = door.inner.reach.dial().await else { return };
    let (mut to_page, mut from_page) = page.split();
    let (mut to_there, mut from_there) = there.split();
    let down = async {
        while let Ok(Some(Ok(message))) = tokio::time::timeout(SILENCE, from_there.next()).await {
            let frame = match message {
                Message::Text(text) => Frame::Text(text.as_str().into()),
                Message::Binary(bytes) => Frame::Binary(bytes),
                Message::Close(_) => break,
                _ => continue,
            };
            if to_page.send(frame).await.is_err() {
                break;
            }
        }
        let _ = to_page.send(Frame::Close(None)).await;
    };
    let up = async {
        while let Some(Ok(frame)) = from_page.next().await {
            let message = match frame {
                Frame::Text(text) => Message::Text(text.as_str().into()),
                Frame::Binary(bytes) => Message::Binary(bytes),
                Frame::Close(_) => break,
                _ => continue,
            };
            if to_there.send(message).await.is_err() {
                break;
            }
        }
        let _ = to_there.close().await;
    };
    tokio::select! {
        _ = down => {}
        _ = up => {}
        _ = door.stop.wait_for(|stop| *stop) => {}
    }
}

#[cfg(test)]
mod tests;
