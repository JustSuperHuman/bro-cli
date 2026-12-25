//! Getting to another computer's bridge through the person's account: a ticket for that computer, asked for again
//! when it ends, and requests and the live socket carried over it. What is done with them is [`crate::visit`]'s
//! (the web client, served here) and [`crate::link`]'s (the window's own workspace).

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, Method, StatusCode, header};
use bro_core::{jsh, justconnect as jc};
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// Finding the computer: the account server waits up to 12 s for its Bro to pick up.
pub(crate) const HELLO: Duration = Duration::from_secs(25);
/// Any one request: a session starting there can take a while, a big file longer.
const REQUEST: Duration = Duration::from_secs(150);
/// What of a request the other computer needs to see.
const ASKED: [HeaderName; 6] = [header::ACCEPT, header::ACCEPT_ENCODING, header::CONTENT_TYPE, header::IF_NONE_MATCH, header::IF_MODIFIED_SINCE, header::RANGE];
const OFFLINE: &str = "Couldn’t reach Just Superhuman. Check your internet connection.";

pub(crate) type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The window these run beside has its own loop; other computers share one small runtime, made for the first of them.
pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("bro-visit").enable_all().build().expect("a runtime for visits"))
}

/// The way to one computer.
pub(crate) struct Reach {
    stored: jsh::Stored,
    pub(crate) computer: String,
    ticket: tokio::sync::Mutex<jc::Ticket>,
    http: reqwest::Client,
}

/// What a computer said instead of doing as asked, in its own words where it has them.
pub(crate) async fn refusal(answer: reqwest::Response) -> (u16, String) {
    let status = answer.status();
    let said = answer.json::<Value>().await.unwrap_or(Value::Null);
    let words = said["message"].as_str().or(said["error"].as_str()).map_or_else(|| format!("That computer answered with HTTP {status}."), str::to_string);
    (status.as_u16(), words)
}

impl Reach {
    /// `ticket` is the one [`jc::open_computer`] just gave for `computer`.
    pub(crate) fn new(stored: &jsh::Stored, computer: &str, ticket: jc::Ticket) -> anyhow::Result<Reach> {
        let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(15)).build()?;
        Ok(Reach { stored: jc::trusted(stored.clone())?, computer: computer.to_string(), ticket: tokio::sync::Mutex::new(ticket), http })
    }

    /// The ticket in hand, or a new one when it is `stale` or about to run out.
    async fn ticket(&self, stale: Option<&str>) -> Result<jc::Ticket, String> {
        let mut held = self.ticket.lock().await;
        if stale != Some(held.ticket.as_str()) && held.expires_at > bro_core::util::now_ms() + 60_000 {
            return Ok(held.clone());
        }
        let (stored, computer) = (self.stored.clone(), self.computer.clone());
        let fresh = tokio::task::spawn_blocking(move || jc::open_computer(&stored, &computer)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        *held = fresh.clone();
        Ok(fresh)
    }

    fn address(&self, ticket: &jc::Ticket, path: &str) -> String {
        format!("{}{}{path}", self.stored.origin.trim_end_matches('/'), ticket.path)
    }

    /// One request to the computer. A ticket that has ended is replaced and the request made once more: the
    /// account server turned it away before the computer saw it.
    pub(crate) async fn ask(&self, method: Method, path: &str, headers: &HeaderMap, body: Bytes) -> Result<reqwest::Response, String> {
        let mut ticket = self.ticket(None).await?;
        for last in [false, true] {
            let mut request = self.http.request(method.clone(), self.address(&ticket, path)).timeout(REQUEST).header("x-terminal-web-token", &ticket.ticket).header(header::USER_AGENT, concat!("Bro/", env!("CARGO_PKG_VERSION")));
            for name in ASKED {
                if let Some(value) = headers.get(&name) {
                    request = request.header(name, value);
                }
            }
            let answer = request.body(body.clone()).send().await.map_err(|_| OFFLINE.to_string())?;
            if answer.status() != StatusCode::UNAUTHORIZED || last {
                return Ok(answer);
            }
            ticket = self.ticket(Some(&ticket.ticket)).await?;
        }
        unreachable!("the second answer is always returned")
    }

    /// Whether its Bro answers; the error says what stands in the way.
    pub(crate) async fn hello(&self) -> anyhow::Result<()> {
        match tokio::time::timeout(HELLO, self.ask(Method::GET, "/api/health", &HeaderMap::new(), Bytes::new())).await {
            Ok(Ok(answer)) if answer.status().is_success() => Ok(()),
            Ok(Ok(answer)) => anyhow::bail!("{}", refusal(answer).await.1),
            Ok(Err(why)) => anyhow::bail!("{why}"),
            Err(_) => anyhow::bail!("{LATE}"),
        }
    }

    /// Dial the computer's live socket. A ticket that has ended is replaced once, as in [`Reach::ask`].
    pub(crate) async fn dial(&self) -> Result<Socket, String> {
        use tokio_tungstenite::tungstenite::Error;
        let mut ticket = self.ticket(None).await?;
        for last in [false, true] {
            let query: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("client", "bro").append_pair("device", &jsh::device_name()).append_pair("os", std::env::consts::OS).finish();
            let http = self.address(&ticket, &format!("/ws?{query}"));
            let request = http.strip_prefix("http").and_then(|rest| format!("ws{rest}").into_client_request().ok());
            let (Some(mut request), Ok(token), Ok(agent)) = (request, ticket.ticket.parse(), concat!("Bro/", env!("CARGO_PKG_VERSION")).parse()) else {
                return Err("Just Superhuman gave an address Bro can’t use.".into());
            };
            request.headers_mut().insert("x-terminal-web-token", token);
            request.headers_mut().insert(header::USER_AGENT, agent);
            let tls = (request.uri().scheme_str() == Some("wss")).then(crate::relay::tls);
            match tokio::time::timeout(HELLO, tokio_tungstenite::connect_async_tls_with_config(request, None, true, tls)).await {
                Ok(Ok((socket, _))) => return Ok(socket),
                Ok(Err(Error::Http(answer))) if answer.status() == StatusCode::UNAUTHORIZED && !last => ticket = self.ticket(Some(&ticket.ticket)).await?,
                Ok(Err(Error::Http(answer))) => {
                    let said = answer.body().as_ref().and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
                    return Err(said["message"].as_str().or(said["error"].as_str()).map_or_else(|| format!("That computer answered with HTTP {}.", answer.status()), str::to_string));
                }
                Ok(Err(_)) => return Err(OFFLINE.into()),
                Err(_) => return Err(LATE.into()),
            }
        }
        unreachable!("the second try always returns")
    }
}

const LATE: &str = "That computer didn’t answer in time. Check that Bro is open there, then try again.";
