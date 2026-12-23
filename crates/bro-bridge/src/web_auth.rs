//! Browser sign-ins have their own device grant. Neither that credential nor the bridge's
//! permanent pairing links belong in the browser. A cookie identifies a grant in this process.
use crate::{AppState, justconnect::Identity, rest::api_error};
use axum::{
    Json,
    extract::{Path, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::Engine;
use bro_core::{jsh, justconnect as jc};
use parking_lot::Mutex;
use rand::RngCore;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::watch;

const LIFETIME: Duration = Duration::from_secs(24 * 3600);
const REFRESH: Duration = Duration::from_secs(60);
const UNREACHABLE: &str = "Can’t reach Just Superhuman. Check the connection and try again.";
const EXPIRED: &str = "This sign-in expired. Start again.";

pub(crate) struct WebAuth {
    who: Identity,
    pending: Mutex<HashMap<String, Pending>>,
    grants: Mutex<HashMap<String, Grant>>,
    starts: tokio::sync::Semaphore,
}

impl WebAuth {
    pub(crate) fn new(who: Identity) -> Self {
        Self {
            who,
            pending: Mutex::default(),
            grants: Mutex::default(),
            starts: tokio::sync::Semaphore::new(4),
        }
    }
}

struct Pending {
    origin: String,
    computer: String,
    device_code: String,
    expires: Instant,
    next: Instant,
    interval: u64,
    polling: bool,
}

struct Grant {
    name: String,
    // Removing this entry closes all associated sockets and wakes the revocation task.
    close: watch::Sender<()>,
}

#[derive(Clone)]
pub(crate) struct Session {
    pub name: String,
    pub closed: watch::Receiver<()>,
}

fn random_id() -> String {
    let mut bytes = [0; 32];
    rand::rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn same_origin(headers: &HeaderMap, required: bool) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v != "same-origin")
    {
        return false;
    }
    match headers.get(header::ORIGIN) {
        None => !required,
        Some(origin) => {
            origin == format!("http://{host}").as_str()
                || origin == format!("https://{host}").as_str()
        }
    }
}

fn cookie_name(state: &AppState) -> String {
    format!("bro_web_{}", state.inner.lock().port)
}

fn cookie(state: &AppState, headers: &HeaderMap) -> Option<String> {
    let name = cookie_name(state);
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key == name && value.len() == 43).then(|| value.to_owned())
        })
}

fn reply(state: &AppState, headers: &HeaderMap, key: &str, age: u64, body: Value) -> Response {
    let secure = if headers
        .get(header::ORIGIN)
        .is_some_and(|v| v.as_bytes().starts_with(b"https://"))
    {
        "; Secure"
    } else {
        ""
    };
    let set = format!(
        "{}={key}; Path=/; Max-Age={age}; HttpOnly; SameSite=Strict{secure}",
        cookie_name(state)
    );
    ([(header::SET_COOKIE, set)], Json(body)).into_response()
}

pub(crate) fn session(state: &AppState, request: &Request) -> Option<Session> {
    let headers = request.headers();
    let socket = request.uri().path() == "/ws";
    if !state.config.web_interface
        || (!socket && !headers.get("x-bro-web").is_some_and(|v| v == "1"))
        || !same_origin(headers, socket || request.method() != Method::GET)
    {
        return None;
    }
    let key = cookie(state, headers)?;
    let grants = state.web_auth.grants.lock();
    let grant = grants.get(&key)?;
    Some(Session {
        name: grant.name.clone(),
        closed: grant.close.subscribe(),
    })
}

/// Browser account sessions can work in Bro. They don't configure the host's account,
/// control the desktop, or use the local tools.
pub(crate) fn allowed(path: &str) -> bool {
    matches!(
        path,
        "/ws"
            | "/api/bootstrap"
            | "/api/sessions"
            | "/api/projects"
            | "/api/folders"
            | "/api/usage"
            | "/api/quips"
            | "/api/media"
            | "/api/orchestrator"
            | "/api/orchestrator/messages"
            | "/api/orchestrator/cancel"
    ) || path.starts_with("/api/sessions/")
        || path.starts_with("/api/project-icons/")
        || path.starts_with("/api/projects/")
}

/// Bootstrap and hello normally carry LAN pairing URLs. Peers using a different
/// data root can carry their own pairing token on host updates as well.
pub(crate) fn strip_pairing(body: &mut Value) {
    if let Some(server) = body.get_mut("server") {
        server["urls"] = json!([]);
    }
    if let Some(hosts) = body["hosts"].as_array_mut() {
        for host in hosts {
            if let Some(fields) = host.as_object_mut() {
                fields.remove("token");
            }
        }
    }
}

pub(crate) async fn handle(
    State(state): State<AppState>,
    Path(action): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !state.config.web_interface {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !same_origin(&headers, true) || !headers.get("x-bro-web").is_some_and(|v| v == "1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let key = cookie(&state, &headers).unwrap_or_default();
    let mut response = match action.as_str() {
        "login" => begin(&state, &headers, &key).await,
        "poll" => poll(&state, &headers, &key).await,
        "logout" => {
            state.web_auth.pending.lock().remove(&key);
            state.web_auth.grants.lock().remove(&key);
            reply(&state, &headers, "", 0, json!({"ok":true}))
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn begin(state: &AppState, headers: &HeaderMap, old: &str) -> Response {
    let auth = &state.web_auth;
    let busy = || {
        api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many sign-ins. Try again later.",
        )
    };
    let Ok(_slot) = auth.starts.try_acquire() else {
        return busy();
    };
    {
        let mut pending = auth.pending.lock();
        pending.retain(|id, p| id != old && p.expires > Instant::now());
        if pending.len() >= 24 || auth.grants.lock().len() >= 32 {
            return busy();
        }
    }
    if auth.grants.lock().contains_key(old) {
        return api_error(
            StatusCode::CONFLICT,
            "You’re already signed in. Reload this page.",
        );
    }
    let c = (auth.who.config)();
    if !c.reachable()
        || c.account_id.is_empty()
        || c.user_id.is_empty()
        || !(auth.who.sign_in)().is_some_and(|s| s.origin == c.origin)
    {
        return api_error(
            StatusCode::FORBIDDEN,
            "On the host, sign in to Bro and turn on “Phone and web access” in Settings → Remote Control. You can also use a pairing token.",
        );
    }
    let origin = c.origin.clone();
    let Ok(Ok(start)) =
        tokio::task::spawn_blocking(move || jsh::start_device_for(&origin, "Bro web")).await
    else {
        return api_error(StatusCode::BAD_GATEWAY, UNREACHABLE);
    };
    let Ok(approval) = url::Url::parse(&start.verification_uri_complete) else {
        return api_error(StatusCode::BAD_GATEWAY, UNREACHABLE);
    };
    if approval.origin().ascii_serialization() != c.origin
        || !matches!(approval.scheme(), "http" | "https")
    {
        return api_error(StatusCode::BAD_GATEWAY, UNREACHABLE);
    }
    let id = random_id();
    let ttl = start.expires_in.min(900);
    let interval = start.interval.max(1);
    let now = Instant::now();
    auth.pending.lock().insert(
        id.clone(),
        Pending {
            origin: c.origin,
            computer: c.computer_id,
            device_code: start.device_code,
            expires: now + Duration::from_secs(ttl),
            next: now + Duration::from_secs(interval),
            interval,
            polling: false,
        },
    );
    reply(
        state,
        headers,
        &id,
        ttl,
        json!({"code":start.user_code, "url":approval.as_str(), "interval":interval, "expiresIn":ttl}),
    )
}

async fn poll(state: &AppState, headers: &HeaderMap, key: &str) -> Response {
    let auth = &state.web_auth;
    let expired = || api_error(StatusCode::GONE, EXPIRED);
    let pending = |interval| Json(json!({"pending":true, "interval":interval})).into_response();
    let (origin, computer, device_code) = {
        let mut flows = auth.pending.lock();
        let Some(flow) = flows.get_mut(key) else {
            return expired();
        };
        if flow.expires <= Instant::now() {
            flows.remove(key);
            return expired();
        }
        if flow.polling || flow.next > Instant::now() {
            return pending(flow.interval);
        }
        flow.polling = true;
        (
            flow.origin.clone(),
            flow.computer.clone(),
            flow.device_code.clone(),
        )
    };
    let server = origin.clone();
    let result = tokio::task::spawn_blocking(move || jsh::poll_token(&server, &device_code)).await;
    let token = {
        let mut flows = auth.pending.lock();
        match result {
            Ok(Ok(jsh::Poll::Done { token, .. })) => token,
            Ok(Ok(jsh::Poll::Denied)) => {
                flows.remove(key);
                return api_error(
                    StatusCode::FORBIDDEN,
                    "Sign-in declined. You can try again or use a token.",
                );
            }
            Ok(Ok(jsh::Poll::Expired)) => {
                flows.remove(key);
                return expired();
            }
            response => {
                let Some(flow) = flows.get_mut(key) else {
                    return expired();
                };
                flow.polling = false;
                if matches!(response, Ok(Ok(jsh::Poll::SlowDown))) {
                    flow.interval += 5;
                }
                flow.next = Instant::now() + Duration::from_secs(flow.interval);
                if !matches!(response, Ok(Ok(_))) {
                    return api_error(StatusCode::BAD_GATEWAY, UNREACHABLE);
                }
                return pending(flow.interval);
            }
        }
    };
    let c = (auth.who.config)();
    let stored = (auth.who.sign_in)();
    let user = access(&origin, &token, &c).await;
    let active = auth
        .pending
        .lock()
        .remove(key)
        .is_some_and(|p| p.expires > Instant::now());
    let (Some(name), Some(stored)) = (
        user,
        stored.filter(|s| {
            s.origin == origin
                && c.computer_id == computer
                && active
                && (auth.who.sign_in)().as_ref() == Some(s)
                && (auth.who.config)() == c
        }),
    ) else {
        revoke(origin, token);
        return api_error(
            StatusCode::FORBIDDEN,
            "This account can’t open Bro on this computer. Check account access or use a token.",
        );
    };
    let id = random_id();
    let (close, mut closed) = watch::channel(());
    auth.grants.lock().insert(id.clone(), Grant { name, close });
    let auth = auth.clone();
    let session = id.clone();
    let mut shutdown = state.shutdown.subscribe();
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown.changed() => {}
            _ = closed.changed() => {}
            _ = tokio::time::sleep(LIFETIME) => {}
            _ = crate::justconnect::withdrawn(&auth.who, &computer, &stored) => {}
            _ = async {
                loop {
                    tokio::time::sleep(REFRESH).await;
                    if access(&origin, &token, &c).await.is_none() {
                        break;
                    }
                }
            } => {}
        }
        auth.grants.lock().remove(&session);
        revoke(origin, token);
    });
    reply(
        state,
        headers,
        &id,
        LIFETIME.as_secs(),
        json!({"pending":false}),
    )
}

#[cfg(test)]
mod tests;

fn revoke(origin: String, token: String) {
    tokio::task::spawn_blocking(move || {
        let _ = jsh::revoke_token(&origin, &token);
    });
}

/// The fleet is already filtered by the account service's owner, administrator and
/// support rules. Check the server's record for this exact enrollment, including
/// the owner-only rule for computers shared for sessions alone.
async fn access(origin: &str, token: &str, c: &jc::Connection) -> Option<String> {
    if !c.reachable() || origin != c.origin {
        return None;
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let fleet: Value = client
        .get(format!("{origin}/api/justconnect/v1/fleet"))
        .bearer_auth(token)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    permitted(&fleet, c)
}

fn permitted(fleet: &Value, c: &jc::Connection) -> Option<String> {
    let actor = &fleet["user"];
    let user = actor["id"].as_str().filter(|s| !s.is_empty())?;
    let org = fleet["accounts"]
        .as_array()?
        .iter()
        .find(|a| a["id"] == c.account_id)?;
    let pc = org["computers"]
        .as_array()?
        .iter()
        .find(|p| p["id"] == c.computer_id)?;
    if pc["enabled"] != true
        || pc["ownerId"] != c.user_id
        || c.user_id.is_empty()
        || ((c.sessions_only || pc["sessionsOnly"] == true) && user != c.user_id)
    {
        return None;
    }
    let mut name: String = actor["name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| actor["email"].as_str())?
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    if actor["staff"] == true && user != c.user_id {
        name.push_str(" (Just Superhuman support)");
    }
    (!name.trim().is_empty()).then_some(name)
}
