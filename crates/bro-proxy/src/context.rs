//! Context guard for third-party upstreams (OpenRouter, Meta, z.ai, any OpenAI- or
//! Anthropic-compatible provider): keeps Claude Code and Codex from walking into a model's
//! context window when the provider's own numbers can't be trusted.
//!
//! Both agents decide when to compact from the token counts the provider reports. Some report
//! too few (one free OpenRouter model reported the same `input_tokens` on 275 requests in a row
//! while the conversation grew thirtyfold), so the agent never compacts and the request finally
//! fails with "maximum context length is N tokens". The guard, per request:
//!
//! * **Counts what the request holds** ([`estimate_tokens`]): text at four characters a token
//!   (each CJK character one), a flat cost per image or file, encrypted reasoning and base64
//!   left out. No tokenizer: models count differently anyway, and this only has to be close.
//! * **Floors the reported usage** at that count ([`Guard::floor_usage`] and friends), so the
//!   agent sees at least what it sent. bro's own usage records keep the provider's numbers.
//! * **Refuses a request well past the window** before sending it ([`Guard::preflight`]), with
//!   the error the agent knows.
//! * **Names a provider's overflow error the way each agent knows it** ([`is_overflow`],
//!   [`Guard::normalize`]): Claude Code reads "prompt is too long: N tokens > M maximum", Codex
//!   the `context_length_exceeded` code. A limit the error names is remembered for the model
//!   (`bro_core::catalogue::learn_context_window`), so the next launch tells the agent.

use crate::anthropic::{DeltaUsage, StreamEvent, Usage};
use crate::errors::{ErrorKind, ProxyError};
use crate::{ContextWindowFn, Dialect, LearnWindowFn, ProxyOptions, Route, Upstream};
use bytes::Bytes;
use parking_lot::Mutex;
use regex::{Regex, RegexSet};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// Most tokens counted for one image, PDF or other attached file: a large picture's cost, whatever
/// its base64 size. Smaller encoded files count less (see [`media_tokens`]), a linked one the most.
const MEDIA_TOKENS: u64 = 1_500;
/// Fewest tokens counted for an attached file (a tiny image).
const MEDIA_MIN: u64 = 85;
/// The floor only moves a reported count that is this many tokens short (and a tenth of the
/// request): small differences are tokenizers disagreeing, not a provider under-reporting.
const FLOOR_SLACK: u64 = 2_000;
/// A string this long under a `data` key, or starting `data:`, is an encoded file, not text.
const ENCODED_MIN: usize = 512;
/// The count can run a third high on a model whose tokenizer packs text tightly, so a request is
/// refused before sending only when it is this far past the window (as a fraction of it).
const PREFLIGHT_SLACK: u64 = 4;
/// How long a model's window lookup is reused.
const WINDOW_TTL: Duration = Duration::from_secs(60);

/// Whether the guard watches this upstream: providers reached with an API key. Claude and ChatGPT
/// logins report usage the agents already trust, and their errors are already in the agents' terms.
pub(crate) fn applies(up: &Upstream) -> bool {
    match up {
        Upstream::OpenAiChat { .. } | Upstream::OpenAiResponses { .. } | Upstream::GeminiCodeAssist { .. } => true,
        Upstream::Anthropic { base_url, .. } => !base_url.to_lowercase().contains("api.anthropic.com"),
        _ => false,
    }
}

// ------------------------------------------------------------------ counting

#[derive(Default)]
struct Tally {
    /// UTF-8 bytes of ordinary text (four to a token)
    bytes: u64,
    /// CJK characters (one token each)
    dense: u64,
    /// tokens for attached files
    media: u64,
}

impl Tally {
    fn text(&mut self, s: &str) {
        if s.is_ascii() {
            self.bytes += s.len() as u64;
            return;
        }
        for c in s.chars() {
            if is_dense(c) {
                self.dense += 1;
            } else {
                self.bytes += c.len_utf8() as u64;
            }
        }
    }

    fn tokens(&self) -> u64 {
        self.dense + self.bytes.div_ceil(4) + self.media
    }
}

/// Scripts whose characters are about a token each.
fn is_dense(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF)
}

/// Content blocks that are a picture or a file, in any of the dialects.
fn is_media(o: &serde_json::Map<String, Value>) -> bool {
    matches!(
        o.get("type").and_then(Value::as_str),
        Some("image" | "input_image" | "image_url" | "document" | "input_file" | "file" | "input_audio")
    )
}

/// The longest string inside a value (an attached file's base64, or its URL).
fn longest_string(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len(),
        Value::Object(o) => o.values().map(longest_string).max().unwrap_or(0),
        Value::Array(a) => a.iter().map(longest_string).max().unwrap_or(0),
        _ => 0,
    }
}

/// Tokens for one attached file: by its encoded size when it carries one, else a large picture's.
fn media_tokens(encoded_len: usize) -> u64 {
    if encoded_len < 1_024 && encoded_len > 0 {
        // a URL or a tiny inline file
        return if encoded_len < 64 { MEDIA_MIN } else { MEDIA_TOKENS };
    }
    (encoded_len as u64 / 200).clamp(MEDIA_MIN, MEDIA_TOKENS)
}

fn walk(v: &Value, key: Option<&str>, t: &mut Tally) {
    match v {
        Value::String(s) => {
            if matches!(key, Some("encrypted_content" | "signature")) {
                return;
            }
            if s.len() >= ENCODED_MIN && (s.starts_with("data:") || key == Some("data")) {
                if s.starts_with("data:") {
                    t.media += media_tokens(s.len());
                }
                return;
            }
            t.text(s);
        }
        Value::Object(o) => {
            if is_media(o) {
                t.media += media_tokens(longest_string(v));
                return;
            }
            for (k, x) in o {
                t.bytes += k.len() as u64;
                walk(x, Some(k), t);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| walk(x, key, t)),
        Value::Number(n) => t.bytes += n.to_string().len() as u64,
        Value::Bool(_) => t.bytes += 4,
        Value::Null => {}
    }
}

/// About how many input tokens a request body holds (any dialect: its instructions, tools and
/// conversation all count).
pub fn estimate_tokens(body: &Value) -> u64 {
    let mut t = Tally::default();
    walk(body, None, &mut t);
    t.tokens()
}

// ------------------------------------------------------------------ overflow errors

/// Providers' ways of saying the prompt is past the window (pi's and opencode's lists, which are
/// checked live against many providers, plus a few more).
static OVERFLOW: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?i)prompt (?:is )?too long",
        r"(?i)prompt exceeds max length",
        r"(?i)\brequest_too_large\b",
        r"(?i)input is too long for (?:the )?requested model",
        r"(?i)exceeds the context window",
        r"(?i)exceeds (?:the )?(?:model'?s )?maximum context length",
        r"(?i)maximum context length is \d",
        r"(?i)context window (?:exceeded|exceeds limit)",
        r"(?i)input token count.*exceeds the maximum",
        r"(?i)maximum prompt length is \d",
        r"(?i)reduce the length of the (?:messages|input|prompt)",
        r"(?i)exceeds (?:the )?maximum allowed input length",
        r"(?i)is longer than the model'?s context length",
        r"(?i)exceeds the available context size",
        r"(?i)greater than the context length",
        r"(?i)exceeded model token limit",
        r"(?i)too large for model with \d+ maximum context length",
        r"(?i)configured context size is",
        r"(?i)exceeded (?:max )?context length",
        r"(?i)range of input length should be",
        r"(?i)context[_ ](?:length|window)[_ ]exceeded",
        r"(?i)model_context_window_exceeded",
        r"(?i)too many (?:input )?tokens",
        r"(?i)token limit exceeded",
    ])
    .expect("overflow patterns")
});

/// Wordings that look like overflow but are limits on rate or spend.
static NOT_OVERFLOW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)rate.?limit|too many requests|per (?:minute|min|hour|day)|\btpm\b|throttl|quota|credits?\b").expect("pattern"));

/// Whether an upstream error message says the prompt didn't fit the model's window.
pub fn is_overflow(message: &str) -> bool {
    OVERFLOW.is_match(message) && !NOT_OVERFLOW.is_match(message)
}

fn number(s: &str) -> Option<u64> {
    s.replace([',', '_'], "").parse().ok()
}

/// The window an overflow error names ("maximum context length is 1048576 tokens",
/// "> 200000 maximum", "context length of 131072").
pub fn limit_in(message: &str) -> Option<u64> {
    static RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"(?i)maximum context length (?:is|of) (\d[\d,]*)",
            r"(?i)>\s*(\d[\d,]*)\s*maximum",
            r"(?i)context (?:length|window|size) (?:is|of) (\d[\d,]*)",
            r"(?i)maximum (?:of )?(\d[\d,]*) tokens",
            r"(?i)(\d[\d,]*) maximum context length",
            r"(?i)configured context size is (\d[\d,]*)",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("pattern"))
        .collect()
    });
    RES.iter().find_map(|re| re.captures(message).and_then(|c| number(&c[1]))).filter(|n| *n >= 1_024)
}

/// How big an overflow error says the request was ("you requested about 1052296 tokens").
fn requested_in(message: &str) -> Option<u64> {
    static RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [r"(?i)requested (?:about )?(\d[\d,]*)", r"(?i)too long:\s*(\d[\d,]*) tokens", r"(?i)(\d[\d,]*) tokens?\s*>", r"(?i)prompt has (\d[\d,]*) tokens"]
            .iter()
            .map(|p| Regex::new(p).expect("pattern"))
            .collect()
    });
    RES.iter().find_map(|re| re.captures(message).and_then(|c| number(&c[1])))
}

/// The one wording both agents act on: Claude Code compacts on exactly this message, and Codex
/// gets it with the `context_length_exceeded` code.
fn overflow_message(tokens: u64, limit: u64) -> String {
    format!("prompt is too long: {tokens} tokens > {limit} maximum")
}

/// The hub error kind for an overflow, as the inbound dialect's encoder should render it.
fn hub_kind(inbound: Dialect) -> &'static str {
    match inbound {
        Dialect::Anthropic => "invalid_request_error",
        _ => crate::errors::CONTEXT_OVERFLOW_TYPE,
    }
}

// ------------------------------------------------------------------ windows

static WINDOWS: LazyLock<Mutex<HashMap<String, (Instant, Option<u64>)>>> = LazyLock::new(Default::default);

/// The model's context window as bro knows it (cached briefly; the lookup reads files).
async fn window_for(model: &str, lookup: Option<&ContextWindowFn>) -> Option<u64> {
    if model.is_empty() {
        return None;
    }
    if let Some(f) = lookup {
        return f(model);
    }
    if let Some((at, w)) = WINDOWS.lock().get(model)
        && at.elapsed() < WINDOW_TTL
    {
        return *w;
    }
    let m = model.to_string();
    let w = tokio::task::spawn_blocking(move || bro_core::catalogue::context_window_for(&m)).await.ok().flatten();
    WINDOWS.lock().insert(model.to_string(), (Instant::now(), w));
    w
}

/// Remember a window a provider's error named (off the async threads), and forget the cached one.
fn learn(model: &str, limit: u64, store: Option<&LearnWindowFn>) {
    let m = model.to_string();
    WINDOWS.lock().remove(&m);
    if let Some(f) = store {
        f(&m, limit);
        return;
    }
    // outside the proxy's runtime (unit tests) there's nowhere to write it from
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    rt.spawn_blocking(move || match bro_core::catalogue::learn_context_window(&m, limit) {
        Ok(true) => tracing::info!(model = %m, limit, "learned the model's context window from the provider's error"),
        Ok(false) => {}
        Err(e) => tracing::warn!(model = %m, "couldn't save the model's context window: {e:#}"),
    });
}

/// Routes and models already warned about, so the log says it once.
static WARNED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

// ------------------------------------------------------------------ the guard

/// One request's guard: what it holds and the window it must fit.
#[derive(Clone)]
pub(crate) struct Guard {
    pub estimate: u64,
    pub window: Option<u64>,
    model: String,
    route: String,
    inbound: Dialect,
    learn: Option<LearnWindowFn>,
}

impl Guard {
    /// The guard for a request on `route` (None when the upstream reports trustworthy numbers).
    pub async fn new(opts: &ProxyOptions, route: &Route, inbound: Dialect, model: &str, body: &Value) -> Option<Guard> {
        if !applies(&route.upstream) {
            return None;
        }
        Some(Guard {
            estimate: estimate_tokens(body),
            window: window_for(model, opts.context_window.as_ref()).await,
            model: model.to_string(),
            route: route.id.clone(),
            inbound,
            learn: opts.learn_context_window.clone(),
        })
    }

    /// Refuse a request far past the model's window instead of uploading it to be rejected.
    pub fn preflight(&self) -> Result<(), ProxyError> {
        match self.window {
            Some(w) if self.estimate > w + w / PREFLIGHT_SLACK => {
                tracing::warn!(route = %self.route, model = %self.model, estimate = self.estimate, window = w, "refused a request past the model's context window");
                Err(ProxyError::new(ErrorKind::ContextOverflow, overflow_message(self.estimate, w)))
            }
            _ => Ok(()),
        }
    }

    /// How many tokens to add to a reported input count (`reported` = everything the provider
    /// counted as input, cached or not) so it's at least what the request held.
    fn shortfall(&self, reported: u64) -> u64 {
        let short = self.estimate.saturating_sub(reported);
        if short <= FLOOR_SLACK || short * 10 <= self.estimate {
            return 0;
        }
        if short * 5 > self.estimate {
            let key = format!("{}\u{0}{}", self.route, self.model);
            if WARNED.lock().insert(key) {
                tracing::warn!(
                    route = %self.route, model = %self.model, reported, estimate = self.estimate,
                    "the provider reports fewer input tokens than the request holds: the agent sees the larger count"
                );
            }
        }
        short
    }

    /// Floor hub (Anthropic) usage: input + cache reads + cache writes ≥ the estimate.
    pub fn floor_usage(&self, u: &mut Usage) {
        let reported = u.input_tokens + u.cache_read_input_tokens.unwrap_or(0) + u.cache_creation_input_tokens.unwrap_or(0);
        u.input_tokens += self.shortfall(reported);
    }

    /// Floor a hub `message_delta` usage that carries an input count.
    pub fn floor_delta(&self, u: &mut DeltaUsage) {
        if let Some(input) = u.input_tokens {
            let reported = input + u.cache_read_input_tokens.unwrap_or(0) + u.cache_creation_input_tokens.unwrap_or(0);
            u.input_tokens = Some(input + self.shortfall(reported));
        }
    }

    /// Floor a usage object as `dialect` writes it. Returns whether it changed.
    pub fn floor_json(&self, dialect: Dialect, u: &mut Value) -> bool {
        let get = |u: &Value, k: &str| u.get(k).and_then(Value::as_u64);
        let (input_key, reported) = match dialect {
            Dialect::Anthropic => {
                let Some(input) = get(u, "input_tokens") else { return false };
                ("input_tokens", input + get(u, "cache_read_input_tokens").unwrap_or(0) + get(u, "cache_creation_input_tokens").unwrap_or(0))
            }
            Dialect::Responses => match get(u, "input_tokens") {
                Some(input) => ("input_tokens", input),
                None => return false,
            },
            Dialect::Chat => match get(u, "prompt_tokens") {
                Some(input) => ("prompt_tokens", input),
                None => return false,
            },
            Dialect::Gemini => return false,
        };
        let add = self.shortfall(reported);
        if add == 0 {
            return false;
        }
        let input = get(u, input_key).unwrap_or(0);
        u[input_key] = json!(input + add);
        if let Some(total) = get(u, "total_tokens") {
            u["total_tokens"] = json!(total + add);
        }
        true
    }

    /// Floor the usage in a complete (non-streaming) response body of `dialect`.
    pub fn floor_body(&self, dialect: Dialect, v: &mut Value) -> bool {
        match v.get_mut("usage") {
            Some(u) => self.floor_json(dialect, u),
            None => false,
        }
    }

    /// The overflow error the agent knows, for an upstream message that says the prompt didn't fit.
    fn overflow_error(&self, message: &str) -> ProxyError {
        let limit = limit_in(message);
        if let Some(l) = limit {
            learn(&self.model, l, self.learn.as_ref());
        }
        let limit = limit.or(self.window).unwrap_or(0);
        let tokens = requested_in(message).unwrap_or(self.estimate).max(limit + 1);
        tracing::warn!(route = %self.route, model = %self.model, upstream = message, "context overflow from the provider");
        ProxyError::new(ErrorKind::ContextOverflow, overflow_message(tokens, limit))
    }

    /// An upstream error, renamed as the agent's context overflow when that's what it is.
    pub fn normalize(&self, e: ProxyError) -> ProxyError {
        if matches!(e.kind, ErrorKind::RateLimit | ErrorKind::Authentication | ErrorKind::Permission | ErrorKind::ContextOverflow) {
            return e;
        }
        let raw = e.raw.as_ref().map(|r| String::from_utf8_lossy(&r.body).into_owned()).unwrap_or_default();
        if is_overflow(&e.message) || is_overflow(&raw) {
            let mut out = self.overflow_error(if is_overflow(&e.message) { &e.message } else { &raw });
            out.retry_after = None;
            return out;
        }
        e
    }

    /// Rename a hub error event that is an overflow; floor hub usage. For translated streams.
    pub fn hub_event(&self, ev: &mut StreamEvent) {
        match ev {
            StreamEvent::MessageStart { message } => self.floor_usage(&mut message.usage),
            StreamEvent::MessageDelta { usage, .. } => self.floor_delta(usage),
            StreamEvent::Error { error } if is_overflow(&error.message) => {
                let e = self.overflow_error(&error.message);
                error.kind = hub_kind(self.inbound).into();
                error.message = e.message;
            }
            _ => {}
        }
    }

    /// Floor usage and rename overflow errors in one same-dialect SSE event's JSON. Returns whether
    /// it changed.
    fn sse_event(&self, dialect: Dialect, v: &mut Value) -> bool {
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("").to_string();
        match dialect {
            Dialect::Anthropic => match kind.as_str() {
                "message_start" => v.pointer_mut("/message/usage").is_some_and(|u| self.floor_json(dialect, u)),
                "message_delta" => v.get_mut("usage").is_some_and(|u| self.floor_json(dialect, u)),
                "error" => {
                    let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("").to_string();
                    if !is_overflow(&msg) {
                        return false;
                    }
                    let e = self.overflow_error(&msg);
                    v["error"] = json!({ "type": "invalid_request_error", "message": e.message });
                    true
                }
                _ => false,
            },
            Dialect::Responses => match kind.as_str() {
                "response.completed" | "response.incomplete" | "response.done" => {
                    v.pointer_mut("/response/usage").is_some_and(|u| self.floor_json(dialect, u))
                }
                "response.failed" | "error" => {
                    let at = if kind == "error" { "" } else { "/response" };
                    let err = v.pointer(&format!("{at}/error")).cloned().unwrap_or_else(|| v.clone());
                    let msg = err.get("message").and_then(Value::as_str).unwrap_or("").to_string();
                    if !is_overflow(&msg) {
                        return false;
                    }
                    let e = self.overflow_error(&msg);
                    let body = json!({ "type": "invalid_request_error", "code": "context_length_exceeded", "message": e.message });
                    if kind == "error" {
                        v["code"] = json!("context_length_exceeded");
                        v["message"] = json!(e.message);
                        if v.get("error").is_some() {
                            v["error"] = body;
                        }
                    } else if let Some(r) = v.get_mut("response") {
                        r["error"] = body;
                    }
                    true
                }
                _ => false,
            },
            Dialect::Chat => {
                let mut changed = false;
                if let Some(u) = v.get_mut("usage").filter(|u| !u.is_null()) {
                    changed |= self.floor_json(dialect, u);
                }
                let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("").to_string();
                if !msg.is_empty() && is_overflow(&msg) {
                    let e = self.overflow_error(&msg);
                    v["error"] = json!({ "message": e.message, "type": "invalid_request_error", "param": null, "code": "context_length_exceeded" });
                    changed = true;
                }
                changed
            }
            Dialect::Gemini => false,
        }
    }
}

// ------------------------------------------------------------------ same-dialect streams

/// Re-frames a same-dialect SSE stream event by event, rewriting only the events that carry usage
/// or an error (the rest go out byte for byte, as soon as each is complete).
pub(crate) struct SseRewriter {
    guard: Guard,
    dialect: Dialect,
    buf: Vec<u8>,
    /// how far `buf` was searched for an event's end
    scanned: usize,
}

impl SseRewriter {
    pub fn new(guard: Guard, dialect: Dialect) -> Self {
        SseRewriter { guard, dialect, buf: Vec::new(), scanned: 0 }
    }

    /// End of the first complete event in `buf` (past its blank line), from `scanned` on.
    fn event_end(&mut self) -> Option<usize> {
        let b = &self.buf;
        let mut i = self.scanned;
        while i < b.len() {
            if b[i] == b'\n' {
                match (b.get(i + 1), b.get(i + 2)) {
                    (Some(b'\n'), _) => return Some(i + 2),
                    (Some(b'\r'), Some(b'\n')) => return Some(i + 3),
                    (None, _) | (Some(b'\r'), None) => break,
                    _ => {}
                }
            }
            i += 1;
        }
        self.scanned = i.saturating_sub(2).max(self.scanned);
        None
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(end) = self.event_end() {
            let event: Vec<u8> = self.buf.drain(..end).collect();
            self.scanned = 0;
            out.push(self.rewrite(event));
        }
        out
    }

    /// Whatever is left when the upstream ends (an event without its blank line).
    pub fn finish(&mut self) -> Option<Bytes> {
        if self.buf.is_empty() {
            return None;
        }
        let rest = std::mem::take(&mut self.buf);
        Some(self.rewrite(rest))
    }

    fn rewrite(&self, event: Vec<u8>) -> Bytes {
        let interesting = memchr::memmem::find(&event, b"usage").is_some()
            || memchr::memmem::find(&event, b"error").is_some()
            || memchr::memmem::find(&event, b"failed").is_some();
        if !interesting {
            return Bytes::from(event);
        }
        let text = String::from_utf8_lossy(&event);
        let mut name = None;
        let mut data = Vec::new();
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("event:") {
                name = Some(v.trim().to_string());
            } else if let Some(v) = line.strip_prefix("data:") {
                data.push(v.strip_prefix(' ').unwrap_or(v));
            }
        }
        let Ok(mut v) = serde_json::from_str::<Value>(&data.join("\n")) else { return Bytes::from(event) };
        if !self.guard.sse_event(self.dialect, &mut v) {
            return Bytes::from(event);
        }
        let mut out = String::new();
        if let Some(n) = name {
            out.push_str(&format!("event: {n}\n"));
        }
        out.push_str(&format!("data: {}\n\n", serde_json::to_string(&v).unwrap_or_default()));
        Bytes::from(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn guard(estimate: u64, window: Option<u64>, inbound: Dialect) -> Guard {
        Guard { estimate, window, model: "test/model".into(), route: "r".into(), inbound, learn: Some(Arc::new(|_: &str, _| {})) }
    }

    #[test]
    fn counts_text_not_encoded_files() {
        let text = "x".repeat(4_000);
        let base = estimate_tokens(&json!({ "input": [{ "type": "message", "content": [{ "type": "input_text", "text": text }] }] }));
        assert!((1_000..1_100).contains(&base), "{base}");
        let picture = format!("data:image/png;base64,{}", "A".repeat(400_000));
        let with_image = estimate_tokens(&json!({ "input": [
            { "type": "message", "content": [{ "type": "input_text", "text": text }, { "type": "input_image", "image_url": picture }] },
            { "type": "reasoning", "encrypted_content": "B".repeat(200_000) }
        ] }));
        assert!(with_image > base + MEDIA_TOKENS - 10 && with_image < base + MEDIA_TOKENS + 100, "{with_image}");
        let anthropic_image = estimate_tokens(&json!({ "messages": [{ "role": "user", "content": [{ "type": "image", "source": { "type": "base64", "data": "C".repeat(300_000) } }] }] }));
        assert!(anthropic_image < MEDIA_TOKENS + 50, "{anthropic_image}");
        // a CJK character is about a token
        assert_eq!(estimate_tokens(&json!("漢字漢字")), 4);
    }

    #[test]
    fn knows_overflow_wordings() {
        for m in [
            "This endpoint's maximum context length is 1048576 tokens. However, you requested about 1052296 tokens (1047087 of text input, 5209 of tool input).",
            "prompt is too long: 212345 tokens > 200000 maximum",
            "Your input exceeds the context window of this model. Please adjust your input and try again.",
            "This model's maximum context length is 131072 tokens. However, your messages resulted in 140000 tokens.",
            "input length and `max_tokens` exceed context limit; context_length_exceeded",
            "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
            "Requested input length 70000 exceeds maximum allowed input length of 65536 tokens",
            "model_context_window_exceeded",
            "the request exceeds the available context size, try increasing it",
        ] {
            assert!(is_overflow(m), "{m}");
        }
        for m in [
            "Rate limit reached for tokens per min (TPM): Limit 30000",
            "Too many tokens per minute, slow down",
            "Too many requests",
            "insufficient credits",
            "invalid api key",
        ] {
            assert!(!is_overflow(m), "{m}");
        }
    }

    #[test]
    fn reads_limits_out_of_errors() {
        assert_eq!(limit_in("This endpoint's maximum context length is 1048576 tokens. However, you requested about 1052296 tokens"), Some(1_048_576));
        assert_eq!(limit_in("prompt is too long: 212345 tokens > 200000 maximum"), Some(200_000));
        assert_eq!(limit_in("This model's maximum context length is 131,072 tokens"), Some(131_072));
        assert_eq!(requested_in("However, you requested about 1052296 tokens"), Some(1_052_296));
        assert_eq!(requested_in("prompt is too long: 212345 tokens > 200000 maximum"), Some(212_345));
    }

    #[test]
    fn floors_frozen_usage_in_every_dialect() {
        let g = guard(900_000, Some(1_048_576), Dialect::Responses);
        let mut u = json!({ "input_tokens": 365_339, "input_tokens_details": { "cached_tokens": 365_300 }, "output_tokens": 200, "total_tokens": 365_539 });
        assert!(g.floor_json(Dialect::Responses, &mut u));
        assert_eq!(u["input_tokens"], 900_000);
        assert_eq!(u["total_tokens"], 900_200);
        // a provider that counts more than the estimate is left alone
        let mut u = json!({ "input_tokens": 950_000, "output_tokens": 10, "total_tokens": 950_010 });
        assert!(!g.floor_json(Dialect::Responses, &mut u));
        // Anthropic: cached input counts toward what was reported
        let mut u = json!({ "input_tokens": 10, "cache_read_input_tokens": 600_000, "cache_creation_input_tokens": 0, "output_tokens": 1 });
        assert!(g.floor_json(Dialect::Anthropic, &mut u));
        assert_eq!(u["input_tokens"], 300_000);
        let mut u = json!({ "prompt_tokens": 1_000, "completion_tokens": 5, "total_tokens": 1_005 });
        assert!(g.floor_json(Dialect::Chat, &mut u));
        assert_eq!(u["prompt_tokens"], 900_000);
        assert_eq!(u["total_tokens"], 900_005);
        let mut hub = Usage { input_tokens: 5, output_tokens: 1, cache_creation_input_tokens: None, cache_read_input_tokens: Some(100) };
        g.floor_usage(&mut hub);
        assert_eq!(hub.input_tokens + 100, 900_000);
    }

    #[test]
    fn refuses_only_well_past_the_window() {
        assert!(guard(1_100_000, Some(1_048_576), Dialect::Responses).preflight().is_ok());
        let e = guard(1_400_000, Some(1_048_576), Dialect::Responses).preflight().unwrap_err();
        assert_eq!(e.kind, ErrorKind::ContextOverflow);
        assert_eq!(e.body_for(Dialect::Responses)["error"]["code"], "context_length_exceeded");
        assert_eq!(e.body_for(Dialect::Anthropic)["error"]["type"], "invalid_request_error");
        assert_eq!(e.message, "prompt is too long: 1400000 tokens > 1048576 maximum");
        assert!(guard(9_000_000, None, Dialect::Responses).preflight().is_ok());
    }

    #[test]
    fn renames_upstream_overflow_errors() {
        let g = guard(1_000_000, Some(1_048_576), Dialect::Responses);
        let body = br#"{"error":{"message":"This endpoint's maximum context length is 1048576 tokens. However, you requested about 1052296 tokens (1047087 of text input, 5209 of tool input).","code":400,"metadata":{"provider_name":null}}}"#;
        let e = ProxyError::from_upstream(400, &http::HeaderMap::new(), body).with_raw(Dialect::Responses, 400, &http::HeaderMap::new(), Bytes::from_static(body));
        let n = g.normalize(e);
        assert!(n.raw.is_none(), "the provider's own body must not reach the agent");
        assert_eq!(n.status, 400);
        assert_eq!(n.message, "prompt is too long: 1052296 tokens > 1048576 maximum");
        assert_eq!(n.body_for(Dialect::Responses)["error"]["code"], "context_length_exceeded");
        let other = g.normalize(ProxyError::from_upstream(400, &http::HeaderMap::new(), br#"{"error":{"message":"bad tool schema"}}"#));
        assert_eq!(other.kind, ErrorKind::InvalidRequest);
    }

    #[test]
    fn rewrites_only_usage_and_error_events() {
        let g = guard(800_000, Some(1_048_576), Dialect::Responses);
        let mut rw = SseRewriter::new(g, Dialect::Responses);
        let stream = concat!(
            "event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\r\n\r\n",
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":365339,\"output_tokens\":2,\"total_tokens\":365341}}}\n\n",
        );
        // split mid-event and mid-terminator
        let bytes = stream.as_bytes();
        let mut out = Vec::new();
        for part in [&bytes[..40], &bytes[40..95], &bytes[95..bytes.len() - 1], &bytes[bytes.len() - 1..]] {
            out.extend(rw.push(part));
        }
        assert!(rw.finish().is_none());
        assert_eq!(out.len(), 2);
        assert_eq!(&out[0][..], &bytes[..out[0].len()], "untouched events go out byte for byte");
        let done = String::from_utf8(out[1].to_vec()).unwrap();
        assert!(done.starts_with("event: response.completed\ndata: "), "{done}");
        assert!(done.contains("\"input_tokens\":800000") && done.contains("\"total_tokens\":800002"), "{done}");

        let g = guard(10, None, Dialect::Anthropic);
        let mut rw = SseRewriter::new(g, Dialect::Anthropic);
        let out = rw.push(b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"message\":\"maximum context length is 202752 tokens, you requested about 210000 tokens\"}}\n\n");
        let text = String::from_utf8(out[0].to_vec()).unwrap();
        assert!(text.contains("prompt is too long: 210000 tokens > 202752 maximum") && text.contains("invalid_request_error"), "{text}");
    }

    #[test]
    fn translated_events_get_the_dialects_overflow() {
        let g = guard(1, None, Dialect::Responses);
        let mut ev = StreamEvent::error("api_error", "Input is too long for requested model.");
        g.hub_event(&mut ev);
        let StreamEvent::Error { error } = &ev else { panic!() };
        assert_eq!(ErrorKind::from_anthropic_type(&error.kind), Some(ErrorKind::ContextOverflow));
        let g = guard(1, None, Dialect::Anthropic);
        let mut ev = StreamEvent::error("api_error", "Input is too long for requested model.");
        g.hub_event(&mut ev);
        let StreamEvent::Error { error } = &ev else { panic!() };
        assert_eq!(error.kind, "invalid_request_error");
        assert!(error.message.starts_with("prompt is too long: "));
    }
}
