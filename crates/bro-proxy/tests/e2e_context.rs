//! The context guard end to end: Claude Code and Codex on third-party providers see at least the
//! tokens they sent when the provider reports too few, get the provider's overflow error in their
//! own terms, and have a request far past the window refused before it goes anywhere.
mod common;
use common::*;

/// About `tokens` tokens of text (four characters each).
fn text_of(tokens: usize) -> String {
    "word ".repeat(tokens * 4 / 5)
}

fn responses_request(stream: bool, model: &str, tokens: usize) -> Value {
    json!({
        "model": model,
        "stream": stream,
        "instructions": "You are Codex.",
        "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text_of(tokens) }] }]
    })
}

fn big_anthropic_request(stream: bool, model: &str, tokens: usize) -> Value {
    let mut r = anthropic_request(stream);
    r["model"] = json!(model);
    r["messages"][0]["content"][0]["text"] = json!(text_of(tokens));
    r
}

fn responses_route(e: &Env, id: &str, prefix: &str) -> Route {
    route(id, Upstream::OpenAiResponses { base_url: format!("{}{prefix}/v1", e.mock_base), api_key: Some("k".into()) }, Some("muse/ember"), None)
}

fn anthropic_route(e: &Env, id: &str, prefix: &str) -> Route {
    route(id, Upstream::Anthropic { base_url: format!("{}{prefix}", e.mock_base), api_key: Some("k".into()), bearer: true }, Some("muse/ember"), None)
}

/// The usage a Responses stream ended with.
fn completed_usage(body: &str) -> Value {
    sse_events(body)
        .into_iter()
        .filter_map(|(_, d)| serde_json::from_str::<Value>(&d).ok())
        .find(|v| v["type"] == "response.completed")
        .expect("response.completed")["response"]["usage"]
        .clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_sees_at_least_what_it_sent() {
    let e = env().await;
    e.proxy.upsert_route(responses_route(&e, "or", ""));
    // the provider says 2000 input tokens (its fixture) for a request of about 50k
    let resp = e.post("or", "/v1/responses", responses_request(true, "muse/ember", 50_000)).await;
    assert_eq!(resp.status(), 200);
    let usage = completed_usage(&resp.text().await.unwrap());
    let input = usage["input_tokens"].as_u64().unwrap();
    assert!((49_000..53_000).contains(&input), "{usage}");
    assert_eq!(usage["total_tokens"].as_u64().unwrap(), input + 80, "total follows the input: {usage}");
    // bro's own records keep the provider's numbers
    let ev = e.events(1).await;
    assert_eq!(ev.last().unwrap().input_tokens, Some(2000));

    // non-streaming, same
    let resp = e.post("or", "/v1/responses", responses_request(false, "muse/ember", 50_000)).await;
    let v: Value = resp.json().await.unwrap();
    assert!(v["usage"]["input_tokens"].as_u64().unwrap() > 49_000, "{v}");
    assert_eq!(v["output"][0]["content"][0]["text"], "hello", "the rest of the body is the provider's");

    // a small request keeps the provider's (larger) count, byte for byte
    let resp = e.post("or", "/v1/responses", responses_request(true, "muse/ember", 10)).await;
    assert_eq!(resp.text().await.unwrap(), RESPONSES_SSE);
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_code_sees_at_least_what_it_sent() {
    let e = env().await;
    e.proxy.upsert_route(anthropic_route(&e, "an", ""));
    let resp = e.post("an", "/v1/messages", big_anthropic_request(true, "muse/ember", 50_000)).await;
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    let start: Value = sse_events(&body).into_iter().find(|(n, _)| n.as_deref() == Some("message_start")).map(|(_, d)| serde_json::from_str(&d).unwrap()).unwrap();
    let u = &start["message"]["usage"];
    let total = u["input_tokens"].as_u64().unwrap() + u["cache_read_input_tokens"].as_u64().unwrap();
    assert!((49_000..53_000).contains(&total), "{u}");
    let (_, msg) = accumulate_anthropic(&body);
    assert_eq!(msg["stop_reason"], "tool_use", "the stream is otherwise the provider's");
}

#[tokio::test(flavor = "multi_thread")]
async fn translated_streams_are_floored_too() {
    let e = env().await;
    // Claude Code on an OpenAI-format provider
    e.proxy.upsert_route(route("ch", Upstream::OpenAiChat { base_url: format!("{}/v1", e.mock_base), api_key: Some("k".into()) }, Some("muse/ember"), None));
    let resp = e.post("ch", "/v1/messages", big_anthropic_request(true, "muse/ember", 30_000)).await;
    let body = resp.text().await.unwrap();
    let last_usage = sse_events(&body)
        .into_iter()
        .filter_map(|(_, d)| serde_json::from_str::<Value>(&d).ok())
        .filter_map(|v| v.get("usage").cloned().or_else(|| v.pointer("/message/usage").cloned()))
        .filter(|u| u.get("input_tokens").is_some())
        .last()
        .expect("usage");
    let total = last_usage["input_tokens"].as_u64().unwrap() + last_usage["cache_read_input_tokens"].as_u64().unwrap_or(0);
    assert!(total >= 29_000, "{last_usage}");
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_overflow_reaches_each_agent_in_its_terms() {
    let e = env().await;
    e.proxy.upsert_route(responses_route(&e, "or", "/overflow"));
    e.proxy.upsert_route(anthropic_route(&e, "an", "/overflow"));

    let resp = e.post("or", "/v1/responses", responses_request(true, "muse/ember", 100)).await;
    assert_eq!(resp.status(), 400);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "context_length_exceeded", "{v}");
    assert_eq!(v["error"]["message"], "prompt is too long: 1052296 tokens > 1048576 maximum");

    let resp = e.post("an", "/v1/messages", big_anthropic_request(true, "muse/ember", 100)).await;
    assert_eq!(resp.status(), 400);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["type"], "error");
    assert_eq!(v["error"]["type"], "invalid_request_error", "{v}");
    assert_eq!(v["error"]["message"], "prompt is too long: 1052296 tokens > 1048576 maximum");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_far_past_the_window_never_leaves() {
    let e = env().await;
    e.proxy.upsert_route(responses_route(&e, "or", ""));
    e.proxy.upsert_route(anthropic_route(&e, "an", ""));
    // the harness knows "small/ctx" as an 8k window; ~20k tokens is far past it
    let resp = e.post("or", "/v1/responses", responses_request(true, "small/ctx", 20_000)).await;
    assert_eq!(resp.status(), 400);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "context_length_exceeded", "{v}");
    let resp = e.post("an", "/v1/messages", big_anthropic_request(false, "small/ctx", 20_000)).await;
    let v: Value = resp.json().await.unwrap();
    assert!(v["error"]["message"].as_str().unwrap().starts_with("prompt is too long: "), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().ends_with(" tokens > 8192 maximum"), "{v}");
    assert_eq!(e.mock.count("/responses") + e.mock.count("/messages"), 0, "nothing was sent upstream");
    // a request that fits goes through
    let resp = e.post("or", "/v1/responses", responses_request(true, "small/ctx", 2_000)).await;
    assert_eq!(resp.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_logins_are_left_alone() {
    let e = env().await;
    let tmp = tempfile::tempdir().unwrap();
    e.proxy.upsert_route(route("cl", Upstream::ClaudeOAuth { config_dir: tmp.path().join("acct") }, None, None));
    let resp = e.post("cl", "/v1/messages", big_anthropic_request(true, "claude-sonnet-4-5-20250929", 50_000)).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().await.unwrap(), ANTHROPIC_SSE, "a Claude login's stream goes through as it came");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_hanging_up_after_the_reply_is_not_a_drop() {
    let e = env().await;
    e.proxy.upsert_route(responses_route(&e, "lg", "/lingers"));
    let mut resp = e.post("lg", "/v1/responses", responses_request(true, "muse/ember", 10)).await;
    let first = resp.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("response.completed"));
    drop(resp); // what Codex does on response.completed
    let ev = e.events(1).await;
    let ev = ev.last().unwrap();
    assert_eq!((ev.status, ev.error.as_deref()), (200, None));
    assert_eq!(ev.input_tokens, Some(321));
}
