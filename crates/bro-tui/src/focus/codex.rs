//! One catalog per Codex home. Neither file I/O nor starting the CLI belongs on the render thread.

use super::Lists;
use crate::pane::Event;
use bro_core::catalogue::{ModelChoice, cached_codex_choices, live_codex_choices};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc::Sender};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Default)]
pub struct Catalog {
    choices: Option<Arc<Vec<ModelChoice>>>,
    stamp: Option<(SystemTime, u64)>,
    checked: Option<Instant>,
    queried: Option<Instant>,
    checking: bool,
    refreshing: bool,
    failed: bool,
}

impl Catalog {
    pub fn demo(rows: Vec<ModelChoice>) -> Self {
        Self { choices: Some(Arc::new(rows)), ..Self::default() }
    }

    pub fn snapshot(&self) -> (Option<Arc<Vec<ModelChoice>>>, &'static str) {
        let status = match (self.choices.is_some(), self.refreshing, self.failed) {
            (false, false, true) => "unavailable",
            (false, ..) => "loading",
            (true, true, _) => "refreshing",
            (true, false, true) => "stale",
            _ => "ready",
        };
        (self.choices.clone(), status)
    }

    fn begin(&mut self, force: bool) -> bool {
        if self.checking || (!force && self.checked.is_some_and(|at| at.elapsed() < Duration::from_secs(10))) {
            return false;
        }
        let interval = if force { 2 } else if self.failed { 60 } else { 900 };
        self.refreshing = self.queried.is_none_or(|at| at.elapsed() >= Duration::from_secs(interval));
        self.checking = true;
        true
    }

    // Read a cache update once. A truncated write must be retried, not remembered as a good file.
    fn read_disk(&mut self, home: &Path) {
        let stamp = std::fs::metadata(home.join("models_cache.json")).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if stamp != self.stamp && let Some(rows) = cached_codex_choices(home) {
            self.choices = Some(Arc::new(rows));
            self.stamp = stamp;
            self.failed = false;
        }
    }

    fn finish(&mut self, live: Option<Vec<ModelChoice>>) {
        if self.refreshing {
            self.queried = Some(Instant::now());
            self.failed = live.is_none();
            if let Some(rows) = live { self.choices = Some(Arc::new(rows)); }
        }
        self.checked = Some(Instant::now());
        self.checking = false;
        self.refreshing = false;
    }
}

pub fn get(lists: &Arc<Mutex<Lists>>, tx: &Sender<Event>, home: PathBuf, force: bool, demo: bool) -> (Option<Arc<Vec<ModelChoice>>>, &'static str) {
    let mut guard = lists.lock();
    if demo {
        return guard.models.entry(home).or_insert_with(|| Catalog::demo(bro_core::catalogue::codex_default_choices())).snapshot();
    }
    let entry = guard.models.entry(home.clone()).or_default();
    if !entry.begin(force) { return entry.snapshot(); }
    let current = entry.snapshot();
    let mut next = entry.clone();
    drop(guard);
    let (lists, tx) = (lists.clone(), tx.clone());
    std::thread::spawn(move || {
        let previous = next.stamp;
        next.read_disk(&home);
        if next.stamp != previous && next.refreshing {
            lists.lock().models.insert(home.clone(), next.clone());
            let _ = tx.send(Event::Services);
        }
        let live = if next.refreshing { live_codex_choices(&home).ok() } else { None };
        next.finish(live);
        lists.lock().models.insert(home, next);
        let _ = tx.send(Event::Services);
    });
    current
}

#[test]
fn codex_catalog_recovers_from_a_missing_cache_and_survives_partial_writes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("models_cache.json");
    let mut catalog = Catalog::default();
    assert!(catalog.begin(false));
    assert!(!catalog.begin(true), "a second client joins the same read");
    catalog.read_disk(temp.path());
    assert_eq!(catalog.snapshot().1, "loading");
    catalog.finish(None);
    assert_eq!(catalog.snapshot().1, "unavailable");
    std::fs::write(&path, r#"{"models":[{"slug":"new","supported_reasoning_levels":["high","persistent"]}]}"#).unwrap();
    catalog.read_disk(temp.path());
    assert_eq!(catalog.snapshot().0.unwrap()[0].levels[1].id, "persistent");
    std::fs::write(&path, "{").unwrap();
    catalog.read_disk(temp.path());
    assert_eq!(catalog.snapshot().0.unwrap()[0].id, "new");
    std::fs::write(&path, r#"{"models":[{"slug":"changed"}]}"#).unwrap();
    catalog.read_disk(temp.path());
    assert_eq!(catalog.snapshot().0.unwrap()[0].id, "changed");
    catalog.queried = None;
    assert!(catalog.begin(true));
    assert_eq!(catalog.snapshot().1, "refreshing");
    catalog.finish(None);
    assert_eq!(catalog.snapshot().1, "stale");
    assert_eq!(catalog.snapshot().0.unwrap()[0].id, "changed");
}
