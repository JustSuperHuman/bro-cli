//! Request flow for the three completion endpoints: parse, map the model, then
//! either pass through (same dialect) or translate via the Anthropic hub, send
//! upstream and render the response/stream in the inbound dialect.

use crate::anthropic::{Accumulator, MessagesRequest, MessagesResponse, events_from_message};
use crate::errors::{ErrorKind, ProxyError};
use crate::events::Recorder;
use crate::models::{self, Resolved};
use crate::openai::{ChatRequest, ChatResponse, ResponsesRequest};
use crate::pipeline::{self, Decoder, Encoder, Pipeline};
use crate::sse::SseParser;
use crate::state::AppState;
use crate::translate::{self, Target, a2chat, a2gemini, a2responses, chat2a, responses2a};
use crate::upstream::{self, ByteStream, Endpoint, UpstreamCall, UpstreamResponse, chatgpt};
use crate::util::short_hash;
use crate::{Dialect, Route, Upstream};
use axum::body::Body;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::StreamExt;
use http::{HeaderMap, HeaderValue, StatusCode};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// How long to hold a translated stream back waiting for its first content, so
/// early upstream errors can still be returned with a real HTTP status.
const PRIME_LIMIT: Duration = Duration::from_secs(10);

pub(crate) async fn handle(
    state: Arc<AppState>,
    inbound: Dialect,
    route_id: String,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(route) = state.route(&route_id) else {
        return ProxyError::new(
            ErrorKind::NotFound,
            format!("unknown proxy route '{route_id}'"),
        )
        .into_response(inbound);
    };
    let mut slot = Some(Recorder::new(state.clone(), &route, inbound));
    match run(&state, &route, inbound, &headers, &body, &mut slot).await {
        Ok(resp) => resp,
        Err(e) => {
            if let Some(rec) = slot.take() {
                rec.finish(e.status_for(inbound), Some(e.message.clone()));
            }
            e.into_response(inbound)
        }
    }
}

struct Ctx<'a> {
    state: &'a AppState,
    route: &'a Route,
    inbound: Dialect,
    headers: &'a HeaderMap,
    client_model: String,
    stream: bool,
    resolved: Resolved,
    codex_auth: Option<bro_core::creds::CodexAuth>,
    chatgpt: bool,
    /// Request compression's memo entries, recorded once the request went upstream
    trim: Option<crate::trim::Commit>,
    /// Third-party upstreams: the request's size and its model's window (see [`crate::context`])
    guard: Option<crate::context::Guard>,
}

async fn run(
    state: &AppState,
    route: &Route,
    inbound: Dialect,
    headers: &HeaderMap,
    body: &Bytes,
    slot: &mut Option<Recorder>,
) -> Result<Response, ProxyError> {
    let json: Value = serde_json::from_slice(body).map_err(|e| match headers.get(http::header::CONTENT_ENCODING).and_then(|v| v.to_str().ok()) {
        Some(enc) if !enc.eq_ignore_ascii_case("identity") => ProxyError::invalid(format!("bro-proxy can't read a compressed request body (content-encoding: {enc}); send it uncompressed")),
        _ => ProxyError::invalid(format!("request body is not valid JSON: {e}")),
    })?;
    if !json.is_object() {
        return Err(ProxyError::invalid("request body must be a JSON object"));
    }
    // Optional compression, on the inbound shape (before translation / dispatch).
    let trimmed = state.trim.apply(inbound, json).await;
    if let Some(rec) = slot.as_mut() {
        rec.set_trim(trimmed.tokens);
    }
    let json = trimmed.json;
    let client_model = json
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let stream = json.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let resolved = models::resolve(state, route, &client_model).await;
    if let Some(rec) = slot.as_mut() {
        rec.set_stream(stream);
        rec.set_model(&resolved.model);
    }
    let mut json = json;
    if inbound == Dialect::Responses && crate::context::applies(&route.upstream) {
        dedupe_responses_tools(&mut json);
        if matches!(&route.upstream, Upstream::OpenAiResponses { base_url, .. } if !base_url.to_lowercase().contains("api.openai.com")) {
            custom_tool_history_as_functions(&mut json);
        }
    }
    let guard = crate::context::Guard::new(&state.opts, route, inbound, &resolved.model, &json).await;
    if let Some(g) = &guard {
        g.preflight()?;
    }
    let codex_auth = match &route.upstream {
        Upstream::ChatGptCodex { codex_home } => Some(state.codex_auth(codex_home, false).await?),
        _ => None,
    };
    // proxy mode's Codex logins are all ChatGPT subscriptions
    let chatgpt = codex_auth.as_ref().is_some_and(chatgpt::is_chatgpt_login) || matches!(route.upstream, Upstream::CodexLogins);
    let ctx = Ctx {
        state,
        route,
        inbound,
        headers,
        client_model,
        stream,
        resolved,
        codex_auth,
        chatgpt,
        trim: trimmed.commit,
        guard: guard.clone(),
    };
    let out = if inbound == route.upstream.dialect() {
        passthrough(ctx, json, slot).await
    } else {
        translated(ctx, json, slot).await
    };
    // a provider's own "too long" wording → the one the agent compacts on
    out.map_err(|e| match &guard {
        Some(g) => g.normalize(e),
        None => e,
    })
}

fn endpoint_for(d: Dialect) -> Endpoint {
    match d {
        Dialect::Anthropic | Dialect::Gemini => Endpoint::Messages,
        Dialect::Chat => Endpoint::Chat,
        Dialect::Responses => Endpoint::Responses,
    }
}

// ------------------------------------------------------------------ passthrough

async fn passthrough(
    ctx: Ctx<'_>,
    mut json: Value,
    slot: &mut Option<Recorder>,
) -> Result<Response, ProxyError> {
    let Ctx {
        state,
        route,
        inbound,
        headers,
        stream,
        resolved,
        codex_auth,
        chatgpt,
        trim,
        guard,
        ..
    } = ctx;
    let obj = json.as_object_mut().expect("checked object");
    obj.insert("model".into(), json!(resolved.model));
    let mut upstream_stream = stream;
    let mut collect = false;
    match inbound {
        Dialect::Chat => {
            if let Some(e) = &resolved.effort {
                obj.insert("reasoning_effort".into(), json!(e));
            }
        }
        Dialect::Responses => {
            if let Some(e) = &resolved.effort {
                let r = obj.entry("reasoning").or_insert_with(|| json!({}));
                r["effort"] = json!(e);
            }
            if chatgpt {
                // ChatGPT backend contract (verified in v1): stateless, always streaming,
                // instructions required, no max_output_tokens / sampling params.
                obj.insert("store".into(), json!(false));
                for k in [
                    "max_output_tokens",
                    "temperature",
                    "top_p",
                    "previous_response_id",
                ] {
                    obj.remove(k);
                }
                if obj
                    .get("instructions")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
                {
                    obj.insert(
                        "instructions".into(),
                        json!(a2responses::CHATGPT_DEFAULT_INSTRUCTIONS),
                    );
                }
                if !stream {
                    obj.insert("stream".into(), json!(true));
                    upstream_stream = true;
                    collect = true;
                }
            }
        }
        Dialect::Anthropic | Dialect::Gemini => {}
    }
    let shared = route.upstream.family().is_some();
    let session_key = if shared { conversation_key(inbound, &json, headers) } else { session_of(inbound, &json) };
    let call = UpstreamCall {
        endpoint: endpoint_for(inbound),
        body: Some(Bytes::from(serde_json::to_vec(&json).unwrap_or_default())),
        stream: upstream_stream,
        // Codex's own headers (originator, version, its session and turn metadata) go with it in proxy mode
        client_headers: if inbound == Dialect::Anthropic || matches!(route.upstream, Upstream::CodexLogins) {
            upstream::forwardable_client_headers(headers)
        } else {
            HeaderMap::new()
        },
        session_key,
        translated: false,
        codex_auth,
        user_id: json.pointer("/metadata/user_id").and_then(Value::as_str).filter(|_| inbound == Dialect::Anthropic).map(str::to_string),
    };
    let resp = upstream::send(state, route, &call).await?;
    if let Some(c) = trim {
        state.trim.commit(c);
    }
    let account = resp.account.clone();
    if let Some(rec) = slot.as_mut() {
        rec.set_account(account.clone());
        rec.set_counter(resp.counter.clone());
    }
    if collect {
        let v = pipeline::collect_responses_stream(resp.body).await?;
        let rec = slot.take().expect("recorder");
        finish_json(rec, inbound, &v);
        return Ok(json_response(StatusCode::OK, &v, account.as_deref()));
    }
    // proxy mode: the harness reads every header its backend sends (limits, request ids, Codex's x-codex-*)
    let out_headers = |h: &HeaderMap| if shared { crate::errors::relay_headers(h) } else { passthrough_headers(h) };
    if stream && resp.is_sse() {
        let rec = slot.take().expect("recorder");
        let headers = out_headers(&resp.headers);
        let body = pipeline::passthrough_body(resp.body, inbound, rec, guard);
        return Ok(sse_response(body, account.as_deref(), headers));
    }
    let status = resp.status;
    let headers = out_headers(&resp.headers);
    let bytes = upstream::read_all(resp.body).await?;
    let rec = slot.take().expect("recorder");
    let mut bytes = bytes;
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(mut v) => {
            finish_json(rec, inbound, &v);
            // the agent sees at least what it sent; bro's records keep the provider's numbers
            if let Some(g) = &guard
                && g.floor_body(inbound, &mut v)
            {
                bytes = Bytes::from(serde_json::to_vec(&v).unwrap_or_default());
            }
        }
        Err(_) => rec.finish(status.as_u16(), None),
    }
    let mut out = (status, bytes).into_response();
    out.headers_mut().extend(headers);
    add_account(&mut out, account.as_deref());
    Ok(out)
}

/// Codex declares tools in `additional_tools` input items, and mid-turn it declares one again with
/// a newer definition (`functions.exec`, its description now listing tools that connected since).
/// Third-party Responses endpoints flatten namespaced tools into one list (`functions__exec`) and
/// reject the request as defining it twice, so only the latest definition of each tool stays:
/// earlier ones are dropped, and a declaration left empty goes.
pub(crate) fn dedupe_responses_tools(json: &mut Value) {
    fn key(ns: Option<&str>, t: &Value) -> Option<String> {
        let name = t.get("name").and_then(Value::as_str)?;
        Some(match ns {
            Some(ns) => format!("{ns}__{name}"),
            None => name.to_string(),
        })
    }
    /// Count (`keep` None) or prune (`keep` the counts left) the tools in one list; true when the
    /// list ends up empty.
    fn visit(tools: &mut Vec<Value>, ns: Option<&str>, counts: &mut HashMap<String, usize>, prune: bool) -> bool {
        tools.retain_mut(|t| {
            if t.get("type").and_then(Value::as_str) == Some("namespace") {
                let inner_ns = t.get("name").and_then(Value::as_str).map(str::to_string);
                return match t.get_mut("tools").and_then(Value::as_array_mut) {
                    Some(inner) => !visit(inner, inner_ns.as_deref(), counts, prune) || !prune,
                    None => true,
                };
            }
            let Some(k) = key(ns, t) else { return true };
            let n = counts.entry(k).or_insert(0);
            if !prune {
                *n += 1;
                return true;
            }
            *n -= 1;
            *n == 0
        });
        tools.is_empty()
    }
    let mut counts = HashMap::new();
    for prune in [false, true] {
        if let Some(tools) = json.get_mut("tools").and_then(Value::as_array_mut) {
            visit(tools, None, &mut counts, prune);
        }
        let Some(input) = json.get_mut("input").and_then(Value::as_array_mut) else { return };
        if !counts.is_empty() && prune && counts.values().all(|n| *n <= 1) {
            return;
        }
        input.retain_mut(|item| {
            if item.get("type").and_then(Value::as_str) != Some("additional_tools") {
                return true;
            }
            match item.get_mut("tools").and_then(Value::as_array_mut) {
                Some(tools) => !visit(tools, None, &mut counts, prune) || !prune,
                None => true,
            }
        });
    }
}

/// Third-party Responses endpoints (OpenRouter, at least) accept custom tools and return
/// `custom_tool_call`s, but silently drop `custom_tool_call` / `custom_tool_call_output` items from
/// the history they forward. Codex's main tool (`exec`) is a custom tool, so the model never sees a
/// result and runs the same step forever. Sent as the function call they become upstream (the raw
/// input under `input`), the history reaches the model; replies are untouched.
pub(crate) fn custom_tool_history_as_functions(json: &mut Value) {
    let Some(input) = json.get_mut("input").and_then(Value::as_array_mut) else { return };
    for item in input.iter_mut() {
        let Some(obj) = item.as_object_mut() else { continue };
        match obj.get("type").and_then(Value::as_str) {
            Some("custom_tool_call") => {
                let raw = obj.remove("input").unwrap_or(Value::String(String::new()));
                let raw = raw.as_str().map(str::to_string).unwrap_or_else(|| raw.to_string());
                obj.insert("type".into(), "function_call".into());
                obj.insert("arguments".into(), json!({ "input": raw }).to_string().into());
                obj.remove("id");
            }
            Some("custom_tool_call_output") => {
                obj.insert("type".into(), "function_call_output".into());
                obj.remove("id");
            }
            _ => {}
        }
    }
}

fn finish_json(mut rec: Recorder, dialect: Dialect, v: &Value) {
    if let Some(u) = pipeline::usage_from_body(dialect, v) {
        rec.set_usage(&u);
    }
    rec.finish(200, None);
}

/// Which conversation a request belongs to, so proxy mode keeps it on one login (its prompt cache
/// lives there). Claude Code's `metadata.user_id` is JSON naming its session and, for a subagent,
/// the parent's; Codex names a subagent's parent thread in `x-codex-parent-thread-id` and its own in
/// `prompt_cache_key`. Subagents stay with their parent.
pub(crate) fn conversation_key(dialect: Dialect, v: &Value, headers: &HeaderMap) -> Option<String> {
    let nonempty = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    match dialect {
        Dialect::Anthropic => {
            let uid = v.pointer("/metadata/user_id").and_then(Value::as_str)?;
            if let Ok(Value::Object(o)) = serde_json::from_str::<Value>(uid) {
                let id = |k: &str| nonempty(o.get(k).and_then(Value::as_str));
                return id("parent_session_id").or_else(|| id("session_id")).or_else(|| Some(uid.to_string()));
            }
            nonempty(uid.rsplit_once("_session_").map(|(_, s)| s)).or_else(|| Some(uid.to_string()))
        }
        Dialect::Responses => nonempty(headers.get("x-codex-parent-thread-id").and_then(|h| h.to_str().ok()))
            .or_else(|| nonempty(v.get("prompt_cache_key").and_then(Value::as_str)))
            .or_else(|| nonempty(headers.get("session_id").and_then(|h| h.to_str().ok())))
            .or_else(|| nonempty(v.get("user").and_then(Value::as_str))),
        Dialect::Chat => nonempty(v.get("user").and_then(Value::as_str)),
        Dialect::Gemini => None,
    }
}

fn session_of(dialect: Dialect, v: &Value) -> Option<String> {
    let s = match dialect {
        Dialect::Anthropic => v.get("metadata").and_then(|m| m.get("user_id")),
        Dialect::Chat => v.get("user"),
        Dialect::Responses => v.get("prompt_cache_key").or_else(|| v.get("user")),
        Dialect::Gemini => None,
    };
    s.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

// ------------------------------------------------------------------ translated

async fn translated(
    ctx: Ctx<'_>,
    json: Value,
    slot: &mut Option<Recorder>,
) -> Result<Response, ProxyError> {
    let Ctx {
        state,
        route,
        inbound,
        headers,
        client_model,
        stream,
        resolved,
        codex_auth,
        chatgpt,
        trim,
        guard,
    } = ctx;
    let up = route.upstream.dialect();
    let claude_oauth = matches!(
        route.upstream,
        Upstream::ClaudeOAuth { .. } | Upstream::ClaudePool { .. } | Upstream::ClaudeLogins
    );
    let base = match &route.upstream {
        Upstream::OpenAiChat { base_url, .. } | Upstream::OpenAiResponses { base_url, .. } => {
            base_url.to_lowercase()
        }
        _ => String::new(),
    };
    let mut target = Target {
        model: resolved.model.clone(),
        effort_override: resolved.effort.clone(),
        chatgpt,
        strict_schema: base.contains("generativelanguage.googleapis.com"),
        max_completion_tokens: base.contains("api.openai.com") || base.contains("openai.azure.com"),
        supported_efforts: resolved.efforts.clone(),
        cache_key: None,
        claude_oauth,
    };

    // 1. inbound → hub (Anthropic)
    let mut custom = HashSet::new();
    let mut include_usage = false;
    let hub: MessagesRequest = match inbound {
        Dialect::Anthropic => serde_json::from_value({
            let mut json = json;
            crate::anthropic::hoist_system_messages(&mut json);
            json
        })
            .map_err(|e| ProxyError::invalid(format!("invalid Anthropic Messages request: {e}")))?,
        Dialect::Chat => {
            let req: ChatRequest = serde_json::from_value(json).map_err(|e| {
                ProxyError::invalid(format!("invalid Chat Completions request: {e}"))
            })?;
            include_usage = req.include_usage();
            chat2a::request(&req, &target, &state.reasoning)
        }
        Dialect::Gemini => return Err(ProxyError::invalid("bro-proxy doesn't accept Gemini requests")),
        Dialect::Responses => {
            let req: ResponsesRequest = serde_json::from_value(json)
                .map_err(|e| ProxyError::invalid(format!("invalid Responses request: {e}")))?;
            if req.previous_response_id.is_some() {
                tracing::warn!(
                    "previous_response_id is not supported by the translating proxy; send full input"
                );
            }
            custom = responses2a::custom_tool_names(&req);
            responses2a::request(&req, &target)
        }
    };
    let session = hub.user_id();
    target.cache_key = Some(
        session
            .as_deref()
            .map(short_hash)
            .unwrap_or_else(|| state.session_id.clone()),
    );

    // 2. hub → upstream
    let (body, up_stream) = match up {
        Dialect::Anthropic => {
            let mut h = hub;
            h.model = target.model.clone();
            if claude_oauth {
                translate::ensure_claude_code_system(&mut h);
            }
            translate::add_cache_breakpoints(&mut h);
            h.stream = Some(stream);
            (serde_json::to_vec(&h), stream)
        }
        Dialect::Chat => (serde_json::to_vec(&a2chat::request(&hub, &target)), stream),
        Dialect::Responses => {
            let r = a2responses::request(&hub, &target);
            let s = r.stream.unwrap_or(false);
            (serde_json::to_vec(&r), s)
        }
        // Code Assist is always asked to stream; non-streaming clients get it folded.
        Dialect::Gemini => {
            let (model, request) = a2gemini::request(&hub, &target);
            (serde_json::to_vec(&json!({ "model": model, "request": request })), true)
        }
    };
    let body = body.map_err(|e| ProxyError::api(format!("serialize upstream request: {e}")))?;
    let call = UpstreamCall {
        endpoint: endpoint_for(up),
        body: Some(Bytes::from(body)),
        stream: up_stream,
        client_headers: if up == Dialect::Anthropic && inbound == Dialect::Anthropic {
            upstream::forwardable_client_headers(headers)
        } else {
            HeaderMap::new()
        },
        session_key: session,
        translated: inbound != Dialect::Anthropic,
        codex_auth,
        user_id: None,
    };
    let resp = upstream::send(state, route, &call).await?;
    if let Some(c) = trim {
        state.trim.commit(c);
    }
    let account = resp.account.clone();
    if let Some(rec) = slot.as_mut() {
        rec.set_account(account.clone());
        rec.set_counter(resp.counter.clone());
    }

    // 3. upstream → inbound
    if stream {
        let decoder = Decoder::new(up, &client_model);
        let encoder = Encoder::new(
            inbound,
            &client_model,
            include_usage,
            custom,
            state.reasoning.clone(),
        );
        let mut pipe = Pipeline::new(decoder, encoder);
        pipe.guard = guard.clone();
        let is_sse = resp.is_sse() || up_stream;
        let mut body = resp.body;
        let pending = if is_sse {
            pipeline::prime(&mut pipe, &mut body, PRIME_LIMIT).await?
        } else {
            // Upstream answered with JSON despite stream:true: synthesize the stream.
            let bytes = upstream::read_all(body).await?;
            let m = decode_json(up, &bytes, &client_model)?;
            body = Box::pin(futures_util::stream::empty());
            pipe.feed_events(events_from_message(&m))
        };
        let rec = slot.take().expect("recorder");
        let out = pipeline::translated_body(body, pipe, pending, rec, state.opts.keepalive);
        return Ok(sse_response(out, account.as_deref(), HeaderMap::new()));
    }

    let mut m = if resp.is_sse() || up_stream {
        accumulate(up, resp, &client_model).await?
    } else {
        let bytes = upstream::read_all(resp.body).await?;
        decode_json(up, &bytes, &client_model)?
    };
    // bro's records keep the provider's numbers; the agent sees at least what it sent
    let reported = m.usage.clone();
    if let Some(g) = &guard {
        g.floor_usage(&mut m.usage);
    }
    let out = match inbound {
        Dialect::Anthropic => {
            let mut m = m.clone();
            m.model = client_model.clone();
            serde_json::to_value(&m).unwrap_or_default()
        }
        Dialect::Chat => chat2a::response(&m, &client_model, &state.reasoning),
        Dialect::Responses => responses2a::response(&m, &client_model, &custom),
        Dialect::Gemini => unreachable!("Gemini is never inbound"),
    };
    let mut rec = slot.take().expect("recorder");
    rec.set_usage(&reported);
    rec.finish(200, None);
    Ok(json_response(StatusCode::OK, &out, account.as_deref()))
}

/// A complete upstream JSON body → hub message.
fn decode_json(
    up: Dialect,
    bytes: &[u8],
    client_model: &str,
) -> Result<MessagesResponse, ProxyError> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| {
        ProxyError::api(format!("upstream returned invalid JSON: {e}")).with_status(502)
    })?;
    if let Some(err) = v.get("error").filter(|e| e.is_object()) {
        return Err(ProxyError::from_stream_error(err));
    }
    Ok(match up {
        Dialect::Anthropic => serde_json::from_value(v).map_err(|e| {
            ProxyError::api(format!("unexpected Anthropic response: {e}")).with_status(502)
        })?,
        Dialect::Chat => {
            let r: ChatResponse = serde_json::from_value(v).map_err(|e| {
                ProxyError::api(format!("unexpected Chat Completions response: {e}"))
                    .with_status(502)
            })?;
            a2chat::response(&r, client_model)
        }
        Dialect::Responses => a2responses::response(&v, client_model),
        Dialect::Gemini => {
            let mut d = crate::translate::stream_gemini2a::GeminiToAnthropic::new(client_model);
            let mut acc = Accumulator::new();
            d.push(&v.to_string()).iter().chain(d.finish().iter()).for_each(|e| acc.push(e));
            acc.finish().ok_or_else(|| ProxyError::api("Gemini returned no message").with_status(502))?
        }
    })
}

/// Fold an upstream stream into one hub message (non-streaming clients).
async fn accumulate(
    up: Dialect,
    resp: UpstreamResponse,
    client_model: &str,
) -> Result<MessagesResponse, ProxyError> {
    let mut body: ByteStream = resp.body;
    let mut parser = SseParser::new();
    let mut decoder = Decoder::new(up, client_model);
    let mut acc = Accumulator::new();
    while let Some(chunk) = body.next().await {
        let chunk =
            chunk.map_err(|e| ProxyError::api(format!("upstream stream: {e}")).with_status(502))?;
        for sse in parser.push(&chunk) {
            decoder.push(&sse).iter().for_each(|e| acc.push(e));
        }
        if acc.stopped || acc.error.is_some() {
            break;
        }
    }
    if !acc.stopped && acc.error.is_none() {
        for sse in parser.finish() {
            decoder.push(&sse).iter().for_each(|e| acc.push(e));
        }
        decoder.finish().iter().for_each(|e| acc.push(e));
    }
    if let Some(err) = acc.error.take() {
        let kind = ErrorKind::from_anthropic_type(&err.kind).unwrap_or(ErrorKind::Api);
        return Err(ProxyError::new(kind, err.message));
    }
    acc.finish()
        .ok_or_else(|| ProxyError::api("upstream stream ended without a message").with_status(502))
}

// ------------------------------------------------------------------ responses

const PASS_HEADERS: &[&str] = &[
    "request-id",
    "x-request-id",
    "openai-processing-ms",
    "retry-after",
];

fn passthrough_headers(h: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (k, v) in h {
        let n = k.as_str();
        if n == "content-type"
            || PASS_HEADERS.contains(&n)
            || n.starts_with("anthropic-ratelimit-")
            || n.starts_with("x-ratelimit-")
        {
            out.append(k.clone(), v.clone());
        }
    }
    out
}

fn add_account(resp: &mut Response, account: Option<&str>) {
    if let Some(a) = account.and_then(|a| HeaderValue::from_str(a).ok()) {
        resp.headers_mut().insert("x-pool-account", a);
    }
}

fn json_response(status: StatusCode, v: &Value, account: Option<&str>) -> Response {
    let mut r = (status, axum::Json(v)).into_response();
    add_account(&mut r, account);
    r
}

fn sse_response(body: Body, account: Option<&str>, extra: HeaderMap) -> Response {
    let mut r = Response::new(body);
    let h = r.headers_mut();
    h.extend(extra);
    h.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    h.insert(
        http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    add_account(&mut r, account);
    r
}

#[cfg(test)]
mod dedupe_tests {
    use super::dedupe_responses_tools;
    use serde_json::{Value, json};

    #[test]
    fn custom_tool_history_goes_up_as_function_calls() {
        let mut body = json!({ "input": [
            { "type": "message", "role": "user", "content": "hi" },
            { "type": "custom_tool_call", "id": "ctc_1", "status": "completed", "call_id": "c1", "name": "exec", "namespace": "functions", "input": "text(\"a\")" },
            { "type": "custom_tool_call_output", "id": "ctco_1", "call_id": "c1", "output": [{ "type": "input_text", "text": "a" }] }
        ] });
        super::custom_tool_history_as_functions(&mut body);
        let call = &body["input"][1];
        assert_eq!(call["type"], "function_call");
        assert_eq!(call["namespace"], "functions");
        assert_eq!(call["call_id"], "c1");
        assert!(call.get("id").is_none() && call.get("input").is_none());
        let args: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(args, json!({ "input": "text(\"a\")" }));
        let out = &body["input"][2];
        assert_eq!(out["type"], "function_call_output");
        assert_eq!(out["output"][0]["text"], "a");
        assert_eq!(body["input"][0]["type"], "message");
    }

    #[test]
    fn codex_redeclaring_a_tool_mid_turn_keeps_the_latest() {
        let exec = |d: &str| json!({ "type": "custom", "name": "exec", "description": d });
        let mut body = json!({
            "tools": [{ "type": "function", "name": "top" }],
            "input": [
                { "type": "additional_tools", "id": "at_1", "tools": [
                    { "type": "namespace", "name": "functions", "tools": [exec("v1"), { "type": "function", "name": "wait" }] },
                    { "type": "namespace", "name": "clock", "tools": [{ "type": "function", "name": "sleep" }] }
                ] },
                { "type": "message", "role": "user", "content": "hi" },
                { "type": "custom_tool_call", "name": "exec", "namespace": "functions", "call_id": "c1", "input": "1" },
                { "type": "additional_tools", "id": "at_2", "tools": [
                    { "type": "namespace", "name": "functions", "tools": [exec("v2")] }
                ] },
                { "type": "additional_tools", "id": "at_3", "tools": [
                    { "type": "namespace", "name": "functions", "tools": [exec("v3"), { "type": "function", "name": "fresh" }] },
                    { "type": "function", "name": "top" }
                ] }
            ]
        });
        dedupe_responses_tools(&mut body);
        let input = body["input"].as_array().unwrap();
        assert_eq!(input[0]["tools"], json!([
            { "type": "namespace", "name": "functions", "tools": [{ "type": "function", "name": "wait" }] },
            { "type": "namespace", "name": "clock", "tools": [{ "type": "function", "name": "sleep" }] }
        ]));
        assert!(input.iter().all(|i| i["id"] != "at_2"), "a declaration left empty goes");
        let at3 = input.iter().find(|i| i["id"] == "at_3").unwrap();
        assert_eq!(at3["tools"][0]["tools"][0]["description"], "v3", "the newest definition stays");
        assert_eq!(body["tools"], json!([]));
        assert_eq!(input.len(), 4);

        // nothing declared twice: untouched
        let mut once = json!({ "input": [{ "type": "additional_tools", "tools": [{ "type": "namespace", "name": "f", "tools": [exec("a")] }] }] });
        let before = once.clone();
        dedupe_responses_tools(&mut once);
        assert_eq!(once, before);
    }
}
