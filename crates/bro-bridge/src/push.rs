//! Notifications on a phone whose app is closed. A connected app hears `notify` over its socket; iOS and Android
//! suspend that socket as soon as the app leaves the screen, so each phone also leaves its Expo push address here
//! (`PUT /api/push/phone`) with what it wants to hear about, and bro posts to Expo's push service, which hands it
//! to Apple or Google.
//!
//! The phones are kept in `<data_root>/push-phones.json`, read fresh each time: every bro window on this computer
//! shares the file and pushes for its own sessions. A phone that stops checking in, or was paired with a token
//! that has since changed, is dropped: having once had access is no reason to go on hearing about the work here.

use crate::model::TerminalNotification;
use crate::project_store::write_atomic;
use crate::rest::api_error;
use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

const PHONES_FILE: &str = "push-phones.json";
const SERVICE: &str = "https://exp.host/--/api/v2/push";
const MAX_PHONES: usize = 20;
const MAX_MUTED: usize = 200;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How long a phone goes on being told after it last checked in (it does each time the app opens).
const KEEP_MS: i64 = 30 * DAY_MS;
/// The same for one that came through an account, whose access can be taken away without bro hearing of it.
const KEEP_RELAYED_MS: i64 = 7 * DAY_MS;
/// Touched this recently, the computer has its person in front of it.
const AT_DESK: Duration = Duration::from_secs(120);
const BODY_CHARS: usize = 220;
/// Expo's advice: a push's fate is settled a while after it is accepted.
const RECEIPT_AFTER: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Finished,
    NeedsYou,
}

/// What a phone wants to hear about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Prefs {
    pub finished: bool,
    pub needs_you: bool,
    /// Say which session and what it said; off, a push only says that something happened.
    pub details: bool,
    /// Only while nobody is at this computer.
    pub away_only: bool,
    /// Sessions it doesn't want to hear about.
    pub muted: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { finished: true, needs_you: true, details: true, away_only: false, muted: vec![] }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Phone {
    pub token: String,
    #[serde(default)]
    pub name: Option<String>,
    /// What the phone calls this computer: it comes back with each push so a tap opens the right one.
    #[serde(default)]
    pub computer: Option<String>,
    #[serde(default)]
    pub prefs: Prefs,
    #[serde(default)]
    seen_ms: i64,
    #[serde(default)]
    relayed: bool,
    /// Which pairing token it came in with (a digest of it).
    #[serde(default)]
    paired: String,
}

pub(crate) struct Push {
    path: PathBuf,
    writing: Mutex<()>,
    service: Mutex<String>,
    client: OnceLock<reqwest::Client>,
}

fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))[..16].to_string()
}

/// `ExponentPushToken[…]`, the only address the push service takes.
fn is_address(token: &str) -> bool {
    ["ExponentPushToken[", "ExpoPushToken["].iter().find_map(|p| token.strip_prefix(p)).and_then(|t| t.strip_suffix(']'))
        .is_some_and(|id| (8..=128).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
}

impl Push {
    pub(crate) fn new(data_root: &Path) -> Self {
        Push { path: data_root.join(PHONES_FILE), writing: Mutex::new(()), service: Mutex::new(SERVICE.into()), client: OnceLock::new() }
    }

    #[cfg(test)]
    pub(crate) fn use_service(&self, url: String) {
        *self.service.lock() = url;
    }

    fn read(&self) -> Vec<Phone> {
        std::fs::read(&self.path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// The phones still entitled to hear from here.
    pub(crate) fn phones(&self, pairing: &str, now_ms: i64) -> Vec<Phone> {
        let paired = digest(pairing);
        self.read().into_iter()
            .filter(|p| now_ms - p.seen_ms < if p.relayed { KEEP_RELAYED_MS } else { KEEP_MS })
            .filter(|p| p.relayed || p.paired == paired).collect()
    }

    fn save(&self, phones: &[Phone]) -> std::io::Result<()> {
        write_atomic(&self.path, &serde_json::to_vec_pretty(phones)?)
    }

    pub(crate) fn remember(&self, mut phone: Phone, pairing: &str, now_ms: i64) -> std::io::Result<()> {
        let _writing = self.writing.lock();
        phone.seen_ms = now_ms;
        phone.paired = digest(pairing);
        phone.prefs.muted.truncate(MAX_MUTED);
        let mut phones = self.phones(pairing, now_ms);
        phones.retain(|p| p.token != phone.token);
        phones.insert(0, phone);
        phones.truncate(MAX_PHONES);
        self.save(&phones)
    }

    pub(crate) fn forget(&self, token: &str) -> std::io::Result<()> {
        let _writing = self.writing.lock();
        let mut phones = self.read();
        let before = phones.len();
        phones.retain(|p| p.token != token);
        if phones.len() == before { Ok(()) } else { self.save(&phones) }
    }

    async fn post(&self, route: &str, body: &Value) -> Result<Value, String> {
        let client = self.client.get_or_init(|| reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default());
        let url = format!("{}/{route}", self.service.lock());
        let mut last = String::new();
        for wait in [0, 2, 8] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            match client.post(&url).json(body).send().await {
                Ok(answer) if answer.status().is_success() => return answer.json().await.map_err(|e| e.to_string()),
                Ok(answer) => {
                    let status = answer.status();
                    last = format!("the push service answered {status}");
                    if status != reqwest::StatusCode::TOO_MANY_REQUESTS && !status.is_server_error() {
                        return Err(last);
                    }
                }
                Err(error) => last = error.without_url().to_string(),
            }
        }
        Err(last)
    }

    /// Sends one push per phone and drops the phones that are gone. Each accepted push's receipt id, or why not.
    async fn send(&self, messages: Vec<(String, Value)>) -> Result<Vec<(String, Result<String, String>)>, String> {
        let body = Value::Array(messages.iter().map(|(_, m)| m.clone()).collect());
        let answer = self.post("send", &body).await?;
        let tickets = answer["data"].as_array().cloned().unwrap_or_default();
        Ok(messages.into_iter().zip(tickets).map(|((token, _), ticket)| {
            let sent = match (ticket["status"].as_str(), ticket["id"].as_str()) {
                (Some("ok"), Some(id)) => Ok(id.to_string()),
                _ => Err(self.refused(&token, &ticket)),
            };
            (token, sent)
        }).collect())
    }

    /// Why a push wasn't delivered; a phone that no longer takes them is forgotten.
    fn refused(&self, token: &str, answer: &Value) -> String {
        let code = answer.pointer("/details/error").and_then(Value::as_str).unwrap_or("unknown");
        if code == "DeviceNotRegistered" {
            let _ = self.forget(token);
        }
        tracing::warn!("bro-bridge: a push notification was refused ({code})");
        code.to_string()
    }

    async fn receipts(&self, sent: &[(String, String)]) -> Vec<(String, Result<(), String>)> {
        let ids: Vec<&str> = sent.iter().map(|(_, id)| id.as_str()).collect();
        let Ok(answer) = self.post("getReceipts", &json!({ "ids": ids })).await else { return vec![] };
        sent.iter().filter_map(|(token, id)| {
            let receipt = answer["data"].get(id)?;
            let fate = if receipt["status"] == "ok" { Ok(()) } else { Err(self.refused(token, receipt)) };
            Some((token.clone(), fate))
        }).collect()
    }
}

/// What a notification is to a phone, or None when it isn't worth one. An agent's own hook says only "Claude ·
/// Finished" (or "Needs input", also a minute after every finished turn) without naming a session; bro has already
/// told of its sessions by name, so those would ring twice, and be wrong half the time.
pub(crate) fn kind(n: &TerminalNotification) -> Option<Kind> {
    if n.session_id.is_none() {
        let said = |s: &Option<String>| s.as_deref().unwrap_or("").trim().to_lowercase();
        if matches!(said(&n.title).as_str(), "" | "claude" | "claude code" | "codex")
            && matches!(said(&n.body).as_str(), "" | "finished" | "task finished" | "needs input")
        {
            return None;
        }
    }
    Some(match n.sound.as_deref() {
        Some("attention" | "input" | "warning") => Kind::NeedsYou,
        _ => Kind::Finished,
    })
}

fn one_line(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= BODY_CHARS { return text; }
    let cut: String = text.chars().take(BODY_CHARS).collect();
    format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |(whole, _)| whole))
}

/// The push for one phone, or None when it asked not to have it.
pub(crate) fn message(phone: &Phone, n: &TerminalNotification, kind: Kind, at_desk: bool) -> Option<Value> {
    let p = &phone.prefs;
    let wanted = match kind { Kind::Finished => p.finished, Kind::NeedsYou => p.needs_you };
    if !wanted || (p.away_only && at_desk) || n.session_id.as_ref().is_some_and(|id| p.muted.contains(id)) {
        return None;
    }
    let (plain, ttl) = match kind { Kind::Finished => ("A session finished", 4 * 3600), Kind::NeedsYou => ("A session needs you", 24 * 3600) };
    let title = n.session_title.as_deref().or(n.title.as_deref()).map(one_line).filter(|t| !t.is_empty());
    let (title, body) = match title {
        Some(title) if p.details => {
            let body = n.body.as_deref().map(one_line).filter(|b| !b.is_empty() && b != "Task finished");
            let body = match kind {
                Kind::Finished => body.unwrap_or_else(|| "Finished".into()),
                Kind::NeedsYou => body.map_or_else(|| "Needs you".into(), |b| format!("Needs you: {b}")),
            };
            (title, body)
        }
        _ => ("Bro".to_string(), plain.to_string()),
    };
    let mut message = json!({
        "to": phone.token, "title": title, "body": body, "sound": "default", "priority": "high", "ttl": ttl,
        "channelId": match kind { Kind::Finished => "finished", Kind::NeedsYou => "needs-you" },
        "data": { "sessionId": n.session_id, "computer": phone.computer, "kind": match kind { Kind::Finished => "finished", Kind::NeedsYou => "needsYou" } },
    });
    if let Some(id) = &n.session_id {
        // the session's latest word replaces the one before it on the lock screen
        message["collapseId"] = json!(format!("bro-{id}").chars().take(64).collect::<String>());
    }
    Some(message)
}

impl AppState {
    /// Tells the phones that asked to hear about this, off the caller's thread.
    pub(crate) fn push(&self, n: &TerminalNotification) {
        let (Some(kind), Some(runtime)) = (kind(n), self.runtime.get()) else { return };
        let (state, n) = (self.clone(), n.clone());
        runtime.spawn(async move {
            let phones = state.push.phones(&state.token, chrono::Utc::now().timestamp_millis());
            if phones.is_empty() { return; }
            let at_desk = bro_core::util::person_idle().is_some_and(|idle| idle < AT_DESK);
            let messages: Vec<_> = phones.iter().filter_map(|p| Some((p.token.clone(), message(p, &n, kind, at_desk)?))).collect();
            if messages.is_empty() { return; }
            match state.push.send(messages).await {
                Ok(sent) => {
                    let sent: Vec<_> = sent.into_iter().filter_map(|(token, id)| Some((token, id.ok()?))).collect();
                    if !sent.is_empty() {
                        tokio::time::sleep(RECEIPT_AFTER).await;
                        state.push.receipts(&sent).await;
                    }
                }
                Err(error) => tracing::warn!("bro-bridge: a push notification wasn't sent: {error}"),
            }
        });
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PhoneBody {
    token: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    computer: Option<String>,
    #[serde(default)]
    prefs: Prefs,
}

async fn read_body(request: Request) -> Result<PhoneBody, Response> {
    let bytes = axum::body::to_bytes(request.into_body(), 64 * 1024).await
        .map_err(|_| api_error(StatusCode::PAYLOAD_TOO_LARGE, "That is too much to save."))?;
    let body: PhoneBody = serde_json::from_slice(&bytes).map_err(|_| api_error(StatusCode::BAD_REQUEST, "A phone's push address is required."))?;
    if !is_address(&body.token) {
        return Err(api_error(StatusCode::BAD_REQUEST, "That isn't a push address."));
    }
    Ok(body)
}

/// `PUT /api/push/phone`: this phone's address and what it wants to hear, again each time the app opens.
pub(crate) async fn remember(State(state): State<AppState>, request: Request) -> Response {
    let relayed = request.extensions().get::<crate::relay::RelayPeer>().is_some();
    let body = match read_body(request).await { Ok(body) => body, Err(refused) => return refused };
    let short = |s: Option<String>, n: usize| s.map(|s| s.chars().filter(|c| !c.is_control()).take(n).collect::<String>()).filter(|s| !s.is_empty());
    let phone = Phone { token: body.token, name: short(body.name, 48), computer: short(body.computer, 200), prefs: body.prefs, seen_ms: 0, relayed, paired: String::new() };
    match state.push.remember(phone, &state.token, chrono::Utc::now().timestamp_millis()) {
        // whether this computer can tell when someone is at it (`awayOnly` means nothing otherwise)
        Ok(()) => Json(json!({ "saved": true, "knowsAway": bro_core::util::person_idle().is_some() })).into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Your notification settings couldn't be saved: {error}")),
    }
}

/// `DELETE /api/push/phone`: stop telling this phone.
pub(crate) async fn forget(State(state): State<AppState>, request: Request) -> Response {
    let body = match read_body(request).await { Ok(body) => body, Err(refused) => return refused };
    match state.push.forget(&body.token) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Your notification settings couldn't be saved: {error}")),
    }
}

/// `POST /api/push/test`: a push to this phone, followed until Apple or Google has taken it (or said why not).
pub(crate) async fn test(State(state): State<AppState>, request: Request) -> Response {
    let body = match read_body(request).await { Ok(body) => body, Err(refused) => return refused };
    if !state.push.phones(&state.token, chrono::Utc::now().timestamp_millis()).iter().any(|p| p.token == body.token) {
        return api_error(StatusCode::NOT_FOUND, "Turn notifications on for this computer first.");
    }
    let message = json!({
        "to": body.token, "title": "Notifications are working", "body": "You'll hear from your sessions here, even with Bro closed.",
        "sound": "default", "priority": "high", "ttl": 300, "channelId": "finished",
        "data": { "computer": body.computer, "kind": "test" },
    });
    let sent = match state.push.send(vec![(body.token, message)]).await {
        Ok(mut sent) if !sent.is_empty() => sent.remove(0),
        Ok(_) => return api_error(StatusCode::BAD_GATEWAY, "The push service gave no answer."),
        Err(error) => return api_error(StatusCode::BAD_GATEWAY, format!("This computer couldn't reach the push service: {error}")),
    };
    let sent = match sent {
        (token, Ok(id)) => [(token, id)],
        (_, Err(code)) => return Json(json!({ "delivered": false, "error": code })).into_response(),
    };
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        match state.push.receipts(&sent).await.pop() {
            Some((_, Ok(()))) => return Json(json!({ "delivered": true })).into_response(),
            Some((_, Err(code))) => return Json(json!({ "delivered": false, "error": code })).into_response(),
            None => {}
        }
    }
    // accepted, its fate not known yet: the phone itself is the better judge
    Json(json!({ "delivered": Value::Null })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "ExponentPushToken[abcdefghijklmnop]";

    fn phone(token: &str) -> Phone {
        Phone { token: token.into(), name: None, computer: Some("jsh:one".into()), prefs: Prefs::default(), seen_ms: 0, relayed: false, paired: String::new() }
    }

    fn note(session: Option<&str>, title: &str, body: &str, sound: &str) -> TerminalNotification {
        TerminalNotification { id: "1".into(), at: String::new(), origin: "bell".into(), session_id: session.map(Into::into),
            session_title: session.map(|_| title.to_string()), title: Some(title.into()), body: Some(body.into()), sound: Some(sound.into()) }
    }

    #[test]
    fn only_expo_addresses_are_kept() {
        assert!(is_address(TOKEN) && is_address("ExpoPushToken[abc_DEF-12345]"));
        for bad in ["", "ExponentPushToken[]", "ExponentPushToken[a b c d e f g]", "https://example.com", "ExponentPushToken[abcdefghijk", "ExponentPushToken[abcdefgh]\n"] {
            assert!(!is_address(bad), "{bad}");
        }
    }

    #[test]
    fn a_phone_is_kept_once_until_it_goes_quiet_or_the_pairing_changes() {
        let root = tempfile::tempdir().unwrap();
        let push = Push::new(root.path());
        assert!(push.phones("pair", 0).is_empty());
        push.remember(phone(TOKEN), "pair", 1000).unwrap();
        let mut again = phone(TOKEN);
        again.prefs.finished = false;
        push.remember(again, "pair", 2000).unwrap();
        let kept = push.phones("pair", 2000);
        assert_eq!((kept.len(), kept[0].prefs.finished), (1, false));
        assert!(push.phones("another", 2000).is_empty(), "a new pairing token ends what the old one allowed");
        assert_eq!(push.phones("pair", 2000 + KEEP_MS - 1).len(), 1);
        assert!(push.phones("pair", 2000 + KEEP_MS).is_empty());
        let mut away = phone("ExponentPushToken[throughanaccount]");
        away.relayed = true;
        push.remember(away, "pair", 2000).unwrap();
        assert_eq!(push.phones("another", 2000).len(), 1, "an account's phone never had the pairing token");
        assert_eq!(push.phones("pair", 2000 + KEEP_RELAYED_MS).len(), 1, "and is let go sooner");
        push.forget(TOKEN).unwrap();
        assert_eq!(push.phones("pair", 2000).len(), 1);
    }

    #[test]
    fn an_agents_own_hook_does_not_ring_again() {
        assert_eq!(kind(&note(None, "Claude", "Finished", "done")), None);
        assert_eq!(kind(&note(None, "Claude", "Needs input", "attention")), None);
        assert_eq!(kind(&note(None, "Nightly build", "Finished", "done")), Some(Kind::Finished));
        assert_eq!(kind(&note(Some("s"), "Claude", "Finished", "done")), Some(Kind::Finished));
        assert_eq!(kind(&note(Some("s"), "Fix login", "Run tests?", "attention")), Some(Kind::NeedsYou));
    }

    #[test]
    fn a_push_says_what_the_phone_asked_for() {
        let mut p = phone(TOKEN);
        let done = note(Some("s1"), "Fix login", "All 12 tests\n  pass now.", "done");
        let m = message(&p, &done, Kind::Finished, true).unwrap();
        assert_eq!((m["title"].as_str(), m["body"].as_str()), (Some("Fix login"), Some("All 12 tests pass now.")));
        assert_eq!((m["data"]["sessionId"].as_str(), m["data"]["computer"].as_str(), m["collapseId"].as_str()), (Some("s1"), Some("jsh:one"), Some("bro-s1")));
        assert_eq!(message(&p, &note(Some("s1"), "Fix login", "Task finished", "done"), Kind::Finished, false).unwrap()["body"], "Finished");
        assert_eq!(message(&p, &note(Some("s1"), "Fix login", "Run tests?", "attention"), Kind::NeedsYou, false).unwrap()["body"], "Needs you: Run tests?");
        let long = message(&p, &note(Some("s1"), "Fix login", &"word ".repeat(200), "done"), Kind::Finished, false).unwrap();
        assert!(long["body"].as_str().unwrap().chars().count() <= BODY_CHARS + 1 && long["body"].as_str().unwrap().ends_with("word…"));

        p.prefs.details = false;
        let m = message(&p, &done, Kind::Finished, false).unwrap();
        assert_eq!((m["title"].as_str(), m["body"].as_str()), (Some("Bro"), Some("A session finished")));
        assert!(!m.to_string().contains("Fix login") && !m.to_string().contains("tests"), "nothing of the session leaves this computer");

        p.prefs.away_only = true;
        assert!(message(&p, &done, Kind::Finished, true).is_none());
        assert!(message(&p, &done, Kind::Finished, false).is_some());
        p.prefs.muted = vec!["s1".into()];
        assert!(message(&p, &done, Kind::Finished, false).is_none());
        p.prefs = Prefs { finished: false, ..Prefs::default() };
        assert!(message(&p, &done, Kind::Finished, false).is_none());
        assert!(message(&p, &done, Kind::NeedsYou, false).is_some());
    }
}
