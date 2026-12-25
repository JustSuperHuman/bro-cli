//! The background threads behind [`Services`]: data loading, the 60 s usage refresher, proxy + bridge startup
//! and the bridge status poller. Every dependency call is guarded.

use super::{Avail, ProxyInfo, Services, UsageEntry, guard, guard_res};
use crate::alerts::Kind;
use crate::pane::Event;
use bro_core::config::Config;
use bro_core::sessions::ListOpts;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Everything a real run starts with.
pub(super) fn spawn_all(svc: &Services) {
    spawn_usage_loop(svc);
    spawn_data(svc);
    spawn_model_refresher(svc);
    spawn_coauthor_sync(svc.settings().claude_env.coauthor_hidden());
    svc.check_justtools();
    svc.spawn_update_checks();
    svc.spawn_skill_syncs();
    let s = svc.settings();
    if s.proxy.starts() {
        spawn_proxy(svc);
    } else {
        svc.update(|st| st.proxy.status = Avail::Unavailable("turned off in settings".into()));
    }
    if s.bridge.enabled || bro_core::justconnect::load().enabled {
        spawn_bridge(svc);
    } else {
        svc.update(|st| st.bridge.status = Avail::Unavailable("turned off in settings".into()));
    }
    if svc.runs_voice() {
        spawn_voice(svc);
    }
    spawn_jsh(svc);
    let connected = svc.clone();
    std::thread::spawn(move || {
        let mut adding = SessionsReach::default();
        while !connected.inner.stopping.load(Ordering::Acquire) {
            if !connected.is_demo() {
                adding.tick();
            }
            if bro_core::justconnect::load().enabled && !connected.bridge_running() {
                spawn_bridge(&connected);
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

/// Signed in to Just Superhuman: put this computer on the account for the person's own Bro sessions, so the phone
/// they sign in on lists it (`bro_core::justconnect::add_for_sessions`). Asked again later, less often each time,
/// while the account server can't be reached or refuses.
#[derive(Default)]
struct SessionsReach {
    next: Option<Instant>,
    failures: u32,
}

impl SessionsReach {
    fn tick(&mut self) {
        use bro_core::{jsh, justconnect as jc};
        if self.next.is_some_and(|at| Instant::now() < at) || jc::agent::elsewhere() {
            return;
        }
        let (Some(stored), Some((account, _))) = (jsh::stored(), jsh::cached_account()) else { return };
        if !jc::wants_sessions(&jc::load(), &stored.origin, &account.organization.id, &account.user.id) {
            self.failures = 0;
            return;
        }
        match jc::add_for_sessions() {
            Ok(_) => {
                self.failures = 0;
                self.next = None;
            }
            Err(_) => {
                self.failures += 1;
                let wait = Duration::from_secs(30).saturating_mul(1 << self.failures.min(6)).min(Duration::from_secs(30 * 60));
                self.next = Some(Instant::now() + wait);
            }
        }
    }
}

/// Just Superhuman: a sign-in (from the window, the phone or `bro jsh`) or a new reading of the credits puts the
/// provider in the launcher and the phone's profile list; the account is re-read every few minutes, off the UI thread.
fn spawn_jsh(svc: &Services) {
    let s = svc.clone();
    bro_core::jsh::login().on_change(move || {
        let s = s.clone();
        std::thread::spawn(move || {
            read_jsh(&s);
            s.accounts_changed();
            let cfg = s.state().config.clone().unwrap_or_default();
            let providers = guard("providers::load", || bro_core::providers::load(&cfg));
            s.update(|st| st.providers = avail(providers, &mut st.issues));
            load_models(&s);
            s.push_bridge_profiles();
        });
    });
    bro_core::jsh::spawn_refresher();
}

/// Put the sign-in and its credits as they stand into the state (the usage view, the sidebar and the launcher
/// show them from there). A reading never replaces a newer one.
fn read_jsh(svc: &Services) {
    static SHOWN: AtomicU64 = AtomicU64::new(0);
    let login = bro_core::jsh::login();
    let generation = login.generation() + 1;
    let snap = login.snapshot();
    if SHOWN.fetch_max(generation, Ordering::AcqRel) <= generation && svc.state().jsh != snap {
        svc.update(|st| st.jsh = snap);
    }
}

/// What a second bro runs (see `Services::start_guest`): data and usage, with its proxy started on demand.
/// The existing bro retains the phone bridge and hotkey.
pub(super) fn spawn_guest(svc: &Services) {
    spawn_usage_loop(svc);
    spawn_data(svc);
    spawn_model_refresher(svc);
    svc.check_justtools();
    let note = "your other bro runs it";
    svc.update(|st| {
        st.proxy.status = Avail::Unavailable(note.into());
        st.bridge.status = Avail::Unavailable(note.into());
    });
}

/// Every Claude login's settings.json follows the co-author knob ([`bro_core::coauthor`]), so sessions started
/// outside bro leave the lines out (or keep them) as bro's do.
pub(super) fn spawn_coauthor_sync(hidden: bool) {
    std::thread::spawn(move || {
        let _ = guard("coauthor::sync_all", || bro_core::coauthor::sync_all(hidden));
    });
}

pub(super) fn spawn_data(svc: &Services) {
    let svc = svc.clone();
    std::thread::spawn(move || {
        load_data(&svc);
    });
}

/// Publish profile mutations before a potentially slow session scan.
pub(super) fn load_profiles(svc: &Services) {
    let profiles = guard("profiles::list", bro_core::profiles::list);
    svc.update(|st| {
        st.profiles = avail(profiles, &mut st.issues);
        if let Some(ps) = st.profiles.ready() {
            st.usage.retain(|id, _| ps.iter().any(|p| &p.id == id));
            bro_core::usage::cache::retain(&ps.iter().map(|p| p.id.as_str()).collect::<Vec<_>>());
        }
    });
    svc.push_bridge_profiles();
    svc.refresh_usage();
}

/// Config, profiles, providers and past sessions. Blocking; call on a worker thread.
pub(super) fn load_data(svc: &Services) {
    let config = guard_res("config::Config::load", Config::load);
    let cfg_for_providers = config.clone().unwrap_or_default();
    let profiles = guard("profiles::list", bro_core::profiles::list);
    let providers = guard("providers::load", || bro_core::providers::load(&cfg_for_providers));
    svc.update(|st| {
        match &config {
            Ok(c) => st.config = Some(c.clone()),
            Err(e) => note(st, e),
        }
        st.profiles = avail(profiles, &mut st.issues);
        st.providers = avail(providers, &mut st.issues);
    });
    // Meter requests must not wait for model loading or a cold past-session scan.
    svc.refresh_usage();
    svc.push_bridge_profiles();
    load_models(svc);
    // past sessions can take a while on a cold cache: publish separately
    load_past(svc);
}

/// Re-scan earlier sessions (cheap once the on-disk caches are warm) and publish them.
pub(super) fn load_past(svc: &Services) {
    let past = guard("sessions::list", || bro_core::sessions::list(&ListOpts { limit: 400, harnesses: vec![] }));
    svc.update(|st| {
        st.past = avail(past, &mut st.issues);
        st.past_revision += 1;
    });
    svc.push_known_folders();
}

/// How old a cached list may get before bro asks again: OpenRouter's catalogue, and the Claude models Anthropic
/// lists (a new Claude model shows in every picker within hours of coming out, with no restart).
const OPENROUTER_EVERY: Duration = Duration::from_secs(6 * 3600);
const CLAUDE_MODELS_EVERY: Duration = Duration::from_secs(3 * 3600);

/// While bro runs, look every half hour for a cached list that has gone stale (see [`refresh_stale_models`]).
pub(super) fn spawn_model_refresher(svc: &Services) {
    let svc = svc.clone();
    std::thread::spawn(move || {
        let mut slept = Duration::ZERO;
        while !svc.inner.stopping.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_secs(5));
            slept += Duration::from_secs(5);
            if slept >= Duration::from_secs(30 * 60) {
                slept = Duration::ZERO;
                refresh_stale_models(&svc);
            }
        }
    });
}

/// Off the caller's thread: refresh OpenRouter's catalogue and the Claude models when their caches are stale
/// (or missing), each publishing the model lists again when it got something new.
fn refresh_stale_models(svc: &Services) {
    use bro_core::catalogue;
    let stale = |age: Option<u64>, every: Duration| age.is_none_or(|a| a > every.as_secs());
    if guard("catalogue::openrouter_cached", || stale(catalogue::openrouter_cached().map(|(_, a)| a), OPENROUTER_EVERY)).unwrap_or(false) {
        let svc = svc.clone();
        std::thread::spawn(move || {
            if guard_res("catalogue::refresh_openrouter", catalogue::refresh_openrouter).is_ok() {
                publish_models(&svc);
            }
        });
    }
    if guard("catalogue::claude_models_cached", || stale(catalogue::claude_models_cached().map(|(_, a)| a), CLAUDE_MODELS_EVERY)).unwrap_or(false) {
        // any signed-in Claude login can ask; the machine's own first
        let mut logins: Vec<_> = svc.state().profiles.ready().into_iter().flatten().filter(|p| p.is_claude() && p.authenticated).cloned().collect();
        logins.sort_by_key(|p| p.kind != bro_core::profiles::ProfileKind::ClaudeLocal);
        if logins.is_empty() {
            return;
        }
        let svc = svc.clone();
        std::thread::spawn(move || {
            let before = catalogue::claude_models_cached().map(|(rows, _)| rows);
            // a login that can't (signed out since, offline) hands over to the next
            if logins.iter().any(|p| guard_res("catalogue::refresh_claude_models", || catalogue::refresh_claude_models(&p.dir)).is_ok())
                && catalogue::claude_models_cached().map(|(rows, _)| rows) != before
            {
                publish_models(&svc);
            }
        });
    }
}

/// Every model list the launcher and focus mode pick from, into the state. Blocking (reads caches and
/// catalogues).
fn publish_models(svc: &Services) {
    let (providers, profiles, previous) = {
        let st = svc.state();
        (st.providers.ready().cloned().unwrap_or_default(), st.profiles.ready().cloned().unwrap_or_default(), st.models.clone())
    };
    let models = guard("catalogue", || {
        use bro_core::catalogue;
        let mut m = std::collections::BTreeMap::new();
        for p in &providers {
            m.insert(p.id.clone(), catalogue::provider_models(p));
        }
        for p in profiles.iter().filter(|p| p.is_gemini()) {
            let fallback = ["gemini-3.8-flash"].iter().map(|id| catalogue::ModelRow { id: (*id).into(), name: "Gemini Flash (offline fallback)".into(), context: None, pricing: None, reasoning: true, created: None }).collect();
            m.insert(p.id.clone(), previous.get(&p.id).cloned().unwrap_or(fallback));
        }
        m.insert("codex".to_string(), catalogue::codex_models(&bro_core::paths::codex_local_dir()));
        // what Anthropic lists for your Claude login (else bro's own list), for Claude Code and cross-login picks
        m.insert("claude".to_string(), catalogue::claude_models());
        m
    });
    if let Ok(m) = models {
        svc.update(|st| st.models = m);
    }
}

/// Model lists for the launcher; then, off the critical path, refresh the OpenRouter catalogue and the Claude
/// models when they're stale and publish again.
pub(super) fn load_models(svc: &Services) {
    publish_models(svc);
    let gemini = svc.clone();
    std::thread::spawn(move || {
        let profiles = gemini.state().profiles.ready().cloned().unwrap_or_default();
        for p in profiles.iter().filter(|p| p.is_gemini_api() && p.authenticated) {
            if let Some(key) = bro_core::gemini_api::key(p) {
                match bro_core::gemini_api::models(&key) {
                    Ok(models) => gemini.update(|st| { st.models.insert(p.id.clone(), models); }),
                    Err(e) => gemini.update(|st| { st.usage.entry(p.id.clone()).or_default().error = Some(e.to_string()); }),
                }
            }
        }
    });
    refresh_stale_models(svc);
}

fn note(st: &mut super::State, e: &str) {
    if !st.issues.iter().any(|i| i == e) {
        st.issues.push(e.to_string());
    }
}

fn avail<T>(r: Result<T, String>, issues: &mut Vec<String>) -> Avail<T> {
    match r {
        Ok(v) => Avail::Ready(v),
        Err(e) => {
            if !issues.contains(&e) {
                issues.push(e.clone());
            }
            Avail::Unavailable(e)
        }
    }
}

/// Checks usage every 60 s, or when kicked (`Services::refresh_usage`). Each login is read at most every
/// `cache::REFRESH_EVERY` (`cache::MANUAL_MIN_AGE` when kicked) and not at all while backing off after an
/// error, so opening the launcher or a view repeatedly never hammers the usage endpoints.
fn spawn_usage_loop(svc: &Services) {
    use bro_core::usage::cache::{MANUAL_MIN_AGE, REFRESH_EVERY};
    let (ktx, krx) = channel::<()>();
    svc.set_usage_kick(ktx);
    let svc = svc.clone();
    std::thread::spawn(move || {
        read_jsh(&svc);
        loop {
            let min_age = match krx.recv_timeout(Duration::from_secs(60)) {
                Ok(()) => MANUAL_MIN_AGE,
                Err(RecvTimeoutError::Timeout) => REFRESH_EVERY,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            while krx.try_recv().is_ok() {} // collapse a burst of kicks
            // the Just Superhuman credits alongside: asked again when kicked (at most every `MANUAL_MIN_AGE`),
            // and the files looked at every round (another bro or `bro jsh` may have signed in or out)
            if bro_core::jsh::signed_in() && min_age == MANUAL_MIN_AGE {
                std::thread::spawn(move || bro_core::jsh::login().refresh_if_stale(MANUAL_MIN_AGE));
            }
            read_jsh(&svc);
            fetch_usage(&svc, min_age);
        }
    });
}

fn fetch_usage(svc: &Services, min_age: Duration) {
    fetch_usage_with(svc, &|p| bro_core::usage::cache::due(p, min_age), &|p| guard_res("usage::fetch", || bro_core::usage::fetch(p)));
}

fn fetch_usage_with(
    svc: &Services,
    due: &dyn Fn(&bro_core::profiles::Profile) -> bool,
    fetch: &(impl Fn(&bro_core::profiles::Profile) -> Result<bro_core::usage::Usage, String> + Sync),
) {
    let profiles: Vec<_> = svc.state().profiles.ready().cloned().unwrap_or_default().into_iter().filter(|p| p.authenticated && due(p)).collect();
    if profiles.is_empty() {
        return;
    }
    svc.update(|st| {
        for p in &profiles {
            st.usage.entry(p.id.clone()).or_default().fetching = true;
        }
    });
    // Publish each account as it finishes; another account's timeout cannot hold it up.
    let pending = parking_lot::Mutex::new(profiles.iter());
    std::thread::scope(|scope| {
        // Bound simultaneous CLI processes / HTTP requests even with a large account pool.
        for _ in 0..profiles.len().min(4) {
            scope.spawn(|| loop {
                let Some(p) = pending.lock().next() else { break };
                let r = fetch(p);
                let entry = match r {
                    Ok(u) => {
                        let head = guard("usage::headroom", || bro_core::usage::headroom(p, &u)).ok();
                        UsageEntry { usage: Some(u), headroom: head, error: None, fetching: false }
                    }
                    Err(e) => {
                        let old = svc.state().usage.get(&p.id).cloned().unwrap_or_default();
                        UsageEntry { error: Some(e), fetching: false, ..old }
                    }
                };
                svc.update(|st| {
                    if let Some(quotas) = entry.usage.as_ref().and_then(|u| u.subscription.as_ref()) { st.models.insert(p.id.clone(), bro_core::gemini::model_rows(quotas)); }
                    st.usage.insert(p.id.clone(), entry);
                });
            });
        }
    });
    // Rank every Claude login by its latest reading, not just the ones read this round.
    let claude_cands: Vec<_> = {
        let st = svc.state();
        let profiles = st.profiles.ready().cloned().unwrap_or_default();
        profiles
            .into_iter()
            .filter(|p| p.authenticated && p.is_claude())
            .filter_map(|p| {
                let u = st.usage.get(&p.id)?.usage.clone()?;
                Some((p, u))
            })
            .collect()
    };
    let large = guard("usage::pick_by_size", || bro_core::usage::pick_by_size(&claude_cands, true)).ok().flatten();
    let small = guard("usage::pick_by_size", || bro_core::usage::pick_by_size(&claude_cands, false)).ok().flatten();
    svc.update(|st| {
        st.picks = (large, small);
        st.usage_at = Some(Instant::now());
    });
}

#[cfg(test)]
mod usage_tests {
    use super::*;
    use bro_core::profiles::{Profile, ProfileKind};
    use bro_core::usage::{Usage, Window};

    #[test]
    fn gemini_proxy_events_resolve_to_the_exact_profile_and_model() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = Services::offline(super::super::fallback_settings(), tx);
        let model = "gemini-text";
        let route_id = bro_core::launch::route_id("gemini:work", Some(model));
        svc.update(|st| st.proxy.routes.push(bro_proxy::Route {
            id: route_id.clone(),
            upstream: bro_proxy::Upstream::OpenAiChat { base_url: bro_core::gemini_api::BASE.into(), api_key: None },
            default_model: Some(model.into()), small_model: None, model_map: vec![], label: "Gemini".into(),
        }));
        let st = svc.state();
        let mut event = st.proxy.events.front().unwrap().clone();
        event.route_id = route_id;
        assert_eq!(gemini_profile_for_event(&st, &event).as_deref(), Some("gemini:work"));
        event.route_id = bro_core::launch::route_id("gemini:work", Some("another-model"));
        assert!(gemini_profile_for_event(&st, &event).is_none());
    }

    #[test]
    fn slow_account_does_not_delay_other_readings_and_failed_refresh_recovers() {
        crate::testkit::isolate();
        let (tx, events) = channel();
        let svc = Services::offline(super::super::fallback_settings(), tx);
        let profile = |name: &str, authenticated: bool| Profile {
            id: format!("codex:{name}"), kind: ProfileKind::CodexProfile, name: name.into(), dir: std::env::temp_dir().join(name),
            authenticated, plan: None, tier: None, identity: None, email: None,
        };
        let usage = |pct| Usage { five_hour: Some(Window { used_pct: pct, resets_at: None, window_mins: Some(300) }), fetched_at: 123, ..Default::default() };
        svc.update(|st| {
            st.profiles = Avail::Ready(vec![profile("slow", true), profile("fast", true), profile("logged-out", false)]);
            st.usage.clear();
            st.usage.insert("codex:slow".into(), UsageEntry { usage: Some(usage(10.0)), ..Default::default() });
        });
        let (release, blocked) = channel();
        let blocked = parking_lot::Mutex::new(blocked);
        let (started, ready) = channel();
        std::thread::scope(|scope| {
            let job = scope.spawn(|| fetch_usage_with(&svc, &|_| true, &|p| {
                match p.name.as_str() {
                    "slow" => {
                        started.send(()).unwrap();
                        blocked.lock().recv().unwrap();
                        Err("timeout".into())
                    }
                    "fast" => Ok(usage(63.0)),
                    _ => panic!("must not fetch an unauthenticated account"),
                }
            }));
            let started = ready.recv_timeout(Duration::from_secs(2)).is_ok();
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut fast_arrived = false;
            while Instant::now() < deadline {
                if svc.state().usage.get("codex:fast").is_some_and(|e| !e.fetching && e.usage.is_some()) {
                    fast_arrived = true;
                    break;
                }
                let _ = events.recv_timeout(Duration::from_millis(10));
            }
            // Release before assertions so a sequential-fetch regression cannot deadlock the test.
            release.send(()).unwrap();
            job.join().unwrap();
            assert!(started && fast_arrived, "fast usage must publish while slow usage is blocked");
        });
        {
            let st = svc.state();
            let slow = &st.usage["codex:slow"];
            assert!(!slow.fetching);
            assert_eq!(slow.error.as_deref(), Some("timeout"));
            assert_eq!(slow.usage.as_ref().unwrap().five_hour.as_ref().unwrap().used_pct, 10.0);
            assert_eq!(st.usage["codex:fast"].usage.as_ref().unwrap().five_hour.as_ref().unwrap().used_pct, 63.0);
            assert!(!st.usage.contains_key("codex:logged-out"));
            assert!(st.usage_at.is_some());
        }
        fetch_usage_with(&svc, &|_| true, &|_| Ok(usage(40.0)));
        let st = svc.state();
        assert!(st.usage.values().all(|e| e.error.is_none() && !e.fetching));
        assert_eq!(st.usage["codex:slow"].usage.as_ref().unwrap().five_hour.as_ref().unwrap().used_pct, 40.0);
    }
}

/// Attribute translated requests to a Gemini profile without putting its key in an event.
fn gemini_profile_for_event(st: &super::State, event: &bro_proxy::ProxyEvent) -> Option<String> {
    let route = st.proxy.routes.iter().find(|r| r.id == event.route_id)?;
    st.profiles.ready()?.iter().find(|p| p.is_gemini_api() && bro_core::launch::route_id(&p.id, route.default_model.as_deref()) == event.route_id).map(|p| p.id.clone())
}

/// Start the translating proxy on its own runtime thread.
pub(super) fn spawn_proxy(svc: &Services) {
    if svc.is_demo() || svc.inner.proxy.lock().is_some()
        || svc.inner.proxy_starting.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err()
    { return; }
    svc.update(|st| { st.proxy.status = Avail::Loading; st.proxy.enabled = true; });
    let svc = svc.clone();
    let worker = svc.clone();
    if let Err(error) = std::thread::Builder::new().name("bro-proxy-start".into()).spawn(move || {
        let svc = worker;
        let s = svc.settings().proxy;
        let token = svc.proxy_token();
        let cfg = bro_proxy::ProxyConfig { bind: "127.0.0.1".into(), port: if svc.inner.guest { 0 } else { s.port }, token: Some(token.clone()) };
        let opts = bro_proxy::ProxyOptions { trim: s.trim, trim_level: bro_proxy::TrimLevel::parse(&s.trim_level), ..Default::default() };
        match guard_res("proxy::start", || bro_proxy::ProxyHandle::start_with(cfg, opts)) {
            Ok(h) => {
                let port = guard("proxy::port", || h.port()).unwrap_or(s.port);
                let base = guard("proxy::base_url", || h.base_url()).unwrap_or_else(|_| format!("http://127.0.0.1:{port}"));
                let ev_svc = svc.clone();
                let _ = guard("proxy::on_event", || {
                    h.on_event(Box::new(move |e| {
                        let profile = gemini_profile_for_event(&ev_svc.state(), &e);
                        if let Some(id) = profile {
                            if let Err(err) = bro_core::gemini_api::record(&id, e.at_ms, e.status, e.input_tokens, e.output_tokens, e.cache_read_tokens) {
                                ev_svc.update(|st| { st.usage.entry(id.clone()).or_default().error = Some(err.to_string()); });
                            } else if let Ok(api) = bro_core::gemini_api::usage(&id) {
                                ev_svc.update(|st| {
                                    let entry = st.usage.entry(id).or_default();
                                    let usage = entry.usage.get_or_insert_with(Default::default);
                                    usage.api = Some(api);
                                    usage.fetched_at = crate::util::now_secs();
                                });
                            }
                        }
                        ev_svc.update(|st| {
                            st.proxy.events.push_back(e);
                            while st.proxy.events.len() > super::EVENT_CAP {
                                st.proxy.events.pop_front();
                            }
                        })
                    }))
                });
                let recent = guard("proxy::recent", || h.recent(super::EVENT_CAP)).unwrap_or_default();
                svc.set_proxy(Some(h));
                svc.update(|st| {
                    st.proxy.status = Avail::Ready(ProxyInfo { port, base, token });
                    st.proxy.events = recent.into_iter().collect();
                });
                svc.inner.proxy_starting.store(false, Ordering::Release);
                // pool account status, every 5 s while the proxy runs
                loop {
                    let dirs: Vec<std::path::PathBuf> = svc
                        .state()
                        .profiles
                        .ready()
                        .map(|ps| ps.iter().filter(|p| p.kind == bro_core::profiles::ProfileKind::ClaudeAccount && p.authenticated).map(|p| p.dir.clone()).collect())
                        .unwrap_or_default();
                    match svc.with_proxy("proxy::pool_status", |p| p.pool_status(&dirs)) {
                        Some(pool) => svc.update(|st| st.proxy.pool = pool),
                        None => break,
                    }
                    // proxy mode's logins, while it is on or its sessions still run
                    let shared = svc.settings().proxy.shared || svc.state().proxy.routes.iter().any(|r| r.upstream.family().is_some());
                    let logins = if shared {
                        let read = |f| svc.with_proxy("proxy::logins_status", |p| p.logins_status(f)).unwrap_or_default();
                        [bro_proxy::LoginFamily::Claude, bro_proxy::LoginFamily::Codex].into_iter().flat_map(read).collect()
                    } else {
                        vec![]
                    };
                    svc.update(|st| st.proxy.logins = logins);
                    std::thread::sleep(Duration::from_secs(5));
                }
            }
            Err(e) => {
                svc.update(|st| st.proxy.status = Avail::Unavailable(e.clone()));
                svc.inner.proxy_starting.store(false, Ordering::Release);
                if !super::guard::is_unimplemented(&e) {
                    svc.send(Event::Toast(Kind::Error, format!("proxy didn't start: {e}")));
                }
            }
        }
    }) {
        svc.inner.proxy_starting.store(false, Ordering::Release);
        svc.update(|st| st.proxy.status = Avail::Unavailable(format!("Could not start the translating proxy: {error}")));
    }
}

/// Push-to-talk sends the transcript to the orchestrator when the key is released.
/// Only starts when an API key for transcription is set, so the hotkey is never taken for nothing.
pub(super) fn spawn_voice(svc: &Services) {
    let svc = svc.clone();
    std::thread::spawn(move || {
        let generation = svc.voice_generation();
        let s = svc.settings().voice;
        if !s.enabled || !svc.runs_voice() {
            svc.update(|st| st.voice.running = None);
            return;
        }
        let key_found = bro_voice::Voice::api_key_available(&s.api_key_env);
        svc.update(|st| st.voice.key_found = Some(key_found));
        if !key_found {
            // the hotkey stays free until there is something to transcribe with
            svc.send(Event::Toast(Kind::Info, format!("Set {} to use push-to-talk.", s.api_key_env)));
            return;
        }
        let defaults = bro_voice::VoiceConfig::default();
        let cfg = bro_voice::VoiceConfig {
            hotkey: s.hotkey.clone().unwrap_or(defaults.hotkey.clone()),
            api_key_env: s.api_key_env.clone(),
            model: s.model.clone().unwrap_or(defaults.model.clone()),
            language: s.language.clone(),
            keywords: super::voice_keywords(),
            prompt: Some("Voice commands for bro, a terminal workspace: opening agent sessions in projects, sending them tasks, asking about their chats.".into()),
            ..defaults
        };
        let live = s.mode != "transcribe";
        let cfg = bro_voice::VoiceConfig {
            live: live.then(|| bro_voice::LiveConfig {
                model: s.live_model.clone().unwrap_or_else(|| bro_voice::DEFAULT_LIVE_MODEL.into()),
                voice: s.live_voice.clone().unwrap_or_else(|| bro_voice::DEFAULT_LIVE_VOICE.into()),
                instructions: super::LIVE_INSTRUCTIONS.into(),
                ..bro_voice::LiveConfig::default()
            }),
            log: Some(crate::util::bro_dir().join("voice.log")),
            ..cfg
        };
        let hotkey = cfg.hotkey.clone();
        let v_svc = svc.clone();
        // the pane in focus when the key went down is the one the words are for
        let spoken_to = parking_lot::Mutex::new(None::<String>);
        let summon = Summon::new(bro_voice::Voice::hotkey_is_modifier(&hotkey), Duration::from_millis(cfg.min_ms.into()));
        let started = guard_res("voice::start", || {
            bro_voice::Voice::start(
                cfg,
                Box::new(move |ev| match ev {
                    bro_voice::VoiceEvent::Pressed => summon.pressed(),
                    bro_voice::VoiceEvent::Released => summon.released(),
                    bro_voice::VoiceEvent::Listening => {
                        *spoken_to.lock() = v_svc.focused_session();
                        v_svc.send(Event::Toast(Kind::Info, if live { "listening…" } else { "listening… release to send to the orchestrator" }.into()));
                    }
                    bro_voice::VoiceEvent::Heard(text) => v_svc.send(Event::Toast(Kind::Info, format!("you: {text}"))),
                    bro_voice::VoiceEvent::Said(text) => v_svc.send(Event::Toast(Kind::Info, format!("Bro: {text}"))),
                    // The orchestrator's answer goes back to the voice to be spoken.
                    bro_voice::VoiceEvent::Delegation { id, request } => {
                        if request.trim().is_empty() {
                            v_svc.voice_delegation_result(&id, "The words didn't come through; ask the user to say that again.");
                        } else {
                            v_svc.orchestrator_send_voice(request, spoken_to.lock().clone(), Some(id));
                        }
                    }
                    bro_voice::VoiceEvent::Transcript(text) => {
                        v_svc.send(Event::Toast(Kind::Info, format!("you: {text}")));
                        v_svc.orchestrator_send_voice(text, spoken_to.lock().take(), None);
                    }
                    bro_voice::VoiceEvent::Error(e) => v_svc.send(Event::Toast(Kind::Error, format!("voice: {e}"))),
                    bro_voice::VoiceEvent::Level(_) | bro_voice::VoiceEvent::Partial(_) | bro_voice::VoiceEvent::Transcribing | bro_voice::VoiceEvent::Cancelled => {}
                }),
            )
        });
        match started {
            Ok(voice) => {
                if svc.keep_voice(voice, generation) {
                    svc.update(|st| (st.voice.running, st.voice.error) = (Some(hotkey), None));
                    svc.push_known_folders();
                }
            }
            Err(e) => {
                svc.update(|st| st.voice.error = Some(e.to_string()));
                svc.send(Event::Toast(Kind::Error, format!("voice ({hotkey}) didn't start: {e}")));
            }
        }
    });
}

/// Brings bro forward when the voice key goes down. A modifier key (Right Win, Alt, Ctrl, Shift) may be the
/// start of a chord for the app in front (Win+E, Ctrl+C), so for those bro waits until the press is a hold.
struct Summon {
    modifier: bool,
    hold: Duration,
    /// bumped on every press and release: a wait that sees it move was a tap or a chord
    press: Arc<AtomicU64>,
}

impl Summon {
    fn new(modifier: bool, hold: Duration) -> Summon {
        Summon { modifier, hold, press: Arc::default() }
    }

    fn pressed(&self) {
        let n = self.press.fetch_add(1, Ordering::AcqRel) + 1;
        let (press, wait) = (self.press.clone(), self.modifier.then_some(self.hold));
        std::thread::spawn(move || {
            if let Some(wait) = wait {
                std::thread::sleep(wait);
                if press.load(Ordering::Acquire) != n {
                    return;
                }
            }
            crate::instance::bring_self_to_front();
        });
    }

    fn released(&self) {
        self.press.fetch_add(1, Ordering::AcqRel);
    }
}

/// Start the bridge host and its status poller.
pub(super) fn spawn_bridge(svc: &Services) {
    let svc = svc.clone();
    std::thread::spawn(move || {
        let starting = svc.inner.workspace_reconcile.lock();
        if svc.inner.stopping.load(Ordering::Acquire) { return; }
        let s = svc.settings().bridge;
        let bind = if s.enabled { s.bind.clone() } else { "127.0.0.1".into() };
        let existing = { svc.inner.bridge.read().clone() };
        if let Some(existing) = existing {
            if existing.bind_address() == bind { return; }
            existing.shutdown();
            svc.set_bridge(None);
        }
        let cfg = bro_bridge::BridgeConfig { port: s.port, automatic_port: s.automatic_port, bind, data_root: crate::util::bro_dir().join("bridge"), web_interface: s.web_interface };
        let cmd_svc = svc.clone();
        let started = guard_res("bridge::start", || {
            bro_bridge::Bridge::start(cfg, Box::new(move |c| cmd_svc.send(Event::Bridge(c))))
        });
        let b = match started {
            Ok(b) => b,
            Err(e) => {
                svc.update(|st| st.bridge.status = Avail::Unavailable(e.clone()));
                if !super::guard::is_unimplemented(&e) {
                    svc.send(Event::Toast(Kind::Error, format!("bridge didn't start: {e}")));
                }
                return;
            }
        };
        let n_svc = svc.clone();
        let _ = guard("bridge::on_notification", || {
            b.on_notification(Box::new(move |n| n_svc.send(Event::Toast(Kind::Bridge, if n.body.is_empty() { n.title } else { format!("{} — {}", n.title, n.body) }))))
        });
        let o_svc = svc.clone();
        let _ = guard("bridge::on_orchestrator_update", || {
            b.on_orchestrator_update(Box::new(move |u| match u {
                // a spoken question (tagged with its GPT-Live delegation): the voice says the answer
                bro_bridge::OrchestratorUpdate::Reply { text, tag: Some(id) } => o_svc.voice_delegation_result(&id, if text.trim().is_empty() { "Done." } else { text.trim() }),
                bro_bridge::OrchestratorUpdate::Failed { message, tag: Some(id) } => o_svc.voice_delegation_result(&id, &format!("That didn't work: {message}")),
                bro_bridge::OrchestratorUpdate::Step { summary, tag: Some(id) } => o_svc.voice_delegation_progress(&id, &summary),
                bro_bridge::OrchestratorUpdate::Reply { text, tag: None } if !text.trim().is_empty() => o_svc.send(Event::Toast(Kind::Info, format!("Orchestrator: {}", super::brief(&text)))),
                bro_bridge::OrchestratorUpdate::Failed { message, tag: None } => o_svc.send(Event::Toast(Kind::Error, format!("Orchestrator: {message}"))),
                _ => {}
            }))
        });
        // panels, schedules and stop / fresh start go to bro's orchestrator session, not Hugh's own Claude Code
        let _ = guard("bridge::route_orchestrator", || b.route_orchestrator(true));
        let _ = guard("bridge::set_media_anywhere", || b.set_media_anywhere(!s.protect_media));
        let voice = super::live_voice::bridge_config(&svc.settings().voice);
        let _ = guard("bridge::set_voice_config", || b.set_voice_config(voice));
        let mut disk_mobile = std::fs::read_to_string(bro_core::paths::settings_path()).ok()
            .and_then(|text| toml::from_str::<bro_core::config::Settings>(&text).ok()).map(|settings| settings.mobile_companion);
        let _ = guard("bridge::set_rmm_settings", || b.set_rmm_settings(svc.settings().mobile_companion));
        let w_svc = svc.clone();
        let _ = guard("bridge::on_watchdog_update", || b.on_watchdog_update(Box::new(move |u| w_svc.on_watchdog_update(u))));
        let qr = s.enabled.then(|| guard("bridge::pairing_qr", || b.pairing_qr()).ok().flatten()).flatten();
        svc.set_bridge(Some(b.clone()));
        svc.update(|st| st.bridge.qr = qr);
        svc.push_bridge_profiles();
        svc.push_known_folders();
        svc.send(Event::BridgeStarted);
        drop(starting);
        // poll status while this bridge is the live one
        let mut polls = 0u32;
        loop {
            if svc.inner.stopping.load(Ordering::Acquire) || svc.inner.bridge.read().as_ref().is_none_or(|current| !current.same_service(&b)) { break; }
            // Secondary windows save the same settings file. Observe changes to this
            // section so their Off/View only switches revoke the primary's viewers too.
            // Comparing disk snapshots avoids replaying an old file over an in-flight save.
            if let Some(mobile) = std::fs::read_to_string(bro_core::paths::settings_path()).ok()
                .and_then(|text| toml::from_str::<bro_core::config::Settings>(&text).ok()).map(|settings| settings.mobile_companion)
                && disk_mobile.as_ref() != Some(&mobile)
            {
                disk_mobile = Some(mobile.clone());
                svc.update(|state| state.settings.mobile_companion = mobile.clone());
                let _ = guard("bridge::set_rmm_settings", || b.set_rmm_settings(mobile));
            }
            match guard("bridge::status", || b.status()) {
                Ok(status) => {
                    let projects: Vec<super::ClientProject> = guard("bridge::client_projects", || b.client_projects())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|p| super::ClientProject { key: svc.project_for(&p.cwd).key, name: p.name, order: p.order })
                        .collect();
                    let calls = guard("bridge::voice_calls", || b.voice_calls()).unwrap_or_default();
                    // The key lookup may read the registry: every 10 s, on this thread.
                    let ready = (polls % 5 == 0).then(|| guard("bridge::voice_ready", || b.voice_ready()).unwrap_or_else(Err));
                    polls = polls.wrapping_add(1);
                    svc.update(|st| {
                        st.bridge.status = if s.enabled { Avail::Ready(status) } else { Avail::Unavailable("LAN access is off · local workspace available".into()) };
                        st.bridge.projects = projects;
                        st.bridge.voice_calls = calls;
                        if let Some(ready) = ready { st.bridge.voice_ready = Some(ready); }
                    });
                }
                Err(e) => {
                    svc.update(|st| st.bridge.status = Avail::Unavailable(e));
                    break;
                }
            }
            std::thread::sleep(Duration::from_secs(2));
            if !svc.bridge_running() || (!svc.state().bridge.enabled && !bro_core::justconnect::load().enabled) {
                break;
            }
        }
    });
}
