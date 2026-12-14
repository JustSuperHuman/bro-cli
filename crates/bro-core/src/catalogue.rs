//! Model lists for the launcher: the live OpenRouter catalogue (v1-compatible cache at
//! `~/.bro/openrouter.cache.json`), the ChatGPT models a Codex login can use (Codex's own
//! `models_cache.json`), and every other provider's models from the catalogue.
use crate::paths;
use crate::providers::Provider;
use crate::util::{read_json, write_json_pretty};
use anyhow::bail;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/models";

/// One pickable model.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRow {
    pub id: String,
    pub name: String,
    /// context window in tokens
    pub context: Option<u64>,
    /// USD per million (prompt, completion)
    pub pricing: Option<(f64, f64)>,
    pub reasoning: bool,
    /// unix seconds the model appeared (OpenRouter)
    pub created: Option<i64>,
}

impl ModelRow {
    fn from_value(v: &Value) -> Option<ModelRow> {
        let id = v.get("id")?.as_str()?.to_string();
        if id.is_empty() {
            return None;
        }
        let pricing = v.get("pricing").and_then(|p| Some((p.get("prompt")?.as_f64()?, p.get("completion")?.as_f64()?)));
        Some(ModelRow {
            name: v.get("name").and_then(Value::as_str).unwrap_or(&id).to_string(),
            context: v.get("context").and_then(Value::as_u64),
            pricing,
            reasoning: v.get("reasoning").and_then(Value::as_bool).unwrap_or(false),
            created: v.get("created").and_then(Value::as_i64),
            id,
        })
    }
}

/// `~/.bro/openrouter.cache.json` (shared with bro v1).
pub fn openrouter_cache_path() -> PathBuf {
    paths::bro_dir().join("openrouter.cache.json")
}

/// The cached OpenRouter catalogue (newest first) and its age in seconds.
pub fn openrouter_cached() -> Option<(Vec<ModelRow>, u64)> {
    let path = openrouter_cache_path();
    let Value::Array(rows) = read_json(&path)? else { return None };
    let models: Vec<ModelRow> = rows.iter().filter_map(ModelRow::from_value).collect();
    if models.is_empty() {
        return None;
    }
    let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_secs()).unwrap_or(u64::MAX);
    Some((models, age))
}

/// v1 `mapOpenRouterModels`: `/api/v1/models` `data` → cache rows, newest first.
pub fn map_openrouter(data: &Value) -> Vec<Value> {
    let Some(items) = data.as_array() else { return vec![] };
    let mut items: Vec<&Value> = items.iter().filter(|m| m.get("id").and_then(Value::as_str).is_some_and(|s| !s.is_empty())).collect();
    let created = |m: &Value| m.get("created").and_then(Value::as_i64).unwrap_or(0);
    let id = |m: &Value| m.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    items.sort_by(|a, b| created(b).cmp(&created(a)).then_with(|| id(a).cmp(&id(b))));
    items
        .into_iter()
        .map(|m| {
            let mut row = json!({ "id": id(m), "name": m.get("name").and_then(Value::as_str).unwrap_or(&id(m)) });
            if let Some(c) = m.get("created").and_then(Value::as_i64) {
                row["created"] = json!(c);
            }
            if let Some(c) = m.get("context_length").and_then(Value::as_u64) {
                row["context"] = json!(c);
            }
            if let Some(o) = m.pointer("/top_provider/max_completion_tokens").and_then(Value::as_u64) {
                row["maxOutput"] = json!(o);
            }
            let per_million = |v: Option<&Value>| -> Option<f64> {
                let n = match v? {
                    Value::String(s) => s.parse::<f64>().ok()?,
                    Value::Number(n) => n.as_f64()?,
                    _ => return None,
                };
                (n.is_finite() && n >= 0.0).then(|| (n * 1e6 * 1e4).round() / 1e4)
            };
            let p = m.get("pricing");
            if let (Some(a), Some(b)) = (per_million(p.and_then(|p| p.get("prompt"))), per_million(p.and_then(|p| p.get("completion")))) {
                row["pricing"] = json!({ "prompt": a, "completion": b });
            }
            let reasoning = m.get("reasoning").and_then(Value::as_bool).unwrap_or(false)
                || m.get("supported_parameters").and_then(Value::as_array).is_some_and(|a| a.iter().any(|s| s == "reasoning"));
            if reasoning {
                row["reasoning"] = json!(true);
            }
            row
        })
        .collect()
}

/// Fetch the live OpenRouter catalogue into the cache. Blocking. Returns the model count.
pub fn refresh_openrouter() -> anyhow::Result<usize> {
    let resp = crate::http::get_json(OPENROUTER_URL, &[], Duration::from_secs(8))?;
    if !resp.ok() {
        bail!("OpenRouter models: HTTP {}", resp.status);
    }
    let rows = map_openrouter(resp.body.get("data").unwrap_or(&Value::Null));
    if rows.is_empty() {
        bail!("OpenRouter returned no models");
    }
    write_json_pretty(&openrouter_cache_path(), &Value::Array(rows.clone()))?;
    Ok(rows.len())
}

/// How big a model is, in tokens, for a harness that has to be told (Claude Code and Codex
/// assume a default window for a model they don't know, and warn).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    pub context: Option<u64>,
    pub max_output: Option<u64>,
}

impl From<&crate::providers::Model> for Limits {
    fn from(m: &crate::providers::Model) -> Limits {
        Limits { context: m.context, max_output: m.extra.get("maxOutput").and_then(Value::as_u64) }
    }
}

/// The most an agent on a model bro doesn't run natively lets its context grow before compacting:
/// past this, big contexts get slow and models get worse at them, whatever the window says.
pub const COMPACT_CEILING: u64 = 690_000;

/// When an agent should compact on a model with this window: the window less a reserve (15% of it,
/// at least 16k) for the reply, token-count differences between tokenizers and one large tool
/// output, and never past [`COMPACT_CEILING`].
pub fn compact_limit(context: u64) -> u64 {
    let reserve = (context * 15 / 100).max(16_384);
    context.saturating_sub(reserve).min(COMPACT_CEILING)
}

/// `~/.bro/model-limits.json`: context windows bro learned from providers' own overflow errors
/// ("maximum context length is N tokens"), which beat any catalogue that claims more.
pub fn learned_limits_path() -> PathBuf {
    paths::bro_dir().join("model-limits.json")
}

/// The windows learned so far, lowercase model id → tokens.
fn learned_contexts() -> Vec<(String, u64)> {
    let Some(doc) = read_json(&learned_limits_path()) else { return vec![] };
    let Some(models) = doc.get("models").and_then(Value::as_object) else { return vec![] };
    models.iter().filter_map(|(id, v)| Some((id.to_lowercase(), v.get("context")?.as_u64()?))).collect()
}

/// Remember that `model` takes at most `context` tokens (a provider said so). Only ever lowers what
/// bro knows; returns whether anything changed. Blocking.
pub fn learn_context_window(model: &str, context: u64) -> anyhow::Result<bool> {
    if model.is_empty() || !(4_096..=20_000_000).contains(&context) {
        return Ok(false);
    }
    if KnownLimits::load().get(model, None).context.is_some_and(|known| known <= context) {
        return Ok(false);
    }
    let path = learned_limits_path();
    let mut doc = read_json(&path).filter(Value::is_object).unwrap_or_else(|| json!({}));
    if !doc.get("models").is_some_and(Value::is_object) {
        doc["models"] = json!({});
    }
    doc["models"][model.to_lowercase()] = json!({ "context": context, "learned": crate::util::now_secs() });
    write_json_pretty(&path, &doc)?;
    Ok(true)
}

/// The context window bro knows for `model` from anywhere: what a provider learned the hard way, a
/// provider's own catalogue, then OpenRouter's. Reads config and caches (blocking).
pub fn context_window_for(model: &str) -> Option<u64> {
    let cfg = crate::config::Config::load().unwrap_or_default();
    let listed = crate::providers::load(&cfg).iter().find_map(|p| p.model(model).map(Limits::from));
    KnownLimits::load().get(model, listed).context
}

/// Model sizes bro knows without asking anyone: the cached OpenRouter catalogue
/// (refreshed in the background, see [`refresh_openrouter`]), and the windows providers' errors
/// taught it ([`learn_context_window`]).
pub struct KnownLimits(Vec<(String, Limits)>, Vec<(String, u64)>);

impl KnownLimits {
    /// Reads the cache; none (or a broken one) knows nothing.
    pub fn load() -> KnownLimits {
        let learned = learned_contexts();
        let Some(Value::Array(rows)) = read_json(&openrouter_cache_path()) else { return KnownLimits(vec![], learned) };
        KnownLimits(
            rows.iter()
                .filter_map(|r| {
                    let limits = Limits { context: r.get("context").and_then(Value::as_u64), max_output: r.get("maxOutput").and_then(Value::as_u64) };
                    Some((r.get("id")?.as_str()?.to_lowercase(), limits))
                })
                .collect(),
            learned,
        )
    }

    /// Limits for `model`: what `listed` (the provider's own catalogue, the login's model list) says,
    /// each gap filled from OpenRouter. OpenRouter matches the exact id (`z-ai/glm-5.3`), else the
    /// id without vendor, variant or thinking level (`glm-5.3`, `gemini-4-argon-medium`); when that
    /// matches several models the smallest wins, since too small a window only compacts early
    /// and too big a one overflows the backend. Implausible numbers are dropped, so the harness
    /// keeps its own default.
    pub fn get(&self, model: &str, listed: Option<Limits>) -> Limits {
        let want = model.to_lowercase();
        let mut hits: Vec<Limits> = self.0.iter().filter(|(id, _)| *id == want).map(|(_, l)| *l).collect();
        if hits.is_empty() {
            let short = bare_model_id(&want);
            hits = self.0.iter().filter(|(id, _)| bare_model_id(id) == short).map(|(_, l)| *l).collect();
        }
        let smallest = |f: fn(&Limits) -> Option<u64>| hits.iter().filter_map(f).min();
        let listed = listed.unwrap_or_default();
        const MAX: u64 = 20_000_000;
        let context = listed.context.or_else(|| smallest(|l| l.context)).filter(|c| (4_096..=MAX).contains(c));
        // a window a provider's own error named wins over any catalogue that claims more
        let learned = self.1.iter().filter(|(id, _)| *id == want).map(|(_, c)| *c).min();
        let context = match (context, learned) {
            (Some(c), Some(l)) => Some(c.min(l)),
            (c, l) => c.or(l),
        };
        let max_output = listed.max_output.or_else(|| smallest(|l| l.max_output)).filter(|o| (256..=context.unwrap_or(MAX)).contains(o));
        Limits { context, max_output }
    }
}

/// `google/gemini-4-argon-high:free` → `gemini-4-argon`: what's left to match across catalogues.
fn bare_model_id(id: &str) -> &str {
    let id = id.rsplit('/').next().unwrap_or(id);
    let id = id.split(':').next().unwrap_or(id);
    ["-high", "-medium", "-low"].into_iter().find_map(|s| id.strip_suffix(s)).unwrap_or(id)
}

/// Models a Codex login can pick: Codex's own `models_cache.json` (listed ones), else a
/// small static list.
pub fn codex_models(codex_home: &Path) -> Vec<ModelRow> {
    let listed: Vec<ModelRow> = read_json(&codex_home.join("models_cache.json"))
        .and_then(|v| v.get("models").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter(|m| m.get("visibility").and_then(Value::as_str).is_none_or(|v| v == "list"))
        .filter_map(|m| {
            let id = m.get("slug").or_else(|| m.get("id")).and_then(Value::as_str)?.to_string();
            let name = m.get("display_name").and_then(Value::as_str).unwrap_or(&id).to_string();
            let context = m.get("context_window").and_then(Value::as_u64);
            Some(ModelRow { id, name, context, pricing: None, reasoning: true, created: None })
        })
        .collect();
    if !listed.is_empty() {
        return listed;
    }
    ["gpt-5.5", "gpt-5.2-codex", "gpt-5.2"]
        .iter()
        .map(|id| ModelRow { id: id.to_string(), name: id.to_string(), context: None, pricing: None, reasoning: true, created: None })
        .collect()
}

/// A thinking level a model offers: its id as the agent takes it ("xhigh") and what it's for.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub id: String,
    pub detail: Option<String>,
}

/// A model a running session can switch to, with the thinking levels it offers.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelChoice {
    /// as the agent takes it (`/model <id>`)
    pub id: String,
    pub name: String,
    pub detail: Option<String>,
    /// lightest first
    pub levels: Vec<Level>,
    /// the level it starts on
    pub default_level: Option<String>,
}

/// Claude Code's thinking levels (`/effort <level>`), lightest first.
const CLAUDE_LEVELS: [(&str, &str); 5] = [
    ("low", "Quick answers, light reasoning"),
    ("medium", "Balanced, for everyday work"),
    ("high", "Thorough, for complex problems"),
    ("xhigh", "Deeper still, short of the most"),
    ("max", "The deepest reasoning, and the slowest"),
];

const ANTHROPIC_MODELS_URL: &str = "https://api.anthropic.com/v1/models?limit=1000";

/// Claude's families in Claude Code's picker order, with what each is for and the thinking level it starts on.
/// A family Anthropic adds later still shows (after these), dated instead of described.
const CLAUDE_FAMILIES: [(&str, &str, &str); 4] = [
    ("opus", "For complex work and everyday tasks", "medium"),
    ("sonnet", "Most efficient for simpler tasks", "medium"),
    ("fable", "For your toughest challenges", "high"),
    ("haiku", "Fastest for quick answers", "medium"),
];

/// What bro offers before it has asked Anthropic (and when no Claude login can), newest of each family.
const CLAUDE_BUILT_IN: [(&str, &str); 4] =
    [("claude-opus-5-5", "Claude Opus 5.5"), ("claude-sonnet-5-5", "Claude Sonnet 5.5"), ("claude-fable-5-2", "Claude Fable 5.2"), ("claude-haiku-5-5", "Claude Haiku 5.5")];

/// `~/.bro/claude-models.cache.json`: the models Anthropic lists for this machine's Claude login, newest first.
pub fn claude_models_cache_path() -> PathBuf {
    paths::bro_dir().join("claude-models.cache.json")
}

/// The cached Claude models (newest first) and their age in seconds.
pub fn claude_models_cached() -> Option<(Vec<ModelRow>, u64)> {
    let path = claude_models_cache_path();
    let Value::Array(rows) = read_json(&path)? else { return None };
    let models: Vec<ModelRow> = rows.iter().filter_map(ModelRow::from_value).collect();
    if models.is_empty() {
        return None;
    }
    let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_secs()).unwrap_or(u64::MAX);
    Some((models, age))
}

/// The Claude models a Claude login can use, newest first: what Anthropic listed last, else [`claude_built_in`].
/// Reads the cache.
pub fn claude_models() -> Vec<ModelRow> {
    claude_models_cached().map(|(rows, _)| rows).unwrap_or_else(claude_built_in)
}

/// bro's own list of Claude models, for before it has asked Anthropic. Touches nothing.
pub fn claude_built_in() -> Vec<ModelRow> {
    CLAUDE_BUILT_IN.iter().map(|(id, name)| ModelRow { id: id.to_string(), name: name.to_string(), context: None, pricing: None, reasoning: true, created: None }).collect()
}

/// `GET /v1/models` `data` → cache rows, newest first.
pub fn map_anthropic(data: &Value) -> Vec<Value> {
    let Some(items) = data.as_array() else { return vec![] };
    let mut rows: Vec<Value> = items
        .iter()
        .filter_map(|m| {
            let id = m.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let mut row = json!({ "id": id, "name": m.get("display_name").and_then(Value::as_str).unwrap_or(id), "reasoning": true });
            if let Some(at) = m.get("created_at").and_then(Value::as_str).and_then(crate::util::parse_iso_secs) {
                row["created"] = json!(at);
            }
            Some(row)
        })
        .collect();
    // stable: the API's own order (newest first) breaks ties and stands in for missing dates
    rows.sort_by_key(|r| std::cmp::Reverse(r.get("created").and_then(Value::as_i64).unwrap_or(0)));
    rows
}

/// Ask Anthropic which models the Claude login in `config_dir` can use and cache them (refreshing its token
/// when expired, and once more after a 401). Blocking. Returns the model count.
pub fn refresh_claude_models(config_dir: &Path) -> anyhow::Result<usize> {
    let request = |token: &str| {
        let bearer = format!("Bearer {token}");
        crate::http::get_json(
            ANTHROPIC_MODELS_URL,
            &[("authorization", &bearer), ("anthropic-version", "2023-06-01"), ("anthropic-beta", "oauth-2025-04-20")],
            Duration::from_secs(8),
        )
    };
    let mut resp = request(&crate::creds::claude_access_token(config_dir, false)?)?;
    if resp.status == 401 {
        resp = request(&crate::creds::claude_access_token(config_dir, true)?)?;
    }
    if !resp.ok() {
        bail!("Claude models: HTTP {}", resp.status);
    }
    let rows = map_anthropic(resp.body.get("data").unwrap_or(&Value::Null));
    if rows.is_empty() {
        bail!("Anthropic listed no models");
    }
    write_json_pretty(&claude_models_cache_path(), &Value::Array(rows.clone()))?;
    Ok(rows.len())
}

/// `claude-haiku-4-5-20251001` → `haiku` (older ids put the version first: `claude-3-5-sonnet-…`).
fn claude_family(id: &str) -> Option<&str> {
    id.strip_prefix("claude-")?.split('-').find(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphabetic()))
}

/// The models Claude Code's own /model picker offers, in its order (`/model <id>` takes these ids): the newest
/// of each family in what Anthropic last listed, so a new model shows once bro has asked. Reads the cache.
pub fn claude_choices() -> Vec<ModelChoice> {
    claude_choices_from(&claude_models())
}

/// The newest model of each Claude family in `rows` (newest first), known families in Claude Code's order and
/// any newer family after them.
pub fn claude_choices_from(rows: &[ModelRow]) -> Vec<ModelChoice> {
    let mut newest: Vec<(&str, &ModelRow)> = vec![];
    for row in rows {
        if let Some(family) = claude_family(&row.id)
            && !newest.iter().any(|(f, _)| *f == family)
        {
            newest.push((family, row));
        }
    }
    let rank = |family: &str| CLAUDE_FAMILIES.iter().position(|(f, ..)| *f == family).unwrap_or(CLAUDE_FAMILIES.len());
    newest.sort_by_key(|(family, _)| rank(family));
    newest
        .into_iter()
        .map(|(family, row)| {
            let known = CLAUDE_FAMILIES.iter().find(|(f, ..)| *f == family);
            let released = || row.created.and_then(|s| chrono::DateTime::from_timestamp(s, 0)).map(|d| format!("New from Anthropic, out {}", d.format("%b %-d, %Y")));
            ModelChoice {
                id: row.id.clone(),
                name: row.name.strip_prefix("Claude ").unwrap_or(&row.name).to_string(),
                detail: known.map(|(_, detail, _)| detail.to_string()).or_else(released),
                levels: CLAUDE_LEVELS.iter().map(|(l, d)| Level { id: l.to_string(), detail: Some(d.to_string()) }).collect(),
                default_level: known.map(|(.., level)| level.to_string()),
            }
        })
        .collect()
}

/// The installed app-server and its disk cache use different spellings for the same choices.
/// Keep Codex's order, ids and level descriptions, including efforts introduced after bro shipped.
fn codex_choices_from(rows: &[Value]) -> Vec<ModelChoice> {
    fn field<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
        keys.iter().find_map(|key| v[*key].as_str().map(str::trim).filter(|s| !s.is_empty()))
    }
    let mut choices = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for m in rows {
        if m["hidden"] == true || m["visibility"].as_str().is_some_and(|v| v != "list") { continue; }
        let Some(id) = field(m, &["slug", "model", "id"]) else { continue };
        if !seen.insert(id) { continue; }
        let mut levels: Vec<Level> = Vec::new();
        let offered = m["supportedReasoningEfforts"].as_array().or_else(|| m["supported_reasoning_levels"].as_array());
        for level in offered.into_iter().flatten() {
            let Some(effort) = level.as_str().or_else(|| field(level, &["reasoningEffort", "effort"])) else { continue };
            if effort.is_empty() || levels.iter().any(|l| l.id == effort) { continue; }
            levels.push(Level { id: effort.to_string(), detail: field(level, &["description"]).map(str::to_string) });
        }
        let choice = ModelChoice {
            id: id.to_string(),
            name: field(m, &["displayName", "display_name"]).unwrap_or(id).to_string(),
            detail: field(m, &["description"]).map(str::to_string),
            default_level: field(m, &["defaultReasoningEffort", "default_reasoning_level"]).map(str::to_string),
            levels,
        };
        if m["isDefault"] == true { choices.insert(0, choice); } else { choices.push(choice); }
    }
    choices
}

/// Read only this login's choices. A missing or partially written cache is never a replacement
/// for an already populated picker.
pub fn cached_codex_choices(home: &Path) -> Option<Vec<ModelChoice>> {
    let doc = read_json(&home.join("models_cache.json"))?;
    let rows = codex_choices_from(doc["models"].as_array()?);
    (!rows.is_empty()).then_some(rows)
}

pub fn live_codex_choices(home: &Path) -> anyhow::Result<Vec<ModelChoice>> {
    let rows = codex_choices_from(&crate::usage::codex::model_list(home)?);
    if rows.is_empty() { bail!("Codex listed no visible models"); }
    Ok(rows)
}

pub fn codex_choices(codex_home: &Path) -> Vec<ModelChoice> {
    cached_codex_choices(codex_home).unwrap_or_else(codex_default_choices)
}

/// Codex's usual models, for a login that hasn't listed its own yet.
pub fn codex_default_choices() -> Vec<ModelChoice> {
    [("gpt-5.5", "GPT-5.5"), ("gpt-5.2-codex", "GPT-5.2 Codex"), ("gpt-5.2", "GPT-5.2")]
        .iter()
        .map(|(id, name)| ModelChoice {
            id: id.to_string(),
            name: name.to_string(),
            detail: None,
            levels: ["low", "medium", "high", "xhigh"].iter().map(|l| Level { id: l.to_string(), detail: None }).collect(),
            default_level: Some("medium".into()),
        })
        .collect()
}

/// A provider's models: the live catalogue for OpenRouter (when cached), else models.json.
pub fn provider_models(p: &Provider) -> Vec<ModelRow> {
    if p.id == "openrouter"
        && let Some((rows, _)) = openrouter_cached()
    {
        return rows;
    }
    p.models
        .iter()
        .filter(|m| !m.id.is_empty())
        .map(|m| ModelRow {
            id: m.id.clone(),
            name: m.name.clone().unwrap_or_else(|| m.id.clone()),
            context: m.context,
            pricing: None,
            reasoning: false,
            created: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_env::sandbox;

    #[test]
    fn maps_openrouter_like_v1_and_round_trips_through_the_cache() {
        let _s = sandbox();
        let data = json!([
            {"id": "old/one", "name": "Old", "created": 10, "context_length": 8000, "pricing": {"prompt": "0.000001", "completion": "0.000002"}},
            {"id": "new/two", "created": 20, "pricing": {"prompt": "-1", "completion": "0"}, "supported_parameters": ["tools", "reasoning"]},
            {"id": ""}
        ]);
        let rows = map_openrouter(&data);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], "new/two", "newest first");
        assert!(rows[0].get("pricing").is_none(), "-1 is no price");
        assert_eq!(rows[0]["reasoning"], true);
        assert_eq!(rows[1]["pricing"]["prompt"], 1.0);
        write_json_pretty(&openrouter_cache_path(), &Value::Array(rows)).unwrap();
        let (models, age) = openrouter_cached().unwrap();
        assert_eq!(models[1], ModelRow { id: "old/one".into(), name: "Old".into(), context: Some(8000), pricing: Some((1.0, 2.0)), reasoning: false, created: Some(10) });
        assert!(age < 60);
    }

    #[test]
    fn limits_come_from_the_provider_then_openrouter_smallest_first() {
        let _sb = sandbox();
        assert_eq!(KnownLimits::load().get("glm-5.3", None), Limits::default());
        let data = json!([
            { "id": "z-ai/glm-5.3", "context_length": 202752, "top_provider": { "max_completion_tokens": 131072 } },
            { "id": "acme/glm-5.3:free", "context_length": 131072 },
            { "id": "google/gemini-4-argon", "context_length": 1048576, "top_provider": { "max_completion_tokens": 65536 } },
            { "id": "acme/huge", "context_length": 999999999, "top_provider": { "max_completion_tokens": 999999999 } },
        ]);
        write_json_pretty(&openrouter_cache_path(), &Value::Array(map_openrouter(&data))).unwrap();
        let known = KnownLimits::load();
        assert_eq!(known.get("z-ai/glm-5.3", None), Limits { context: Some(202752), max_output: Some(131072) });
        assert_eq!(known.get("glm-5.3", None), Limits { context: Some(131072), max_output: Some(131072) });
        assert_eq!(known.get("gemini-4-argon-medium", None), Limits { context: Some(1048576), max_output: Some(65536) });
        assert_eq!(known.get("acme/huge", None), Limits::default());
        assert_eq!(known.get("never-heard-of-it", None), Limits::default());
        // the provider's own numbers win; OpenRouter only fills gaps
        let listed = Limits { context: Some(500000), max_output: None };
        assert_eq!(known.get("gemini-4-argon", Some(listed)), Limits { context: Some(500000), max_output: Some(65536) });
    }

    #[test]
    fn codex_models_from_cache_or_fallback() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!codex_models(dir.path()).is_empty(), "static fallback");
        std::fs::write(
            dir.path().join("models_cache.json"),
            r#"{"models":[{"slug":"gpt-6-astra","display_name":"GPT-6 Astra","visibility":"list"},{"slug":"hidden","visibility":"hide"}]}"#,
        )
        .unwrap();
        let m = codex_models(dir.path());
        assert_eq!(m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gpt-6-astra"]);
        assert_eq!(m[0].name, "GPT-6 Astra");
    }

    #[test]
    fn claude_offers_the_newest_of_each_family_anthropic_lists() {
        let _s = sandbox();
        let built_in = claude_choices();
        assert_eq!(built_in.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Opus 5.5", "Sonnet 5.5", "Fable 5.2", "Haiku 5.5"], "before bro has asked");
        let data = json!([
            { "id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5", "created_at": "2026-10-07T18:00:00Z" },
            { "id": "claude-fable-5-1", "display_name": "Claude Fable 5.1", "created_at": "2026-08-28T00:00:00Z" },
            { "id": "claude-fable-5-3", "display_name": "Claude Fable 5.3", "created_at": "2026-12-01T09:00:00Z" },
            { "id": "claude-lyric-1", "display_name": "Claude Lyric 1", "created_at": "2026-11-20T00:00:00Z" },
            { "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5", "created_at": "2026-09-21T16:24:00Z" },
            { "id": "claude-3-5-sonnet-20241022", "display_name": "Claude Sonnet 3.5", "created_at": "2024-10-22T00:00:00Z" },
            { "id": "claude-sonnet-5-5", "display_name": "Claude Sonnet 5.5", "created_at": "2026-09-28T00:00:00Z" },
            { "id": "" }
        ]);
        let rows = map_anthropic(&data);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0]["id"], "claude-fable-5-3", "newest first");
        write_json_pretty(&claude_models_cache_path(), &Value::Array(rows)).unwrap();
        let (cached, age) = claude_models_cached().unwrap();
        assert!(age < 60);
        assert_eq!(cached, claude_models());
        let choices = claude_choices();
        assert_eq!(
            choices.iter().map(|m| (m.id.as_str(), m.name.as_str())).collect::<Vec<_>>(),
            [("claude-opus-5-5", "Opus 5.5"), ("claude-sonnet-5-5", "Sonnet 5.5"), ("claude-fable-5-3", "Fable 5.3"), ("claude-haiku-5-5", "Haiku 5.5"), ("claude-lyric-1", "Lyric 1")],
            "Claude Code's order; a family bro doesn't know yet goes last",
        );
        assert_eq!((choices[2].detail.as_deref(), choices[2].default_level.as_deref()), (Some("For your toughest challenges"), Some("high")));
        assert_eq!((choices[4].detail.as_deref(), choices[4].default_level.as_deref()), (Some("New from Anthropic, out Nov 20, 2026"), None));
        assert!(choices.iter().all(|m| m.levels.len() == 5));
    }

    #[test]
    #[ignore = "requires a signed-in local Codex CLI"]
    fn installed_codex_picker() {
        let models = live_codex_choices(&crate::paths::codex_local_dir()).unwrap();
        for m in models {
            println!("{} {:?}", m.name, m.levels.iter().map(|l| &l.id).collect::<Vec<_>>());
        }
    }

    #[test]
    fn codex_picker_takes_visible_app_server_choices_and_future_efforts() {
        let data = json!([
            {"model":"second","supportedReasoningEfforts":["low"]},
            {"model":"private","hidden":true},
            {"id":"picker-id","model":"first","displayName":"First","isDefault":true,
              "defaultReasoningEffort":"high","supportedReasoningEfforts":[
                {"reasoningEffort":"high"}, {"reasoningEffort":"ultra","description":"Delegate"},
                {"reasoningEffort":"persistent"}, {"reasoningEffort":"future"}, {"reasoningEffort":"high"}]},
            {"model":"second","displayName":"Again"}
        ]);
        let choices = codex_choices_from(data.as_array().unwrap());
        assert_eq!(choices.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["first", "second"]);
        assert_eq!(choices[0].name, "First");
        assert_eq!(choices[0].default_level.as_deref(), Some("high"));
        assert_eq!(choices[0].levels.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["high", "ultra", "persistent", "future"]);
        assert_eq!(choices[0].levels[1].detail.as_deref(), Some("Delegate"));
    }

    #[test]
    fn models_to_switch_to_know_their_thinking_levels() {
        let _s = sandbox();
        let claude = claude_choices();
        assert_eq!(claude[0].id, "claude-opus-5-5");
        assert_eq!(claude[0].levels.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["low", "medium", "high", "xhigh", "max"]);
        let dir = tempfile::tempdir().unwrap();
        assert!(codex_choices(dir.path()).iter().all(|m| !m.levels.is_empty()), "the static list has levels too");
        std::fs::write(
            dir.path().join("models_cache.json"),
            r#"{"models":[{"slug":"gpt-6-astra","display_name":"GPT-6 Astra","description":"Deep work","visibility":"list","default_reasoning_level":"medium","supported_reasoning_levels":[{"effort":"low","description":"Fast"},{"effort":"ultra","description":"All of it"}]},{"slug":"hidden","visibility":"hide"}]}"#,
        )
        .unwrap();
        let m = codex_choices(dir.path());
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].name.as_str(), m[0].detail.as_deref(), m[0].default_level.as_deref()), ("GPT-6 Astra", Some("Deep work"), Some("medium")));
        assert_eq!(m[0].levels, [Level { id: "low".into(), detail: Some("Fast".into()) }, Level { id: "ultra".into(), detail: Some("All of it".into()) }]);
    }
}
