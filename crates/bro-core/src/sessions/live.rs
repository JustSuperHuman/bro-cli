//! Live agent panes: which transcript a running Claude/Codex pane is writing
//! ([`Binder`]), reading it incrementally ([`Tail`]) and what bro shows about it
//! ([`AgentFacts`]: files sent to the user, files touched, why it is waiting, its last words
//! and Claude's own `away_summary` recap). See `docs/agent-insights.md`.
//!
//! Everything here does blocking file I/O: call it from a worker thread, never the TUI thread.
//! Pi/omp panes are not bound (their insights stay empty).
use super::{SessionInfo, find_in_profile, holders::ProcessTree, latest_for_where};
use crate::util::{parse_iso_ms, path_key, read_json, same_path};
use crate::{Harness, paths, profiles};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// A first read starts at most this far from the end of the file.
pub const FIRST_READ_MAX: u64 = 4 * 1024 * 1024;
/// Reasons and "asked" lines are cut to this many characters (with `…`).
pub const REASON_MAX: usize = 80;
/// `last_assistant` is cut to this many characters.
pub const LAST_ASSISTANT_MAX: usize = 160;
/// Lists in [`AgentFacts`] keep at most this many entries.
pub const LIST_MAX: usize = 500;
/// `prompt` and `reply` are cut to this many characters.
pub const TEXT_MAX: usize = 1200;
/// The plan keeps at most this many steps.
pub const PLAN_MAX: usize = 50;
/// `urls` keeps at most this many.
pub const URL_MAX: usize = 20;
/// How much of the final assistant text the "asked" rule looks at.
const ASKED_WINDOW: usize = 700;

// ---------------------------------------------------------------------------------------
// Binding a pane to its transcript
// ---------------------------------------------------------------------------------------

/// `<CLAUDE_CONFIG_DIR>/sessions/<pid>.json`, which Claude Code keeps current for each
/// running process (it follows `/clear` and `/resume`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeSessionFile {
    pub pid: u32,
    pub session_id: String,
    pub cwd: Option<PathBuf>,
    /// Claude's own "busy" / "idle"
    pub status: Option<String>,
    /// The session's display name (`/rename` or derived)
    pub name: Option<String>,
    pub started_at_ms: Option<i64>,
    pub updated_at_ms: Option<i64>,
}

fn parse_claude_session_file(v: &Value) -> Option<ClaudeSessionFile> {
    let session_id = v.get("sessionId")?.as_str()?.to_string();
    if !super::is_uuid(&session_id) {
        return None;
    }
    Some(ClaudeSessionFile {
        pid: v
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
            .unwrap_or(0),
        session_id,
        cwd: v
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
        status: v.get("status").and_then(Value::as_str).map(str::to_string),
        name: v
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        started_at_ms: v.get("startedAt").and_then(Value::as_i64),
        updated_at_ms: v.get("updatedAt").and_then(Value::as_i64),
    })
}

/// Read `<config_dir>/sessions/<pid>.json`; `None` when missing or malformed.
pub fn read_claude_session_file(config_dir: &Path, pid: u32) -> Option<ClaudeSessionFile> {
    read_json(&config_dir.join("sessions").join(format!("{pid}.json")))
        .as_ref()
        .and_then(parse_claude_session_file)
}

/// Every readable `<config_dir>/sessions/*.json`.
pub fn list_claude_session_files(config_dir: &Path) -> Vec<ClaudeSessionFile> {
    let Ok(dir) = std::fs::read_dir(config_dir.join("sessions")) else {
        return vec![];
    };
    dir.flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            read_json(&e.path())
                .as_ref()
                .and_then(parse_claude_session_file)
        })
        .collect()
}

/// Claude's project directory name for a cwd: every non-alphanumeric character becomes `-`.
pub fn claude_project_slug(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// `<config_dir>/projects/<slug>/<id>.jsonl`, looking in the cwd's slug first and then
/// every project directory. `None` until Claude has written the file.
pub fn claude_transcript_path(
    config_dir: &Path,
    session_id: &str,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    if !super::is_uuid(session_id) {
        return None;
    }
    let projects = config_dir.join("projects");
    let file = format!("{session_id}.jsonl");
    if let Some(cwd) = cwd {
        let p = projects.join(claude_project_slug(cwd)).join(&file);
        if p.is_file() {
            return Some(p);
        }
    }
    std::fs::read_dir(&projects)
        .ok()?
        .flatten()
        .map(|d| d.path().join(&file))
        .find(|p| p.is_file())
}

/// What bro knows about a pane when it starts.
#[derive(Debug, Clone)]
pub struct BindSpec {
    pub harness: Harness,
    /// "claude:work", "codex:local", … (None = the machine's own login)
    pub profile_id: Option<String>,
    /// Claude's `CLAUDE_CONFIG_DIR` / Codex's `CODEX_HOME`; derived from the profile when None
    pub config_dir: Option<PathBuf>,
    /// The agent process bro spawned
    pub pid: Option<u32>,
    pub cwd: PathBuf,
    pub started: SystemTime,
    /// The pane's own session ID from the launch command, when known.
    pub resume_id: Option<String>,
    /// The ID read by a native fork, which belongs to a different pane.
    pub fork_source: Option<String>,
}

/// Finds and follows the transcript a live pane is writing. Poll it from a worker thread;
/// it rate-limits itself.
#[derive(Debug)]
pub struct Binder {
    spec: BindSpec,
    path: Option<PathBuf>,
    session_id: Option<String>,
    /// Claude: the pid of the session file that matched (the real agent, when bro spawned a shim)
    status_pid: Option<u32>,
    /// Claude: `path` is the folder's newest transcript, bound before Claude said which session it runs
    guessed: bool,
    next: Option<Instant>,
    attempts: u32,
}

/// What a search found.
enum Found {
    /// the transcript, and the session's id when known
    Transcript(PathBuf, Option<String>),
    /// Claude: the session the agent runs, which has written nothing yet (no message sent)
    Unwritten(String),
}

/// Slack for clocks and file systems that round mtimes when matching "started after".
const START_SLACK: Duration = Duration::from_secs(5);
const CLAUDE_EVERY: Duration = Duration::from_secs(5);
const CODEX_SEARCH_EVERY: Duration = Duration::from_secs(3);
const CODEX_BOUND_EVERY: Duration = Duration::from_secs(15);
/// After this many unbound Codex searches, slow down to [`CODEX_BOUND_EVERY`].
const CODEX_FAST_ATTEMPTS: u32 = 20;

impl Binder {
    pub fn new(spec: BindSpec) -> Self {
        Binder {
            spec,
            path: None,
            session_id: None,
            status_pid: None,
            guessed: false,
            next: None,
            attempts: 0,
        }
    }

    pub fn spec(&self) -> &BindSpec {
        &self.spec
    }

    /// The transcript currently bound (None until found).
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The agent's own session id, when known (Claude: from `sessions/<pid>.json`).
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Claude's own live status from `sessions/<pid>.json`: Some(true) while a turn runs ("busy"),
    /// Some(false) when it's waiting ("idle"), None when there's no file or another value. Reads one small
    /// file; call it from a worker thread.
    pub fn claude_busy(&self) -> Option<bool> {
        (self.spec.harness == Harness::Claude).then_some(())?;
        let pid = self.status_pid.or(self.spec.pid)?;
        match read_claude_session_file(&self.config_dir(), pid)?.status.as_deref()? {
            "busy" => Some(true),
            "idle" | "waiting" => Some(false),
            _ => None,
        }
    }

    /// The pid the binder looks up (it can change if the pane restarts its agent).
    pub fn set_pid(&mut self, pid: Option<u32>) {
        if self.spec.pid != pid {
            self.spec.pid = pid;
            self.next = None;
        }
    }

    /// Re-check when due. Returns true when the bound transcript changed (the caller then
    /// starts a fresh [`Tail`] and [`AgentFacts`], or drops them when [`path`](Self::path) is None).
    pub fn poll(&mut self, now: Instant) -> bool {
        if self.next.is_some_and(|n| now < n) {
            return false;
        }
        let (found, every) = match self.spec.harness {
            Harness::Claude => (self.find_claude(), CLAUDE_EVERY),
            Harness::Codex => {
                let found = self.find_codex(now).map(|(p, id)| Found::Transcript(p, id));
                self.attempts += 1;
                let every = if found.is_some() || self.attempts > CODEX_FAST_ATTEMPTS {
                    CODEX_BOUND_EVERY
                } else {
                    CODEX_SEARCH_EVERY
                };
                (found, every)
            }
            Harness::Pi | Harness::Omp | Harness::Antigravity => (None, Duration::from_secs(3600)),
        };
        self.next = Some(now + every);
        let (path, id) = match found {
            None => return false,
            // A fresh session may have no transcript until its first prompt, including after /clear.
            Some(Found::Unwritten(id)) => {
                let changed = self.session_id.as_deref() != Some(id.as_str());
                self.session_id = Some(id);
                if !self.guessed && !changed {
                    return false;
                }
                self.guessed = false;
                return self.path.take().is_some();
            }
            Some(Found::Transcript(path, id)) => (path, id),
        };
        if id.is_some() {
            self.session_id = id;
        }
        let changed = !self.path.as_deref().is_some_and(|p| same_path(p, &path));
        if changed {
            self.path = Some(path);
        }
        changed
    }

    /// The agent's config dir: `CLAUDE_CONFIG_DIR` / `CODEX_HOME` as launched, else its login's, else the default.
    pub fn config_dir(&self) -> PathBuf {
        if let Some(d) = &self.spec.config_dir {
            return d.clone();
        }
        if let Some(p) = self.spec.profile_id.as_deref().and_then(profiles::get) {
            return p.dir;
        }
        match self.spec.harness {
            Harness::Codex => paths::codex_local_dir(),
            _ => paths::claude_local_dir(),
        }
    }

    fn since(&self) -> SystemTime {
        self.spec
            .started
            .checked_sub(START_SLACK)
            .unwrap_or(self.spec.started)
    }

    fn is_fork_source(&self, id: &str) -> bool {
        self.spec.fork_source.as_deref() == Some(id)
    }

    fn find_claude(&mut self) -> Option<Found> {
        let dir = self.config_dir();
        // 1. the process's own session file
        let by_pid = self
            .spec
            .pid
            .and_then(|pid| read_claude_session_file(&dir, pid))
            .filter(|f| !self.is_fork_source(&f.session_id));
        // 2. a session file for this cwd started with the pane (bro may have spawned a shim)
        let file = by_pid.or_else(|| {
            let tree = self.spec.fork_source.as_ref().and(self.spec.pid).and_then(super::holders::tree);
            let since_ms = crate::util::system_time_ms(self.since()) as i64;
            list_claude_session_files(&dir)
                .into_iter()
                .filter(|f| !self.is_fork_source(&f.session_id))
                .filter(|f| tree.as_ref().is_none_or(|pids| pids.contains(&f.pid)))
                .filter(|f| {
                    f.cwd
                        .as_deref()
                        .is_some_and(|c| same_path(c, &self.spec.cwd))
                })
                .filter(|f| f.started_at_ms.is_some_and(|t| t >= since_ms))
                .max_by_key(|f| f.started_at_ms)
        });
        if let Some(f) = file {
            if f.pid != 0 {
                self.status_pid = Some(f.pid);
            }
            let cwd = f.cwd.clone().unwrap_or_else(|| self.spec.cwd.clone());
            return Some(match claude_transcript_path(&dir, &f.session_id, Some(&cwd)) {
                Some(p) => {
                    self.guessed = false;
                    Found::Transcript(p, Some(f.session_id))
                }
                None => Found::Unwritten(f.session_id),
            });
        }
        // 3. the resumed session
        if let Some(id) = self.spec.resume_id.as_deref()
            && let Some(p) = claude_transcript_path(&dir, id, Some(&self.spec.cwd))
        {
            self.guessed = false;
            return Some(Found::Transcript(p, Some(id.to_string())));
        }
        if self.spec.fork_source.is_some() {
            return None;
        }
        // 4. the newest transcript for this cwd that no other running Claude has
        let others: Vec<String> = list_claude_session_files(&dir)
            .into_iter()
            .filter(|f| Some(f.pid) != self.spec.pid)
            .map(|f| f.session_id)
            .collect();
        let s = latest_for_where(
            Harness::Claude,
            self.spec.profile_id.as_deref(),
            &self.spec.cwd,
            self.since(),
            |s| !others.contains(&s.id),
        )?;
        self.guessed = true;
        Some(Found::Transcript(s.path, Some(s.id)))
    }

    fn find_codex(&mut self, now: Instant) -> Option<(PathBuf, Option<String>)> {
        if let Some(held) = self.find_codex_held(now) {
            return held;
        }
        // a rollout begun before the pane is another Codex's (a resumed one is found by its id below)
        let since = self.since();
        latest_for_where(
            Harness::Codex,
            self.spec.profile_id.as_deref(),
            &self.spec.cwd,
            since,
            |s| !self.is_fork_source(&s.id) && begun_since(&s.path, since),
        )
        .map(|s| (s.path, Some(s.id)))
        .or_else(|| {
            let id = self.spec.resume_id.as_deref()?;
            let login = self.spec.profile_id.as_deref().unwrap_or("codex:local");
            find_in_profile(Harness::Codex, id, Some(login)).map(|s| (s.path, Some(s.id)))
        })
    }
}

/// Workers polling together share the two system-wide scans for up to one second.
/// A pane started since the snapshot and the next search (at least 3s later) both
/// get a fresh scan. File ownership and the choice of rollout stay per pane.
struct CodexPoll {
    at: Instant,
    captured: SystemTime,
    local: PathBuf,
    profiles: PathBuf,
    processes: ProcessTree,
    by_folder: HashMap<(String, String), Vec<SessionInfo>>,
}

impl CodexPoll {
    fn scan(at: Instant, local: PathBuf, profiles: PathBuf) -> Option<Self> {
        let captured = SystemTime::now();
        let processes = ProcessTree::snapshot()?;
        let mut index = Self { at, captured, local, profiles, processes, by_folder: HashMap::new() };
        for session in super::list(&super::ListOpts { harnesses: vec![Harness::Codex], limit: super::DEFAULT_LIMIT }) {
            let (Some(profile), Some(cwd)) = (&session.profile_id, &session.cwd) else { continue };
            if !cwd.as_os_str().is_empty() {
                index.by_folder.entry((profile.clone(), path_key(cwd))).or_default().push(session);
            }
        }
        Some(index)
    }

    fn for_pane(spec: &BindSpec, now: Instant) -> Option<(HashSet<u32>, Vec<SessionInfo>)> {
        static SHARED: parking_lot::Mutex<Option<CodexPoll>> = parking_lot::Mutex::new(None);
        let pid = spec.pid?;
        let local = paths::codex_local_dir();
        let profiles = paths::codex_profiles_dir();
        let mut shared = SHARED.lock();
        if shared.as_ref().is_none_or(|index| {
            now.saturating_duration_since(index.at) >= Duration::from_secs(1)
                || spec.started > index.captured
                || local != index.local
                || profiles != index.profiles
        }) {
            *shared = Self::scan(now, local, profiles);
        }
        let index = shared.as_ref()?;
        let candidates = if spec.cwd.as_os_str().is_empty() {
            Vec::new()
        } else {
            let key = (spec.profile_id.clone().unwrap_or_else(|| "codex:local".into()), path_key(&spec.cwd));
            index.by_folder.get(&key).cloned().unwrap_or_default()
        };
        Some((index.processes.descendants(pid), candidates))
    }
}

impl Binder {
    /// The rollout the pane's own processes have open: Codex keeps the one it writes open while it runs, so a
    /// sibling Codex in the same folder (newer, busier, or begun after this pane) is never taken for this one.
    /// Several can be open (its sub-agents' are left out with the rest that aren't interactive): the newest wins.
    /// Some(None) when none of them is this pane's yet; None when bro can't tell (no pid, or the system doesn't
    /// say), and the folder's newest rollout is taken as before.
    ///
    /// Every rollout for the folder is a candidate, not only those touched since the pane began: Windows keeps the
    /// time a file was last written at its creation while Codex holds it open, and a pane that came back after bro
    /// restarted may be writing one begun long before. Who holds each is cached, so that's asked about once.
    fn find_codex_held(&self, now: Instant) -> Option<Option<(PathBuf, Option<String>)>> {
        let (tree, mut candidates) = CodexPoll::for_pane(&self.spec, now)?;
        // a resumed rollout among the folder's older ones, or under another folder
        if let Some(id) = self.spec.resume_id.as_deref()
            && !candidates.iter().any(|s| s.id == id)
            && let Some(s) = find_in_profile(Harness::Codex, id, Some(self.spec.profile_id.as_deref().unwrap_or("codex:local")))
        {
            candidates.push(s);
            candidates.sort_by_key(|s| std::cmp::Reverse(s.modified));
        }
        candidates.retain(|s| !self.is_fork_source(&s.id));
        let mut told = candidates.is_empty();
        for s in candidates {
            match super::holders::held_within(&s.path, &tree) {
                Some(true) => return Some(Some((s.path, Some(s.id)))),
                Some(false) => told = true,
                // gone since it was listed, or the system wouldn't say for this one
                None => {}
            }
        }
        told.then_some(None)
    }
}

/// `path` was created at or after `since` (true where the file system doesn't keep creation times).
fn begun_since(path: &Path, since: SystemTime) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.created())
        .ok()
        .is_none_or(|c| c >= since)
}

// ---------------------------------------------------------------------------------------
// Incremental reading
// ---------------------------------------------------------------------------------------

/// Reads new complete lines from a growing JSONL file.
#[derive(Debug)]
pub struct Tail {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    created: Option<SystemTime>,
    started: bool,
}

/// What one [`Tail::read`] produced.
#[derive(Debug, Default, PartialEq)]
pub struct TailRead {
    /// The file shrank or was replaced: drop everything derived from earlier lines
    /// (`lines` then start from the new file).
    pub reset: bool,
    pub lines: Vec<String>,
    /// Where this read began when it was the file's first (after `new` or a reset): 0 at the file's start, else
    /// [`FIRST_READ_MAX`] before its end, the earlier lines left out (a conversation reads them back:
    /// [`Conversation::history`](super::conversation::Conversation::history)).
    pub began: Option<u64>,
}

impl Tail {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Tail {
            path: path.into(),
            offset: 0,
            partial: Vec::new(),
            created: None,
            started: false,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Bytes consumed so far (including a pending partial line).
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Where the next line starts: the end of the last complete line read.
    pub fn lines_end(&self) -> u64 {
        self.offset - self.partial.len() as u64
    }

    /// New complete lines since the last call. The first call starts at most
    /// [`FIRST_READ_MAX`] from the end (dropping the cut-off first line).
    pub fn read(&mut self) -> std::io::Result<TailRead> {
        let mut file = std::fs::File::open(&self.path)?;
        let meta = file.metadata()?;
        let len = meta.len();
        let created = meta.created().ok();
        let mut out = TailRead::default();
        let replaced = self.started
            && (len < self.offset
                || (created.is_some() && self.created.is_some() && created != self.created));
        if replaced {
            out.reset = true;
            self.offset = 0;
            self.partial.clear();
            self.started = false;
        }
        let mut skip_first = false;
        if !self.started {
            self.started = true;
            self.created = created;
            if len > FIRST_READ_MAX {
                self.offset = len - FIRST_READ_MAX;
                skip_first = true;
            }
            out.began = Some(self.offset);
        }
        if len <= self.offset {
            return Ok(out);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buf = Vec::with_capacity((len - self.offset) as usize);
        file.take(len - self.offset).read_to_end(&mut buf)?;
        self.offset += buf.len() as u64;
        let mut data = std::mem::take(&mut self.partial);
        data.extend_from_slice(&buf);
        let mut start = 0;
        if skip_first {
            match data.iter().position(|&b| b == b'\n') {
                Some(i) => start = i + 1,
                None => {
                    self.partial = data;
                    // still inside the cut-off line: it never becomes a line of its own
                    self.partial.clear();
                    return Ok(out);
                }
            }
        }
        let mut rest = &data[start..];
        while let Some(i) = rest.iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&rest[..i]);
            let line = line.trim_end_matches('\r');
            if !line.trim().is_empty() {
                out.lines.push(line.to_string());
            }
            rest = &rest[i + 1..];
        }
        self.partial = rest.to_vec();
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// Facts
// ---------------------------------------------------------------------------------------

/// A file the agent deliberately sent to the user (Claude's `SendUserFile`).
#[derive(Debug, Clone, PartialEq)]
pub struct SentFile {
    pub path: PathBuf,
    pub caption: Option<String>,
    pub at_ms: Option<i64>,
    pub size: Option<u64>,
    pub is_image: bool,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchKind {
    Edit,
    Write,
    Create,
    Delete,
    Move,
    Read,
}

impl TouchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TouchKind::Edit => "edit",
            TouchKind::Write => "write",
            TouchKind::Create => "create",
            TouchKind::Delete => "delete",
            TouchKind::Move => "move",
            TouchKind::Read => "read",
        }
    }
}

/// A file the agent read or changed successfully.
#[derive(Debug, Clone, PartialEq)]
pub struct TouchedFile {
    pub path: PathBuf,
    pub kind: TouchKind,
    pub at_ms: Option<i64>,
    pub line: Option<u32>,
}

/// The last tool call still waiting for its result.
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub tool: String,
    /// "Bash: npm publish", "Question: Which DB?", …
    pub reason: String,
    pub at_ms: Option<i64>,
}

/// A web address the session mentioned: a dev server's `http://localhost:5173/`, a pull request, a deploy.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SeenUrl {
    pub url: String,
    pub at_ms: Option<i64>,
}

impl SeenUrl {
    /// On this machine (localhost, 127.x, `*.localhost`): a dev server, worth checking whether it's up.
    pub fn is_local(&self) -> bool {
        url::Url::parse(&self.url).ok().is_some_and(|u| is_local_host(u.host_str().unwrap_or_default()))
    }
}

fn is_local_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host == "localhost" || host.ends_with(".localhost") || host.starts_with("127.") || host == "::1" || host == "0.0.0.0"
}

/// The http(s) addresses in `text`, in order: trailing punctuation off, a dev server's `0.0.0.0` read as
/// `localhost` (what you'd open), each once.
pub fn find_urls(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("http").map(|i| i + from) {
        from = i + 4;
        let rest = &text[i..];
        if !(lower[i..].starts_with("http://") || lower[i..].starts_with("https://")) {
            continue;
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '|' | '^' | '{' | '}' | '\\' | '[' | ']'))
            .unwrap_or(rest.len());
        let mut cand = &rest[..end];
        // closing punctuation and a bracket the address didn't open
        loop {
            let trimmed = cand.trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '\u{2026}']);
            let trimmed = if trimmed.ends_with(')') && trimmed.matches('(').count() < trimmed.matches(')').count() { &trimmed[..trimmed.len() - 1] } else { trimmed };
            if trimmed.len() == cand.len() {
                break;
            }
            cand = trimmed;
        }
        from = i + cand.len().max(4);
        let Ok(mut u) = url::Url::parse(cand) else { continue };
        let Some(host) = u.host_str().map(str::to_string) else { continue };
        if host == "0.0.0.0" || host == "[::]" {
            let _ = u.set_host(Some("localhost"));
        }
        let s: String = u.into();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Where a step of the agent's plan stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepStatus {
    Pending,
    Active,
    Done,
}

/// One step of the agent's own task list (Claude `TodoWrite`, Codex `update_plan`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlanStep {
    pub text: String,
    pub status: StepStatus,
}

/// Steps from a `TodoWrite` (`todos[].content`) or `update_plan` (`plan[].step`) call's input.
fn plan_steps(items: &Value, text_key: &str) -> Option<Vec<PlanStep>> {
    let steps = items
        .as_array()?
        .iter()
        .filter_map(|t| {
            let text = t.get(text_key).and_then(Value::as_str)?.split_whitespace().collect::<Vec<_>>().join(" ");
            let status = match t.get("status").and_then(Value::as_str) {
                Some("in_progress") => StepStatus::Active,
                Some("completed") => StepStatus::Done,
                _ => StepStatus::Pending,
            };
            (!text.is_empty()).then_some(PlanStep { text, status })
        })
        .take(PLAN_MAX)
        .collect();
    Some(steps)
}

/// The turn ended on an API error (Claude's synthetic `isApiErrorMessage` entry, Codex's `error` event) and
/// nothing has happened since.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    /// Claude's `error` code (`server_error`, `rate_limit`, `authentication_failed`, `unknown`, ...); None for Codex
    pub code: Option<String>,
    pub text: String,
    /// Identifies this occurrence (the record's uuid, else its timestamp)
    pub id: String,
    pub at_ms: Option<i64>,
}

/// Text with the time it was written.
#[derive(Debug, Clone, PartialEq)]
pub struct Stamped {
    pub text: String,
    pub at_ms: Option<i64>,
}

#[derive(Debug, Clone)]
struct OpenCall {
    id: String,
    name: String,
    input: Value,
    at_ms: Option<i64>,
    /// Claude: the assistant message the call belongs to
    message_id: Option<String>,
}

/// Everything bro derives from one transcript. Feed it lines in order with [`ingest`](Self::ingest).
#[derive(Debug, Clone)]
pub struct AgentFacts {
    pub harness: Harness,
    /// Newest first, deduped by path
    pub sent: Vec<SentFile>,
    /// Newest first, deduped by path
    pub touched: Vec<TouchedFile>,
    pub pending: Option<Pending>,
    /// The turn ended on a question to the user: that line
    pub asked: Option<String>,
    /// Claude's own recap (`system`/`away_summary`)
    pub away_summary: Option<Stamped>,
    /// First sentence/line of the last assistant text
    pub last_assistant: Option<Stamped>,
    /// The last assistant text in full, up to [`TEXT_MAX`] characters
    pub reply: Option<Stamped>,
    /// The latest prompt you sent (cleaned; a slash command as `/name args`), up to [`TEXT_MAX`]
    pub prompt: Option<Stamped>,
    /// Claude: the session's name, yours (`custom-title`, from `/rename`) else its own (`ai-title`)
    pub custom_title: Option<String>,
    pub ai_title: Option<String>,
    /// Claude: the git branch the last record was written on
    pub branch: Option<String>,
    /// The agent's task list as it last wrote it (empty when it never made one)
    pub plan: Vec<PlanStep>,
    /// Web addresses from your prompts, its replies and its command output: newest first, each once
    pub urls: Vec<SeenUrl>,
    /// Newest record timestamp
    pub last_activity_ms: Option<i64>,
    /// The turn stopped on an API error, still unanswered
    pub api_error: Option<ApiError>,
    /// Codex: a turn is running (`task_started` seen, no `task_complete` / `turn_aborted` / error since).
    /// None until the transcript says either way.
    pub turn_open: Option<bool>,
    /// The agent's session id as recorded in the transcript
    pub session_id: Option<String>,
    pub cwd: Option<PathBuf>,
    /// Bumped whenever anything above changed
    pub revision: u64,
    open: Vec<OpenCall>,
    /// Codex apply_patch calls waiting for their outcome: call id → parsed changes
    patches: HashMap<String, Vec<(PathBuf, TouchKind)>>,
}

impl AgentFacts {
    pub fn new(harness: Harness) -> Self {
        AgentFacts {
            harness,
            sent: vec![],
            touched: vec![],
            pending: None,
            asked: None,
            away_summary: None,
            last_assistant: None,
            reply: None,
            prompt: None,
            custom_title: None,
            ai_title: None,
            branch: None,
            plan: vec![],
            urls: vec![],
            last_activity_ms: None,
            api_error: None,
            turn_open: None,
            session_id: None,
            cwd: None,
            revision: 0,
            open: vec![],
            patches: HashMap::new(),
        }
    }

    fn set_turn_open(&mut self, open: bool) {
        if self.turn_open != Some(open) {
            self.turn_open = Some(open);
            self.revision += 1;
        }
    }

    /// Ingest transcript lines (malformed lines are ignored). Returns true if anything changed.
    pub fn ingest<S: AsRef<str>>(&mut self, lines: &[S]) -> bool {
        let before = self.revision;
        for line in lines {
            self.ingest_line(line.as_ref());
        }
        self.revision != before
    }

    /// Ingest one JSONL line.
    pub fn ingest_line(&mut self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        self.ingest_value(&v);
    }

    /// Ingest one record already parsed (the line's JSON).
    pub fn ingest_value(&mut self, v: &Value) {
        let snapshot = self.fingerprint();
        if let Some(ts) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso_ms)
            && self.last_activity_ms.is_none_or(|t| ts > t)
        {
            self.last_activity_ms = Some(ts);
        }
        match self.harness {
            Harness::Claude => self.claude(v),
            Harness::Codex => self.codex(v),
            _ => {}
        }
        if self.fingerprint() != snapshot {
            self.revision += 1;
        }
    }

    /// A long transcript's first read starts near its end ([`FIRST_READ_MAX`]), and a Codex session that makes
    /// pictures gets long fast (each one is in it as megabytes of base64). The pictures, videos, sounds and PDFs
    /// it sent, made and looked at before `end` (where that read began; at most [`MEDIA_HISTORY_MAX`] before it)
    /// are read back and go below the newer ones. Blocking: lines that name no media and open no call aren't
    /// parsed. True when it found any.
    pub fn media_history(&mut self, path: &Path, end: u64) -> std::io::Result<bool> {
        use std::io::{BufRead, BufReader};
        let mut file = std::fs::File::open(path)?;
        let start = end.saturating_sub(MEDIA_HISTORY_MAX);
        // begun inside a line: that line is cut off
        let mut cut = false;
        if start > 0 {
            let mut before = [0u8];
            file.seek(SeekFrom::Start(start - 1))?;
            file.read_exact(&mut before)?;
            cut = before[0] != b'\n';
        }
        let mut older = AgentFacts::new(self.harness);
        let mut reader = BufReader::with_capacity(1 << 20, file);
        let (mut at, mut line) = (start, Vec::new());
        // the line the first read cut through ends after `end`: it's read whole here
        while at < end {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            at += n as u64;
            if std::mem::take(&mut cut) {
                continue;
            }
            let wanted = mentions_media_bytes(&line)
                || [&b"\"tool_use\""[..], b"\"function_call\"", b"\"custom_tool_call\"", b"\"session_meta\"", b"\"turn_context\""].iter().any(|k| memchr::memmem::find(&line, k).is_some());
            if wanted && let Ok(v) = serde_json::from_slice::<Value>(&line) {
                older.ingest_value(&v);
                // calls whose results named nothing were never read: keep only the latest few waiting
                if older.open.len() > 256 {
                    older.open.drain(..128);
                }
            }
        }
        let before = (self.sent.len(), self.touched.len());
        for s in older.sent {
            if self.sent.len() < LIST_MAX && !self.sent.iter().any(|n| path_key(&n.path) == path_key(&s.path)) {
                self.sent.push(s);
            }
        }
        for t in older.touched.into_iter().filter(|t| media_mime(&t.path).is_some()) {
            if self.touched.len() < LIST_MAX && !self.touched.iter().any(|n| path_key(&n.path) == path_key(&t.path)) {
                self.touched.push(t);
            }
        }
        if self.cwd.is_none() {
            self.cwd = older.cwd;
        }
        let found = (self.sent.len(), self.touched.len()) != before;
        if found {
            self.revision += 1;
        }
        Ok(found)
    }

    /// Whether Claude's `away_summary` is at least as new as the last assistant text.
    pub fn away_summary_is_fresh(&self) -> bool {
        match (&self.away_summary, &self.last_assistant) {
            (Some(_), None) => true,
            (Some(a), Some(l)) => match (a.at_ms, l.at_ms) {
                (Some(a), Some(l)) => a >= l,
                _ => false,
            },
            _ => false,
        }
    }

    /// A cheap hash of everything observable, to bump `revision` only on real changes.
    fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (
            self.sent.len(),
            self.sent.first().map(|s| (path_key(&s.path), s.at_ms)),
        )
            .hash(&mut h);
        (
            self.touched.len(),
            self.touched
                .first()
                .map(|t| (path_key(&t.path), t.at_ms, t.kind as u8, t.line)),
        )
            .hash(&mut h);
        self.pending.as_ref().map(|p| &p.reason).hash(&mut h);
        self.asked.hash(&mut h);
        self.away_summary
            .as_ref()
            .map(|a| (&a.text, a.at_ms))
            .hash(&mut h);
        self.last_assistant
            .as_ref()
            .map(|a| (&a.text, a.at_ms))
            .hash(&mut h);
        self.reply.as_ref().map(|a| (&a.text, a.at_ms)).hash(&mut h);
        self.prompt.as_ref().map(|a| (&a.text, a.at_ms)).hash(&mut h);
        (&self.custom_title, &self.ai_title, &self.branch, &self.plan).hash(&mut h);
        (self.urls.len(), self.urls.first()).hash(&mut h);
        (self.last_activity_ms, &self.session_id, &self.cwd).hash(&mut h);
        self.api_error.as_ref().map(|e| &e.id).hash(&mut h);
        h.finish()
    }

    /// `raw` as an absolute path, however the agent spelled it (`file://` URLs, `/C:/x`, `~/`, doubled
    /// separators), relative ones against the record's cwd (itself maybe a URL) or the session's.
    fn absolute(&self, raw: &str, record_cwd: Option<&str>) -> PathBuf {
        let plain = |s: &str| crate::file_links::plain_path(s).map(|p| single_separators(&p)).unwrap_or_else(|| PathBuf::from(s));
        let p = plain(raw);
        if p.is_absolute() {
            return p;
        }
        match record_cwd.filter(|c| !c.is_empty()).map(plain).or_else(|| self.cwd.clone()) {
            Some(cwd) => cwd.join(p),
            None => p,
        }
    }

    /// The pictures, videos, sounds and PDFs a reply names by their path: what the agent shows you (Codex links
    /// them, `[Before and after](/F:/x/compare.png)`; a Markdown link's words become the caption). Only files
    /// that are there.
    fn named_media(&mut self, text: &str, at_ms: Option<i64>) {
        if !mentions_media(text) {
            return;
        }
        // last first, so the one it names first ends up on top
        for link in crate::file_links::find_file_links(text).into_iter().rev() {
            let path = self.absolute(&link.path, None);
            let Some(mime) = media_mime(&path) else { continue };
            if !path.is_file() {
                continue;
            }
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let caption = (text[link.start..].starts_with('[') && link.label.trim() != name && link.label.trim() != link.path)
                .then(|| link.label.trim().trim_matches('`').to_string())
                .filter(|l| !l.is_empty());
            self.send(SentFile { path, caption, at_ms, size: None, is_image: mime.starts_with("image/"), mime_type: Some(mime.to_string()) });
        }
    }

    /// Media a tool call's command or output names that was created or changed once the call began: what a
    /// script, a converter, a copy or an MCP tool made. A file the call only read or listed is older than it.
    fn made_media(&mut self, text: &str, began_ms: Option<i64>, at_ms: Option<i64>, record_cwd: Option<&str>) {
        let Some(began) = began_ms else { return };
        if !mentions_media(text) {
            return;
        }
        let text = ends_of(text, MADE_SCAN_MAX);
        for link in crate::file_links::find_file_links(&text) {
            let path = self.absolute(&link.path, record_cwd);
            if media_mime(&path).is_none() {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let ms = |t: std::io::Result<std::time::SystemTime>| t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64);
            let (modified, created) = (ms(meta.modified()), ms(meta.created()));
            let since = began - MADE_SLACK_MS;
            // a copy keeps its source's modified time, but it was created now
            let kind = if created.is_some_and(|c| c >= since) {
                TouchKind::Create
            } else if modified.is_some_and(|m| m >= since) {
                TouchKind::Write
            } else {
                continue;
            };
            self.touch(path, kind, at_ms, None);
        }
    }

    fn touch(&mut self, path: PathBuf, kind: TouchKind, at_ms: Option<i64>, line: Option<u32>) {
        let key = path_key(&path);
        self.touched.retain(|t| path_key(&t.path) != key);
        self.touched.insert(
            0,
            TouchedFile {
                path,
                kind,
                at_ms,
                line,
            },
        );
        self.touched.truncate(LIST_MAX);
    }

    fn send(&mut self, mut file: SentFile) {
        let key = path_key(&file.path);
        // sent again (a reply naming what SendUserFile sent): what was known about it stays
        if let Some(old) = self.sent.iter().find(|s| path_key(&s.path) == key) {
            file.caption = file.caption.or_else(|| old.caption.clone());
            file.size = file.size.or(old.size);
            file.mime_type = file.mime_type.or_else(|| old.mime_type.clone());
            file.is_image |= old.is_image;
        }
        self.sent.retain(|s| path_key(&s.path) != key);
        self.sent.insert(0, file);
        self.sent.truncate(LIST_MAX);
    }

    fn refresh_pending(&mut self) {
        self.pending = self.open.last().map(|c| Pending {
            tool: c.name.clone(),
            reason: reason_for_tool(&c.name, &c.input),
            at_ms: c.at_ms,
        });
    }

    fn user_prompt(&mut self) {
        self.api_error = None;
        self.open.clear();
        self.asked = None;
        self.refresh_pending();
    }

    /// Remember the addresses in `text` (written at `at_ms`) ahead of older ones, keeping their order.
    fn saw_urls(&mut self, text: &str, at_ms: Option<i64>) {
        for url in find_urls(text).into_iter().rev() {
            self.urls.retain(|u| u.url != url);
            self.urls.insert(0, SeenUrl { url, at_ms });
        }
        self.urls.truncate(URL_MAX);
    }

    fn prompt_text(&mut self, text: Option<String>, at_ms: Option<i64>) {
        if let Some(text) = text {
            self.prompt = Some(Stamped {
                text: truncate(&text, TEXT_MAX),
                at_ms,
            });
        }
    }

    fn assistant_text(&mut self, text: &str, at_ms: Option<i64>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.last_assistant = Some(Stamped {
            text: first_sentence(text, LAST_ASSISTANT_MAX),
            at_ms,
        });
        self.reply = Some(Stamped {
            text: truncate(text, TEXT_MAX),
            at_ms,
        });
        self.saw_urls(text, at_ms);
        self.named_media(text, at_ms);
        self.asked = asked_line(text);
    }

    // ---- Claude ------------------------------------------------------------------------

    fn claude(&mut self, v: &Value) {
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return;
        }
        if let Some(id) = v.get("sessionId").and_then(Value::as_str) {
            self.session_id = Some(id.to_string());
        }
        if let Some(cwd) = v
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.cwd = Some(PathBuf::from(cwd));
        }
        if let Some(b) = v
            .get("gitBranch")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && *s != "HEAD")
        {
            self.branch = Some(b.to_string());
        }
        let at = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso_ms);
        let cwd = v.get("cwd").and_then(Value::as_str);
        let named = |key: &str| {
            v.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        match v.get("type").and_then(Value::as_str) {
            Some("ai-title") => {
                if let Some(t) = named("aiTitle") {
                    self.ai_title = Some(t);
                }
            }
            Some("custom-title") => {
                if let Some(t) = named("customTitle") {
                    self.custom_title = Some(t);
                }
            }
            Some("system") if v.get("subtype").and_then(Value::as_str) == Some("away_summary") => {
                if let Some(text) = v
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.away_summary = Some(Stamped {
                        text: text.to_string(),
                        at_ms: at,
                    });
                }
            }
            Some("assistant") => {
                let msg = v.get("message");
                self.api_error = (v.get("isApiErrorMessage").and_then(Value::as_bool)
                    == Some(true))
                .then(|| ApiError {
                    code: v.get("error").and_then(Value::as_str).map(str::to_string),
                    text: claude_text(msg),
                    id: v
                        .get("uuid")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| at.unwrap_or_default().to_string()),
                    at_ms: at,
                });
                let message_id = msg
                    .and_then(|m| m.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                // A new assistant message means calls from an older one will never get results.
                if message_id.is_some()
                    && self
                        .open
                        .iter()
                        .any(|c| c.message_id.is_some() && c.message_id != message_id)
                {
                    self.open
                        .retain(|c| c.message_id.is_none() || c.message_id == message_id);
                    self.refresh_pending();
                }
                let Some(blocks) = msg.and_then(|m| m.get("content")).and_then(Value::as_array)
                else {
                    return;
                };
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                self.assistant_text(t, at);
                            }
                        }
                        Some("tool_use") => {
                            let (Some(id), Some(name)) = (
                                b.get("id").and_then(Value::as_str),
                                b.get("name").and_then(Value::as_str),
                            ) else {
                                continue;
                            };
                            // The text before a tool call was not the end of the turn.
                            self.asked = None;
                            let input = b.get("input").cloned().unwrap_or(Value::Null);
                            if name == "TodoWrite"
                                && let Some(steps) = input.get("todos").and_then(|t| plan_steps(t, "content"))
                            {
                                self.plan = steps;
                            }
                            self.open.retain(|c| c.id != id);
                            self.open.push(OpenCall {
                                id: id.to_string(),
                                name: name.to_string(),
                                input,
                                at_ms: at,
                                message_id: message_id.clone(),
                            });
                            self.refresh_pending();
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                    return;
                }
                let content = v.get("message").and_then(|m| m.get("content"));
                let results: Vec<&Value> = content
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter(|b| {
                                b.get("type").and_then(Value::as_str) == Some("tool_result")
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if results.is_empty() {
                    // A real prompt (string or text blocks) starts a new turn.
                    if content.is_some() {
                        self.user_prompt();
                        let prompt = super::describe::claude_prompt(content);
                        if let Some(p) = &prompt {
                            self.saw_urls(p, at);
                        }
                        self.prompt_text(prompt, at);
                    }
                    return;
                }
                let tool_result = v.get("toolUseResult");
                for r in results {
                    let Some(id) = r.get("tool_use_id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(pos) = self.open.iter().position(|c| c.id == id) else {
                        continue;
                    };
                    let call = self.open.remove(pos);
                    // what a command printed: a dev server's address, a deploy, a pull request
                    if matches!(call.name.as_str(), "Bash" | "BashOutput") {
                        let printed = tool_result
                            .and_then(|t| t.get("stdout"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| match r.get("content") {
                                Some(Value::String(s)) => s.clone(),
                                other => claude_text(Some(&serde_json::json!({ "content": other }))),
                            });
                        self.saw_urls(&printed, at.or(call.at_ms));
                    }
                    let failed = r.get("is_error").and_then(Value::as_bool) == Some(true)
                        || tool_result
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.trim_start().starts_with("Error"));
                    // pictures, videos, sounds and PDFs a script, an MCP tool or a subagent made
                    if !failed && !matches!(call.name.as_str(), "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "SendUserFile" | "Glob" | "Grep" | "LS" | "TodoWrite" | "WebFetch" | "WebSearch") {
                        let mut text = String::new();
                        strings_in(&call.input, &mut text);
                        strings_in(r.get("content").unwrap_or(&Value::Null), &mut text);
                        if let Some(out) = tool_result.and_then(|t| t.get("stdout")).and_then(Value::as_str) {
                            text.push_str(out);
                        }
                        self.made_media(&text, call.at_ms, at.or(call.at_ms), cwd);
                    }
                    if !failed {
                        self.claude_success(&call, tool_result, at.or(call.at_ms), cwd);
                    }
                }
                self.refresh_pending();
            }
            _ => {}
        }
    }

    fn claude_success(
        &mut self,
        call: &OpenCall,
        result: Option<&Value>,
        at: Option<i64>,
        cwd: Option<&str>,
    ) {
        let input = &call.input;
        let file_path = || {
            input
                .get("file_path")
                .or_else(|| input.get("notebook_path"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        match call.name.as_str() {
            "SendUserFile" => {
                let caption = input
                    .get("caption")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let attachments = result
                    .and_then(|r| r.get("attachments"))
                    .and_then(Value::as_array);
                if let Some(list) = attachments.filter(|a| !a.is_empty()) {
                    for a in list {
                        let Some(p) = a.get("path").and_then(Value::as_str) else {
                            continue;
                        };
                        self.send(SentFile {
                            path: self.absolute(p, cwd),
                            caption: caption.clone(),
                            at_ms: at,
                            size: a.get("size").and_then(Value::as_u64),
                            is_image: a.get("isImage").and_then(Value::as_bool).unwrap_or(false),
                            mime_type: a
                                .get("media_type")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                        });
                    }
                } else if let Some(files) = input.get("files").and_then(Value::as_array) {
                    for p in files.iter().filter_map(Value::as_str) {
                        let path = self.absolute(p, cwd);
                        let mime = guess_image_mime(&path);
                        self.send(SentFile {
                            path,
                            caption: caption.clone(),
                            at_ms: at,
                            size: None,
                            is_image: mime.is_some(),
                            mime_type: mime.map(str::to_string),
                        });
                    }
                }
            }
            "Edit" | "MultiEdit" | "NotebookEdit" => {
                if let Some(p) = file_path() {
                    let line = result
                        .and_then(|r| r.get("structuredPatch"))
                        .and_then(Value::as_array)
                        .and_then(|h| h.first())
                        .and_then(first_changed_line);
                    self.touch(self.absolute(p, cwd), TouchKind::Edit, at, line);
                }
            }
            "Write" => {
                if let Some(p) = file_path() {
                    let kind = if result.and_then(|r| r.get("type")).and_then(Value::as_str)
                        == Some("create")
                    {
                        TouchKind::Create
                    } else {
                        TouchKind::Write
                    };
                    self.touch(self.absolute(p, cwd), kind, at, None);
                }
            }
            "Read" => {
                if let Some(p) = file_path() {
                    let line = input
                        .get("offset")
                        .and_then(Value::as_u64)
                        .filter(|&n| n > 0)
                        .and_then(|n| u32::try_from(n).ok());
                    self.touch(self.absolute(p, cwd), TouchKind::Read, at, line);
                }
            }
            _ => {}
        }
    }

    // ---- Codex -------------------------------------------------------------------------

    fn codex(&mut self, v: &Value) {
        let at = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso_ms);
        let Some(payload) = v.get("payload") else {
            return;
        };
        let kind = payload.get("type").and_then(Value::as_str);
        match v.get("type").and_then(Value::as_str) {
            Some("session_meta") | Some("turn_context") => {
                if let Some(id) = payload.get("id").and_then(Value::as_str) {
                    self.session_id = Some(id.to_string());
                }
                if let Some(cwd) = payload
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    self.cwd = Some(PathBuf::from(cwd));
                }
            }
            Some("response_item") => match kind {
                Some("message")
                    if payload.get("role").and_then(Value::as_str) == Some("assistant") =>
                {
                    let text: String = payload
                        .get("content")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|b| b.get("text").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    self.assistant_text(&text, at);
                }
                Some("function_call") | Some("custom_tool_call") => {
                    let (Some(id), Some(name)) = (
                        payload.get("call_id").and_then(Value::as_str),
                        payload.get("name").and_then(Value::as_str),
                    ) else {
                        return;
                    };
                    let input = match payload.get("arguments") {
                        Some(Value::String(s)) => {
                            serde_json::from_str(s).unwrap_or(Value::String(s.clone()))
                        }
                        Some(other) => other.clone(),
                        None => payload.get("input").cloned().unwrap_or(Value::Null),
                    };
                    if name == "apply_patch"
                        && let Some(text) = input
                            .as_str()
                            .or_else(|| input.get("input").and_then(Value::as_str))
                    {
                        let changes = parse_apply_patch(text)
                            .into_iter()
                            .map(|(p, k)| (self.absolute(&p, None), k))
                            .collect();
                        self.patches.insert(id.to_string(), changes);
                    }
                    if name == "update_plan"
                        && let Some(steps) = input.get("plan").and_then(|p| plan_steps(p, "step"))
                    {
                        self.plan = steps;
                    }
                    self.asked = None;
                    self.open.retain(|c| c.id != id);
                    self.open.push(OpenCall {
                        id: id.to_string(),
                        name: name.to_string(),
                        input,
                        at_ms: at,
                        message_id: None,
                    });
                    self.refresh_pending();
                }
                Some("function_call_output") | Some("custom_tool_call_output") => {
                    let Some(id) = payload.get("call_id").and_then(Value::as_str) else {
                        return;
                    };
                    // command output (not a patch's or a web search's): addresses it printed
                    let open = self.open.iter().find(|c| c.id == id).cloned();
                    let call = open.as_ref().map(|c| c.name.clone());
                    if call.as_deref().is_some_and(|n| n != "apply_patch" && !n.contains("search") && !n.contains("fetch")) {
                        let printed = match payload.get("output") {
                            Some(Value::String(s)) => s.clone(),
                            Some(o) => o.get("output").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| o.to_string()),
                            None => String::new(),
                        };
                        self.saw_urls(&printed, at);
                        let failed = printed.trim_start().starts_with("Error") || printed.contains("unable to locate image");
                        if let Some(c) = open.as_ref().filter(|_| !failed) {
                            match c.name.as_str() {
                                // the picture it looked at
                                "view_image" => {
                                    if let Some(p) = c.input.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                        let path = self.absolute(p, None);
                                        self.touch(path, TouchKind::Read, at, None);
                                    }
                                }
                                // what an older Codex's commands and MCP tools made (a newer one says in its items)
                                "shell" | "local_shell" | "container.exec" | "shell_command" | "exec_command" => {
                                    let mut text = String::new();
                                    strings_in(&c.input, &mut text);
                                    text.push_str(&printed);
                                    let cwd = c.input.get("workdir").and_then(Value::as_str).map(str::to_string);
                                    self.made_media(&text, c.at_ms, at, cwd.as_deref());
                                }
                                n if n.contains("__") => {
                                    self.made_media(&printed, c.at_ms, at, None);
                                }
                                _ => {}
                            }
                        }
                    }
                    self.open.retain(|c| c.id != id);
                    if let Some(changes) = self.patches.remove(id) {
                        let output = payload
                            .get("output")
                            .map(|o| o.to_string().to_lowercase())
                            .unwrap_or_default();
                        if !(output.contains("error") || output.contains("failed")) {
                            for (p, k) in changes {
                                self.touch(p, k, at, None);
                            }
                        }
                    }
                    self.refresh_pending();
                }
                _ => {}
            },
            Some("event_msg") => match kind {
                Some("user_message") => {
                    self.user_prompt();
                    let text = payload.get("message").and_then(Value::as_str).unwrap_or_default();
                    self.saw_urls(text, at);
                    self.prompt_text(super::describe::codex_prompt(text), at);
                }
                Some("error") => {
                    self.set_turn_open(false);
                    let text = payload
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    self.api_error = Some(ApiError {
                        code: None,
                        id: at.unwrap_or_default().to_string(),
                        text,
                        at_ms: at,
                    });
                }
                Some("task_started") | Some("agent_message") => {
                    if kind == Some("task_started") {
                        self.set_turn_open(true);
                    }
                    self.api_error = None
                }
                Some("task_complete") | Some("turn_aborted") => {
                    self.set_turn_open(false);
                    self.open.clear();
                    self.refresh_pending();
                }
                // an older Codex: a picture it looked at, one it made
                Some("view_image_tool_call") => {
                    if let Some(p) = payload.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let path = self.absolute(p, None);
                        self.touch(path, TouchKind::Read, at, None);
                    }
                }
                Some(k) if k.starts_with("image_generation") => {
                    if let Some(saved) = payload.get("saved_path").or_else(|| payload.get("savedPath")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let path = self.absolute(saved, None);
                        let mime = media_mime(&path);
                        self.send(SentFile { path, caption: None, at_ms: at, size: None, is_image: mime.is_some_and(|m| m.starts_with("image/")), mime_type: mime.map(str::to_string) });
                    }
                }
                Some("patch_apply_end") => {
                    let id = payload
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    self.patches.remove(&id);
                    if payload.get("success").and_then(Value::as_bool) == Some(false) {
                        return;
                    }
                    if let Some(changes) = payload.get("changes").and_then(Value::as_object) {
                        for (p, change) in changes {
                            self.codex_change(p, change, at);
                        }
                    }
                }
                Some("item_completed") => {
                    let Some(item) = payload.get("item") else {
                        return;
                    };
                    let status = item.get("status").and_then(Value::as_str);
                    if matches!(status, Some("failed") | Some("declined")) {
                        return;
                    }
                    let began = payload.get("started_at_ms").and_then(Value::as_i64).or(at);
                    // a picture it made you (image generation): where it was saved, after the ones it worked from
                    if let Some(saved) = item.get("savedPath").or_else(|| item.get("saved_path")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        for input in item.get("inputImages").and_then(Value::as_array).into_iter().flatten() {
                            if let Some(p) = input.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                let path = self.absolute(p, None);
                                self.touch(path, TouchKind::Read, began, None);
                            }
                        }
                        let path = self.absolute(saved, None);
                        let mime = media_mime(&path);
                        self.send(SentFile { path, caption: None, at_ms: at, size: None, is_image: mime.is_some_and(|m| m.starts_with("image/")), mime_type: mime.map(str::to_string) });
                        return;
                    }
                    match item.get("type").and_then(Value::as_str) {
                        // a picture it looked at (`file:///F:/x.png`)
                        Some("ImageView") => {
                            if let Some(p) = item.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                let path = self.absolute(p, None);
                                self.touch(path, TouchKind::Read, at, None);
                            }
                        }
                        // what an MCP tool made (a picture generator's file, a render)
                        Some("McpToolCall") => {
                            let mut text = String::new();
                            strings_in(item.get("arguments").unwrap_or(&Value::Null), &mut text);
                            strings_in(item.get("result").unwrap_or(&Value::Null), &mut text);
                            self.made_media(&text, began, at, None);
                        }
                        Some("FileChange") => {
                            if let Some(changes) = item.get("changes").and_then(Value::as_object) {
                                for (p, change) in changes {
                                    self.codex_change(p, change, at);
                                }
                            }
                        }
                        Some("CommandExecution") => {
                            let cwd = item.get("cwd").and_then(Value::as_str);
                            for c in item
                                .get("parsed_cmd")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                            {
                                if c.get("type").and_then(Value::as_str) == Some("read")
                                    && let Some(p) = c
                                        .get("path")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                {
                                    self.touch(self.absolute(p, cwd), TouchKind::Read, at, None);
                                }
                            }
                            // what the command made: a chart, a render, a converted or copied file
                            if item.get("exit_code").and_then(Value::as_i64).unwrap_or(0) == 0 {
                                let mut text = String::new();
                                strings_in(item.get("command").unwrap_or(&Value::Null), &mut text);
                                if let Some(out) = item.get("aggregated_output").and_then(Value::as_str) {
                                    text.push_str(out);
                                }
                                self.made_media(&text, began, at, cwd);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn codex_change(&mut self, path: &str, change: &Value, at: Option<i64>) {
        let kind = match change.get("type").and_then(Value::as_str) {
            Some("add") => TouchKind::Create,
            Some("delete") => TouchKind::Delete,
            _ => TouchKind::Edit,
        };
        if let Some(to) = change
            .get("move_path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.touch(self.absolute(to, None), TouchKind::Move, at, None);
            return;
        }
        let line = change
            .get("unified_diff")
            .and_then(Value::as_str)
            .and_then(first_hunk_line);
        self.touch(self.absolute(path, None), kind, at, line);
    }
}

/// `+12` from the first `@@ -a,b +12,c @@` hunk header.
fn first_hunk_line(diff: &str) -> Option<u32> {
    let header = diff.lines().find(|l| l.starts_with("@@"))?;
    let plus = header.split_whitespace().find(|w| w.starts_with('+'))?;
    plus[1..]
        .split(',')
        .next()?
        .parse()
        .ok()
        .filter(|&n: &u32| n > 0)
}

/// The first added or removed line of a `structuredPatch` hunk. `newStart` is where the hunk
/// begins, which is up to three context lines before the change.
fn first_changed_line(hunk: &Value) -> Option<u32> {
    let start = hunk.get("newStart").and_then(Value::as_u64)?;
    let context = hunk
        .get("lines")
        .and_then(Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .filter_map(Value::as_str)
                .take_while(|l| !l.starts_with('+') && !l.starts_with('-'))
                .count() as u64
        })
        .unwrap_or(0);
    u32::try_from(start + context).ok()
}

/// `*** Add|Update|Delete File: <path>` (and `*** Move to: <path>`) from an apply_patch body.
pub fn parse_apply_patch(text: &str) -> Vec<(String, TouchKind)> {
    let mut out: Vec<(String, TouchKind)> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        let (kind, rest) = if let Some(r) = line.strip_prefix("*** Add File: ") {
            (TouchKind::Create, r)
        } else if let Some(r) = line.strip_prefix("*** Update File: ") {
            (TouchKind::Edit, r)
        } else if let Some(r) = line.strip_prefix("*** Delete File: ") {
            (TouchKind::Delete, r)
        } else if let Some(r) = line.strip_prefix("*** Move to: ") {
            out.pop();
            (TouchKind::Move, r)
        } else {
            continue;
        };
        out.push((rest.trim().to_string(), kind));
    }
    out
}

/// Every string in `v` onto `out`, a line each, except pictures' bytes (`data`) and a block's `type`.
fn strings_in(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => {
            out.push_str(s);
            out.push('\n');
        }
        Value::Array(a) => a.iter().for_each(|v| strings_in(v, out)),
        Value::Object(o) => o.iter().filter(|(k, _)| !matches!(k.as_str(), "data" | "type" | "media_type" | "mimeType")).for_each(|(_, v)| strings_in(v, out)),
        _ => {}
    }
}

/// The most of a transcript's earlier part [`AgentFacts::media_history`] reads back.
pub const MEDIA_HISTORY_MAX: u64 = 256 * 1024 * 1024;

/// How much of one tool call's command and output is read for the media it made (its start and its end).
const MADE_SCAN_MAX: usize = 256 * 1024;
/// A file created or changed this soon before its call began still counts as the call's (coarse file times).
const MADE_SLACK_MS: i64 = 2_000;

/// A picture, video, sound or PDF's type, by its extension (the set the media panel and the phone show).
pub fn media_mime(path: &Path) -> Option<&'static str> {
    mime_of_ext(&path.extension()?.to_str()?.to_ascii_lowercase())
}

/// [`media_mime`] for a lowercase extension.
fn mime_of_ext(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "ogv" => "video/ogg",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

/// `text` names a file with a media extension somewhere (cheap: before looking for paths in it).
fn mentions_media(text: &str) -> bool {
    mentions_media_bytes(text.as_bytes())
}

/// [`mentions_media`] for a line not decoded yet.
fn mentions_media_bytes(b: &[u8]) -> bool {
    memchr::memchr_iter(b'.', b).any(|i| {
        let mut ext = [0u8; 4];
        let n = b[i + 1..].iter().take_while(|c| c.is_ascii_alphanumeric()).take(5).count();
        if !(2..=4).contains(&n) {
            return false;
        }
        for (d, c) in ext.iter_mut().zip(&b[i + 1..i + 1 + n]) {
            *d = c.to_ascii_lowercase();
        }
        std::str::from_utf8(&ext[..n]).is_ok_and(|e| mime_of_ext(e).is_some())
    })
}

/// `text`, or its first and last `max / 2` bytes when it's longer (a long log's paths are at either end).
fn ends_of(text: &str, max: usize) -> std::borrow::Cow<'_, str> {
    if text.len() <= max {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut head = max / 2;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - max / 2;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    std::borrow::Cow::Owned(format!("{}\n{}", &text[..head], &text[tail..]))
}

/// `F:\\x\\\\y.png` (a path from inside a quoted string) as `F:\x\y.png`; a leading `\\` (a share) stays.
fn single_separators(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if !s.contains("\\\\") && !s.contains("//") {
        return path.to_path_buf();
    }
    let (lead, rest) = s.split_at(if s.starts_with("\\\\") || s.starts_with("//") { 2 } else { 0 });
    let mut out = String::with_capacity(s.len());
    out.push_str(lead);
    let mut last_sep = false;
    for c in rest.chars() {
        let sep = c == '/' || c == '\\';
        if !(sep && last_sep) {
            out.push(c);
        }
        last_sep = sep;
    }
    PathBuf::from(out)
}

fn guess_image_mime(path: &Path) -> Option<&'static str> {
    match path
        .extension()?
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------
// Pure text rules
// ---------------------------------------------------------------------------------------

/// Cut to `max` characters, ending in `…` when cut. Whitespace runs collapse to one space.
pub fn truncate(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
    out = out.trim_end().to_string();
    out.push('…');
    out
}

fn basename(p: &str) -> &str {
    p.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(p)
}

/// Why a pending tool call is waiting, herdr-island style: `Bash: <description|command>`,
/// `Edit: <basename>`, `Question: <header|question>`, `Approve the plan?`, `MCP: <tool>`,
/// Codex `request_user_input_async` → `Question: <title>`, else the tool name.
/// Cut to [`REASON_MAX`].
pub fn reason_for_tool(name: &str, input: &Value) -> String {
    let s = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let first_question = || {
        input
            .get("questions")
            .and_then(Value::as_array)
            .and_then(|q| q.first())
    };
    let text = match name {
        "Bash" => {
            let what = s(input.get("description")).or_else(|| {
                s(input.get("command")).map(|c| c.lines().next().unwrap_or_default().to_string())
            });
            what.map_or_else(|| "Bash".to_string(), |w| format!("Bash: {w}"))
        }
        "Edit" | "MultiEdit" | "Write" | "Read" | "NotebookEdit" => {
            match s(input.get("file_path")).or_else(|| s(input.get("notebook_path"))) {
                Some(p) => format!("{name}: {}", basename(&p)),
                None => name.to_string(),
            }
        }
        "AskUserQuestion" => {
            let q = first_question();
            let what = s(q.and_then(|q| q.get("header")))
                .or_else(|| s(q.and_then(|q| q.get("question"))))
                .or_else(|| s(input.get("question")));
            what.map_or_else(|| "Question".to_string(), |w| format!("Question: {w}"))
        }
        "ExitPlanMode" => "Approve the plan?".to_string(),
        "request_user_input_async" | "request_user_input" => {
            let q = first_question();
            let what =
                s(q.and_then(|q| q.get("title"))).or_else(|| s(q.and_then(|q| q.get("question"))));
            what.map_or_else(|| "Question".to_string(), |w| format!("Question: {w}"))
        }
        "shell" | "local_shell" | "exec_command" | "shell_command" => {
            let cmd = match input.get("command").or_else(|| input.get("cmd")) {
                Some(Value::Array(parts)) => Some(
                    parts
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
                Some(Value::String(c)) => Some(c.clone()),
                _ => None,
            };
            cmd.filter(|c| !c.trim().is_empty()).map_or_else(
                || "Run a command".to_string(),
                |c| format!("Run: {}", c.lines().next().unwrap_or_default()),
            )
        }
        other if other.starts_with("mcp__") => {
            format!("MCP: {}", other.rsplit("__").next().unwrap_or(other))
        }
        other => other.to_string(),
    };
    truncate(&text, REASON_MAX)
}

/// The first sentence (or line) of `text`, cut to `max` characters. Markdown emphasis
/// and heading/bullet markers are dropped.
pub fn first_sentence(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .map(clean_markdown)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    let mut end = line.len();
    let bytes = line.as_bytes();
    for (i, c) in line.char_indices() {
        if matches!(c, '.' | '!' | '?') && (i + 1 == bytes.len() || bytes[i + 1] == b' ') {
            end = i + 1;
            break;
        }
    }
    truncate(&line[..end], max)
}

fn clean_markdown(line: &str) -> String {
    let t = line.trim();
    let t = t.trim_start_matches(['#', '>', '-', '*', '+']).trim_start();
    t.replace("**", "")
        .replace("__", "")
        .replace('`', "")
        .trim()
        .to_string()
}

/// Remove fenced code blocks, inline code and quoted strings so a `?` inside them
/// doesn't count.
fn strip_quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            out.push('\n');
            continue;
        }
        if in_fence {
            out.push('\n');
            continue;
        }
        let mut quote: Option<char> = None;
        for c in line.chars() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if matches!(c, '`' | '"' | '“' | '”') => {
                    quote = Some(if c == '“' { '”' } else { c })
                }
                None => out.push(c),
            }
        }
        out.push('\n');
    }
    out
}

const ASK_PHRASES: &[&str] = &[
    "let me know",
    "please confirm",
    "can you confirm",
    "could you confirm",
    "should i ",
    "shall i ",
    "want me to",
    "would you like",
    "do you want",
    "up to you",
    "your call",
    "go-ahead",
    "go ahead?",
    "which would you",
    "which do you",
];

/// The line a finished turn asks the user (attention-queue's rule): within the last
/// ~700 characters (code and quotes ignored), the last line ending in `?`, else the last
/// line with a "let me know / confirm / should I / want me to …" phrase.
/// Cut to [`REASON_MAX`].
pub fn asked_line(text: &str) -> Option<String> {
    let tail_start = text
        .char_indices()
        .rev()
        .nth(ASKED_WINDOW)
        .map_or(0, |(i, _)| i);
    let tail = strip_quoted(&text[tail_start..]);
    let lines: Vec<String> = tail
        .lines()
        .map(clean_markdown)
        .filter(|l| !l.is_empty())
        .collect();
    let ends_q = |l: &str| l.trim_end_matches([')', '*', '_', ' ', '.']).ends_with('?');
    let found = lines.iter().rev().find(|l| ends_q(l)).or_else(|| {
        lines.iter().rev().find(|l| {
            let lower = l.to_lowercase();
            ASK_PHRASES.iter().any(|p| lower.contains(p))
        })
    })?;
    // A long paragraph: keep the sentence holding the question.
    let sentence = found
        .split_inclusive(['.', '!', '?'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .rev()
        .find(|s| ends_q(s) || ASK_PHRASES.iter().any(|p| s.to_lowercase().contains(p)))
        .unwrap_or(found);
    Some(truncate(sentence, REASON_MAX))
}

/// Why a pane is waiting (section 3 of the doc): while it needs you, the pending call's
/// reason, else the screen prompt's title, else the question its turn ended on; when it
/// is done, only that question.
pub fn waiting_reason(
    facts: Option<&AgentFacts>,
    screen_prompt_title: Option<&str>,
    needs_you: bool,
) -> Option<String> {
    let asked = facts.and_then(|f| f.asked.clone());
    if !needs_you {
        return asked;
    }
    facts
        .and_then(|f| f.pending.as_ref().map(|p| p.reason.clone()))
        .or_else(|| {
            screen_prompt_title
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| truncate(t, REASON_MAX))
        })
        .or(asked)
}

/// The text blocks of a Claude message, joined.
fn claude_text(msg: Option<&Value>) -> String {
    msg.and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(
                    "
",
                )
        })
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_env::sandbox;
    use serde_json::json;

    #[test]
    fn edit_line_skips_the_hunks_leading_context() {
        // Real Claude Code shape: the hunk starts two context lines before the change.
        let hunk = json!({"oldStart": 1, "newStart": 1, "lines": [" a", " b", "-c", "+d", " e"]});
        assert_eq!(first_changed_line(&hunk), Some(3));
        assert_eq!(
            first_changed_line(&json!({"newStart": 12, "lines": []})),
            Some(12)
        );
        assert_eq!(first_changed_line(&json!({"lines": ["+x"]})), None);
    }

    fn claude_facts(lines: &[Value]) -> AgentFacts {
        let mut f = AgentFacts::new(Harness::Claude);
        f.ingest(&lines.iter().map(Value::to_string).collect::<Vec<_>>());
        f
    }

    fn codex_facts(lines: &[Value]) -> AgentFacts {
        let mut f = AgentFacts::new(Harness::Codex);
        f.ingest(&lines.iter().map(Value::to_string).collect::<Vec<_>>());
        f
    }

    fn assistant(msg: &str, ts: &str, content: Value) -> Value {
        json!({"type": "assistant", "timestamp": ts, "sessionId": "s1", "cwd": "F:\\proj", "message": {"id": msg, "role": "assistant", "content": content}})
    }

    fn result(ts: &str, id: &str, is_error: bool, tool_result: Value) -> Value {
        let mut block = json!({"type": "tool_result", "tool_use_id": id, "content": "ok"});
        if is_error {
            block["is_error"] = json!(true);
        }
        json!({"type": "user", "timestamp": ts, "cwd": "F:\\proj", "message": {"role": "user", "content": [block]}, "toolUseResult": tool_result})
    }

    #[test]
    fn api_errors_are_remembered_until_the_next_prompt_or_reply() {
        let err = json!({"type": "assistant", "timestamp": "2026-10-07T14:35:44Z", "uuid": "u9", "isApiErrorMessage": true, "error": "server_error",
            "message": {"id": "x", "model": "<synthetic>", "role": "assistant", "content": [{"type": "text", "text": "API Error: Connection lost mid-response. The response above may be incomplete."}]}});
        let mut f = claude_facts(&[
            assistant(
                "m1",
                "2026-10-07T14:35:00Z",
                json!([{"type": "text", "text": "working on it"}]),
            ),
            err.clone(),
        ]);
        let e = f.api_error.clone().expect("api error");
        assert_eq!(
            (e.code.as_deref(), e.id.as_str()),
            (Some("server_error"), "u9")
        );
        assert!(e.text.starts_with("API Error: Connection lost"));
        f.ingest(&[json!({"type": "user", "timestamp": "2026-10-07T14:36:00Z", "message": {"role": "user", "content": "continue"}}).to_string()]);
        assert!(f.api_error.is_none());
        f.ingest(&[err.to_string()]);
        assert!(f.api_error.is_some());
        f.ingest(&[assistant(
            "m2",
            "2026-10-07T14:37:00Z",
            json!([{"type": "text", "text": "back"}]),
        )
        .to_string()]);
        assert!(f.api_error.is_none());

        let mut c = codex_facts(&[
            json!({"type": "event_msg", "timestamp": "2026-10-01T09:00:01Z", "payload": {"type": "error", "message": "stream disconnected before completion"}}),
        ]);
        assert_eq!(
            c.api_error.as_ref().map(|e| e.text.as_str()),
            Some("stream disconnected before completion")
        );
        c.ingest(&[json!({"type": "event_msg", "timestamp": "2026-10-01T09:00:05Z", "payload": {"type": "task_started"}}).to_string()]);
        assert_eq!(c.turn_open, Some(true), "a Codex turn is running");
        c.ingest(&[json!({"type": "event_msg", "timestamp": "2026-10-01T09:00:06Z", "payload": {"type": "task_complete"}}).to_string()]);
        assert_eq!(c.turn_open, Some(false), "and done");
        c.ingest(&[json!({"type": "event_msg", "timestamp": "2026-10-01T09:00:07Z", "payload": {"type": "task_started"}}).to_string()]);
        assert!(c.api_error.is_none());
    }

    #[test]
    fn claude_sent_and_touched_files_follow_successful_results() {
        let f = claude_facts(&[
            json!({"type": "user", "timestamp": "2026-10-01T10:00:00Z", "cwd": "F:\\proj", "message": {"role": "user", "content": "make a chart"}}),
            assistant(
                "m1",
                "2026-10-01T10:00:01Z",
                json!([{"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "F:\\proj\\src\\a.rs", "offset": 40, "limit": 20}}]),
            ),
            result(
                "2026-10-01T10:00:02Z",
                "t1",
                false,
                json!({"type": "text", "file": {"filePath": "F:\\proj\\src\\a.rs"}}),
            ),
            assistant(
                "m2",
                "2026-10-01T10:00:03Z",
                json!([{"type": "tool_use", "id": "t2", "name": "Edit", "input": {"file_path": "F:\\proj\\src\\a.rs", "old_string": "a", "new_string": "b"}}]),
            ),
            result(
                "2026-10-01T10:00:04Z",
                "t2",
                false,
                json!({"filePath": "F:\\proj\\src\\a.rs", "structuredPatch": [{"oldStart": 12, "newStart": 12, "lines": []}]}),
            ),
            assistant(
                "m3",
                "2026-10-01T10:00:05Z",
                json!([{"type": "tool_use", "id": "t3", "name": "Edit", "input": {"file_path": "F:\\proj\\src\\missing.rs", "old_string": "x", "new_string": "y"}}]),
            ),
            result(
                "2026-10-01T10:00:06Z",
                "t3",
                true,
                json!("Error: String to replace not found in file."),
            ),
            assistant(
                "m4",
                "2026-10-01T10:00:07Z",
                json!([
                    {"type": "tool_use", "id": "t4", "name": "Write", "input": {"file_path": "out/chart.py", "content": "print()"}},
                    {"type": "tool_use", "id": "t5", "name": "NotebookEdit", "input": {"notebook_path": "F:\\proj\\nb.ipynb"}},
                ]),
            ),
            result(
                "2026-10-01T10:00:08Z",
                "t4",
                false,
                json!({"type": "create", "filePath": "F:\\proj\\out\\chart.py"}),
            ),
            result("2026-10-01T10:00:08Z", "t5", false, json!({})),
            assistant(
                "m5",
                "2026-10-01T10:00:09Z",
                json!([{"type": "tool_use", "id": "t6", "name": "SendUserFile", "input": {"files": ["F:\\proj\\out\\chart.png"], "caption": "The chart", "status": "normal"}}]),
            ),
            result(
                "2026-10-01T10:00:10Z",
                "t6",
                false,
                json!({"caption": "The chart", "attachments": [{"path": "F:\\proj\\out\\chart.png", "size": 2048, "isImage": true, "media_type": "image/png", "pathValidated": true}]}),
            ),
            assistant(
                "m6",
                "2026-10-01T10:00:11Z",
                json!([{"type": "tool_use", "id": "t7", "name": "SendUserFile", "input": {"files": "[\"F:\\\\proj\\\\x.png\"]"}}]),
            ),
            result(
                "2026-10-01T10:00:12Z",
                "t7",
                true,
                json!("Error: files must be an array"),
            ),
            assistant(
                "m7",
                "2026-10-01T10:00:13Z",
                json!([{"type": "tool_use", "id": "t8", "name": "SendUserFile", "input": {"files": ["F:\\proj\\report.pdf"]}}]),
            ),
            result(
                "2026-10-01T10:00:14Z",
                "t8",
                false,
                json!("1 file delivered"),
            ),
        ]);
        let sent: Vec<_> = f
            .sent
            .iter()
            .map(|s| {
                (
                    s.path.to_string_lossy().into_owned(),
                    s.is_image,
                    s.caption.clone(),
                )
            })
            .collect();
        assert_eq!(
            sent,
            [
                ("F:\\proj\\report.pdf".to_string(), false, None),
                (
                    "F:\\proj\\out\\chart.png".to_string(),
                    true,
                    Some("The chart".to_string())
                ),
            ]
        );
        assert_eq!(f.sent[1].mime_type.as_deref(), Some("image/png"));
        assert_eq!(f.sent[1].size, Some(2048));
        let touched: Vec<_> = f
            .touched
            .iter()
            .map(|t| (t.path.to_string_lossy().replace('/', "\\"), t.kind, t.line))
            .collect();
        assert_eq!(
            touched,
            [
                ("F:\\proj\\nb.ipynb".to_string(), TouchKind::Edit, None),
                (
                    "F:\\proj\\out\\chart.py".to_string(),
                    TouchKind::Create,
                    None
                ),
                ("F:\\proj\\src\\a.rs".to_string(), TouchKind::Edit, Some(12)),
            ],
            "the failed edit is skipped and a.rs is deduped to its newest touch"
        );
        assert!(f.pending.is_none());
        assert_eq!(f.session_id.as_deref(), Some("s1"));
        assert_eq!(f.last_activity_ms, parse_iso_ms("2026-10-01T10:00:14Z"));
    }

    #[test]
    fn claude_pending_reasons_and_turn_boundaries() {
        let mut f = claude_facts(&[assistant(
            "m1",
            "2026-10-01T10:00:00Z",
            json!([{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "rm -rf dist", "description": "Remove build output"}}]),
        )]);
        assert_eq!(
            f.pending.as_ref().unwrap().reason,
            "Bash: Remove build output"
        );
        f.ingest_line(&result("2026-10-01T10:00:01Z", "t1", false, json!({})).to_string());
        assert!(f.pending.is_none());

        f.ingest_line(&assistant("m2", "2026-10-01T10:00:02Z", json!([{"type": "tool_use", "id": "t2", "name": "AskUserQuestion", "input": {"questions": [{"header": "Database", "question": "Which DB?", "options": []}]}}])).to_string());
        assert_eq!(f.pending.as_ref().unwrap().reason, "Question: Database");
        // The user interrupted: a real prompt clears it.
        f.ingest_line(
            &json!({"type": "user", "message": {"content": "[Request interrupted by user]"}})
                .to_string(),
        );
        assert!(f.pending.is_none());

        f.ingest_line(&assistant("m3", "2026-10-01T10:00:03Z", json!([{"type": "tool_use", "id": "t3", "name": "ExitPlanMode", "input": {"plan": "…"}}])).to_string());
        assert_eq!(f.pending.as_ref().unwrap().reason, "Approve the plan?");
        // A newer assistant message means t3 will never get a result.
        f.ingest_line(&assistant("m4", "2026-10-01T10:00:04Z", json!([{"type": "tool_use", "id": "t4", "name": "mcp__github__create_pr", "input": {}}])).to_string());
        assert_eq!(f.pending.as_ref().unwrap().reason, "MCP: create_pr");
        // Parallel calls in one message: the last unresolved one is shown.
        f.ingest_line(&assistant("m4", "2026-10-01T10:00:04Z", json!([{"type": "tool_use", "id": "t5", "name": "Edit", "input": {"file_path": "C:\\a\\b\\lib.rs"}}])).to_string());
        assert_eq!(f.pending.as_ref().unwrap().reason, "Edit: lib.rs");
        f.ingest_line(&result("2026-10-01T10:00:05Z", "t5", false, json!({})).to_string());
        assert_eq!(f.pending.as_ref().unwrap().reason, "MCP: create_pr");
        // Sidechain (subagent) records are ignored.
        f.ingest_line(
            &json!({"type": "user", "isSidechain": true, "message": {"content": "sub prompt"}})
                .to_string(),
        );
        assert_eq!(f.pending.as_ref().unwrap().reason, "MCP: create_pr");
    }

    #[test]
    fn urls_come_from_prompts_replies_and_command_output() {
        assert_eq!(
            find_urls("Local:   http://localhost:5173/\n  Network: http://0.0.0.0:3000, docs (see https://example.com/a_(b)). Done: https://github.com/o/r/pull/12."),
            vec!["http://localhost:5173/", "http://localhost:3000/", "https://example.com/a_(b)", "https://github.com/o/r/pull/12"]
        );
        assert_eq!(find_urls("`https://x.dev/p` and \"http://127.0.0.1:8080/api\""), vec!["https://x.dev/p", "http://127.0.0.1:8080/api"]);
        assert!(find_urls("http:// nothing, httpx://no").is_empty());
        let f = claude_facts(&[
            json!({"type": "user", "timestamp": "2026-10-16T10:00:00Z", "message": {"content": "the staging site https://staging.app.dev is down"}}),
            assistant("m1", "2026-10-16T10:00:01Z", json!([{"type": "tool_use", "id": "b1", "name": "Bash", "input": {"command": "npm run dev"}}])),
            json!({"type": "user", "timestamp": "2026-10-16T10:00:09Z", "message": {"content": [{"type": "tool_result", "tool_use_id": "b1", "content": "ready"}]},
                "toolUseResult": {"stdout": "  VITE v6  ready\n  Local:   http://localhost:5173/\n", "stderr": ""}}),
            assistant("m2", "2026-10-16T10:00:02Z", json!([{"type": "tool_use", "id": "w1", "name": "WebFetch", "input": {"url": "https://docs.rs"}}])),
            json!({"type": "user", "timestamp": "2026-10-16T10:00:10Z", "message": {"content": [{"type": "tool_result", "tool_use_id": "w1", "content": "see https://docs.rs/other"}]}}),
        ]);
        let urls: Vec<_> = f.urls.iter().map(|u| (u.url.as_str(), u.is_local())).collect();
        assert_eq!(urls, vec![("http://localhost:5173/", true), ("https://staging.app.dev/", false)], "a web fetch's pages aren't the session's");
    }

    #[test]
    fn card_facts_titles_prompts_plans_and_replies() {
        let f = claude_facts(&[
            json!({"type": "user", "timestamp": "2026-10-15T10:00:00Z", "gitBranch": "main", "message": {"content": "add a  dark\nmode toggle"}}),
            json!({"type": "ai-title", "aiTitle": "Dark mode toggle", "sessionId": "s"}),
            assistant("m1", "2026-10-15T10:00:05Z", json!([{"type": "tool_use", "id": "t1", "name": "TodoWrite", "input": {"todos": [
                {"content": "Add the setting", "status": "completed", "activeForm": "Adding the setting"},
                {"content": "Wire the toggle", "status": "in_progress", "activeForm": "Wiring the toggle"},
                {"content": "Test it", "status": "pending", "activeForm": "Testing it"}]}}])),
            assistant("m2", "2026-10-15T10:01:00Z", json!([{"type": "text", "text": "Toggle works.\n\nNext I'll add tests."}])),
            json!({"type": "user", "timestamp": "2026-10-15T10:02:00Z", "message": {"content": "<command-name>/review</command-name>\n<command-args>src</command-args>"}}),
            json!({"type": "user", "timestamp": "2026-10-15T10:02:01Z", "message": {"content": "[Request interrupted by user]"}}),
        ]);
        assert_eq!(f.ai_title.as_deref(), Some("Dark mode toggle"));
        assert_eq!(f.custom_title, None);
        assert_eq!(f.branch.as_deref(), Some("main"));
        assert_eq!(f.prompt.as_ref().map(|p| p.text.as_str()), Some("/review src"), "a slash command counts, an interruption doesn't");
        assert_eq!(f.reply.as_ref().map(|p| p.text.as_str()), Some("Toggle works. Next I'll add tests."));
        assert_eq!(
            f.plan.iter().map(|s| (s.text.as_str(), s.status)).collect::<Vec<_>>(),
            vec![("Add the setting", StepStatus::Done), ("Wire the toggle", StepStatus::Active), ("Test it", StepStatus::Pending)]
        );
        let mut g = f.clone();
        let rev = g.revision;
        g.ingest_line(&json!({"type": "custom-title", "customTitle": "Toggle work"}).to_string());
        assert_eq!(g.custom_title.as_deref(), Some("Toggle work"));
        assert!(g.revision > rev, "a new title is a change");

        let c = codex_facts(&[
            json!({"type": "event_msg", "timestamp": "2026-10-15T10:00:00Z", "payload": {"type": "user_message", "message": "fix the flaky test"}}),
            json!({"type": "response_item", "timestamp": "2026-10-15T10:00:01Z", "payload": {"type": "function_call", "call_id": "c1", "name": "update_plan",
                "arguments": "{\"plan\":[{\"step\":\"Find the race\",\"status\":\"in_progress\"},{\"step\":\"Fix it\",\"status\":\"pending\"}]}"}}),
        ]);
        assert_eq!(c.prompt.as_ref().map(|p| p.text.as_str()), Some("fix the flaky test"));
        assert_eq!(c.plan.len(), 2);
        assert_eq!(c.plan[0].status, StepStatus::Active);
    }

    #[test]
    fn claude_asked_last_assistant_and_away_summary() {
        let mut f = claude_facts(&[assistant(
            "m1",
            "2026-10-01T10:00:00Z",
            json!([{"type": "text", "text": "Let me look at the tests first?"}, {"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "a"}}]),
        )]);
        assert!(
            f.asked.is_none(),
            "text followed by a tool call is not the end of the turn"
        );
        f.ingest_line(&result("2026-10-01T10:00:01Z", "t1", false, json!({})).to_string());
        f.ingest_line(
            &assistant(
                "m2",
                "2026-10-01T10:00:02Z",
                json!([{"type": "text", "text": "**Done.** I fixed the parser and added tests.\n\n```rust\nlet x = a?;\n```\nShould I also update the README, or leave it for now?"}]),
            )
            .to_string(),
        );
        assert_eq!(f.last_assistant.as_ref().unwrap().text, "Done.");
        assert_eq!(
            f.asked.as_deref(),
            Some("Should I also update the README, or leave it for now?")
        );
        assert!(!f.away_summary_is_fresh());
        f.ingest_line(&json!({"type": "system", "subtype": "away_summary", "content": "Parser fixed; README decision pending.", "timestamp": "2026-10-01T10:05:00Z"}).to_string());
        assert_eq!(
            f.away_summary.as_ref().unwrap().text,
            "Parser fixed; README decision pending."
        );
        assert!(f.away_summary_is_fresh());
        f.ingest_line(&json!({"type": "user", "timestamp": "2026-10-01T10:06:00Z", "message": {"content": [{"type": "text", "text": "yes"}]}}).to_string());
        assert!(f.asked.is_none());
        f.ingest_line(
            &assistant(
                "m3",
                "2026-10-01T10:07:00Z",
                json!([{"type": "text", "text": "Updated the README."}]),
            )
            .to_string(),
        );
        assert!(
            !f.away_summary_is_fresh(),
            "newer assistant text makes the summary stale"
        );
        assert!(f.asked.is_none());
    }

    #[test]
    fn codex_changes_reads_questions_and_old_apply_patch() {
        let f = codex_facts(&[
            json!({"type": "session_meta", "timestamp": "2026-10-01T09:00:00Z", "payload": {"id": "019a-codex", "cwd": "F:\\tools"}}),
            json!({"type": "event_msg", "timestamp": "2026-10-01T09:00:01Z", "payload": {"type": "user_message", "message": "fix it"}}),
            json!({"type": "event_msg", "timestamp": "2026-10-01T09:00:02Z", "payload": {"type": "item_completed", "item": {"type": "CommandExecution", "status": "completed", "parsed_cmd": [{"type": "read", "cmd": "Get-Content x", "name": "SKILL.md", "path": "C:/skills/SKILL.md"}, {"type": "unknown", "cmd": "ls"}]}}}),
            json!({"type": "event_msg", "timestamp": "2026-10-01T09:00:03Z", "payload": {"type": "item_completed", "item": {"type": "FileChange", "status": "completed", "changes": {
                "F:\\tools\\src\\context.rs": {"type": "update", "unified_diff": "@@ -512,2 +512,14 @@\n-a\n+b", "move_path": null},
                "F:\\tools\\new.rs": {"type": "add", "content": "x"},
                "F:\\tools\\old.rs": {"type": "delete", "content": "x"},
                "F:\\tools\\a.rs": {"type": "update", "unified_diff": "", "move_path": "F:\\tools\\b.rs"}
            }}}}),
            json!({"type": "event_msg", "timestamp": "2026-10-01T09:00:04Z", "payload": {"type": "item_completed", "item": {"type": "FileChange", "status": "failed", "stderr": "Failed to write file", "changes": {"F:\\tools\\nope.rs": {"type": "update"}}}}}),
            json!({"type": "response_item", "timestamp": "2026-10-01T09:00:05Z", "payload": {"type": "custom_tool_call", "name": "apply_patch", "call_id": "c1", "input": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-a\n+b\n*** Add File: docs/x.md\n+hi\n*** End Patch"}}),
            json!({"type": "response_item", "timestamp": "2026-10-01T09:00:06Z", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": "Success. Updated the following files:\nM src/lib.rs"}}),
            json!({"type": "response_item", "timestamp": "2026-10-01T09:00:07Z", "payload": {"type": "function_call", "name": "request_user_input_async", "call_id": "c2", "arguments": "{\"questions\":[{\"title\":\"Ship it now?\",\"options\":[\"yes\",\"no\"]}]}"}}),
        ]);
        let touched: Vec<_> = f
            .touched
            .iter()
            .map(|t| (t.path.to_string_lossy().replace('/', "\\"), t.kind, t.line))
            .collect();
        assert!(touched.contains(&(
            "F:\\tools\\src\\context.rs".into(),
            TouchKind::Edit,
            Some(512)
        )));
        assert!(touched.contains(&("F:\\tools\\new.rs".into(), TouchKind::Create, None)));
        assert!(touched.contains(&("F:\\tools\\old.rs".into(), TouchKind::Delete, None)));
        assert!(touched.contains(&("F:\\tools\\b.rs".into(), TouchKind::Move, None)));
        assert!(touched.contains(&("C:\\skills\\SKILL.md".into(), TouchKind::Read, None)));
        assert!(
            touched.contains(&("F:\\tools\\src\\lib.rs".into(), TouchKind::Edit, None)),
            "relative apply_patch paths join the session cwd: {touched:?}"
        );
        assert!(touched.contains(&("F:\\tools\\docs\\x.md".into(), TouchKind::Create, None)));
        assert!(
            !touched.iter().any(|t| t.0.contains("nope")),
            "failed changes are skipped"
        );
        assert_eq!(f.pending.as_ref().unwrap().reason, "Question: Ship it now?");
        assert_eq!(f.session_id.as_deref(), Some("019a-codex"));
        assert!(f.sent.is_empty());
    }

    #[test]
    fn codex_patch_apply_end_failure_and_turn_end() {
        let mut f = codex_facts(&[
            json!({"type": "session_meta", "payload": {"id": "x", "cwd": "/w"}}),
            json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "call_id": "c1", "input": "*** Update File: a.rs\n"}}),
            json!({"type": "event_msg", "payload": {"type": "patch_apply_end", "call_id": "c1", "success": false, "changes": {"/w/a.rs": {"type": "update"}}}}),
            json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": "ok"}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Which option do you prefer?"}]}}),
        ]);
        assert!(
            f.touched.is_empty(),
            "a failed patch_apply_end wins over the later output"
        );
        assert_eq!(f.asked.as_deref(), Some("Which option do you prefer?"));
        f.ingest_line(&json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell", "call_id": "c3", "arguments": "{\"command\":[\"cargo\",\"test\"]}"}}).to_string());
        assert_eq!(f.pending.as_ref().unwrap().reason, "Run: cargo test");
        f.ingest_line(
            &json!({"type": "event_msg", "payload": {"type": "task_complete"}}).to_string(),
        );
        assert!(f.pending.is_none());
    }

    #[test]
    fn reason_and_text_rules() {
        assert_eq!(
            reason_for_tool("Bash", &json!({"command": "npm publish\n--tag next"})),
            "Bash: npm publish"
        );
        assert_eq!(
            reason_for_tool("Write", &json!({"file_path": "/a/b/c.txt"})),
            "Write: c.txt"
        );
        assert_eq!(
            reason_for_tool(
                "AskUserQuestion",
                &json!({"questions": [{"question": "Pick one?"}]})
            ),
            "Question: Pick one?"
        );
        assert_eq!(reason_for_tool("TodoWrite", &json!({})), "TodoWrite");
        let long = reason_for_tool("Bash", &json!({"description": "x".repeat(200)}));
        assert_eq!(long.chars().count(), REASON_MAX);
        assert!(long.ends_with('…'));

        assert_eq!(
            asked_line("All done. Let me know if you want the tests too."),
            Some("Let me know if you want the tests too.".into())
        );
        assert_eq!(
            asked_line("Run `cargo test?` then \"why?\" — finished."),
            None,
            "quoted/code ? doesn't count"
        );
        assert_eq!(
            asked_line("Done.\n\n- **Option A**: fast\n- **Option B**: safe\n\nWhich do you want?"),
            Some("Which do you want?".into())
        );
        assert_eq!(
            asked_line("Implemented the feature and all tests pass."),
            None
        );

        assert_eq!(
            first_sentence("## Summary\nFixed it. More text.", 160),
            "Summary"
        );
        assert_eq!(
            first_sentence("Fixed v1.2 parsing. Also more.", 160),
            "Fixed v1.2 parsing."
        );

        let mut f = AgentFacts::new(Harness::Claude);
        assert_eq!(
            waiting_reason(Some(&f), Some("Do you want to proceed?"), true).as_deref(),
            Some("Do you want to proceed?")
        );
        f.asked = Some("Ship it?".into());
        assert_eq!(
            waiting_reason(Some(&f), None, false).as_deref(),
            Some("Ship it?")
        );
        f.pending = Some(Pending {
            tool: "Bash".into(),
            reason: "Bash: deploy".into(),
            at_ms: None,
        });
        assert_eq!(
            waiting_reason(Some(&f), Some("Proceed?"), true).as_deref(),
            Some("Bash: deploy")
        );
        assert_eq!(waiting_reason(None, None, true), None);
    }

    #[test]
    fn tail_reads_incrementally_bounds_the_first_read_and_resets() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        // > 4 MB of old lines, then a marker
        let old_line = format!("{{\"pad\":\"{}\"}}\n", "x".repeat(1000));
        let mut body = old_line.repeat((FIRST_READ_MAX as usize / old_line.len()) + 200);
        body.push_str("{\"marker\":1}\n");
        std::fs::write(&p, &body).unwrap();
        let mut t = Tail::new(&p);
        let first = t.read().unwrap();
        assert!(!first.reset);
        assert!(first.lines.len() < 4200, "bounded first read");
        assert!(
            first
                .lines
                .iter()
                .all(|l| l.starts_with('{') && l.ends_with('}')),
            "the cut-off line is dropped"
        );
        assert_eq!(first.lines.last().unwrap(), "{\"marker\":1}");
        assert_eq!(first.began, Some(body.len() as u64 - FIRST_READ_MAX), "where the first read began");
        assert_eq!(t.offset(), body.len() as u64);

        // a partial line waits for its newline
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        use std::io::Write;
        f.write_all(b"{\"a\":").unwrap();
        assert!(t.read().unwrap().lines.is_empty());
        f.write_all(b"1}\r\n{\"b\":2}\n").unwrap();
        assert_eq!(t.read().unwrap().lines, ["{\"a\":1}", "{\"b\":2}"]);
        assert!(t.read().unwrap().lines.is_empty());
        drop(f);

        // shrink → reset and re-read from the start
        std::fs::write(&p, "{\"new\":1}\n").unwrap();
        let r = t.read().unwrap();
        assert!(r.reset);
        assert_eq!(r.lines, ["{\"new\":1}"]);
        assert_eq!(r.began, Some(0), "a new file is read from its start");
    }

    #[test]
    fn binder_follows_claude_session_files_and_falls_back() {
        let sb = sandbox();
        let cfg = sb.home().join(".claude");
        let cwd = PathBuf::from(if cfg!(windows) { "F:\\proj" } else { "/proj" });
        let id1 = "11111111-1111-4111-8111-111111111111";
        let id2 = "22222222-2222-4222-8222-222222222222";
        let slug = claude_project_slug(&cwd);
        let proj = cfg.join("projects").join(&slug);
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(cfg.join("sessions")).unwrap();
        std::fs::write(
            cfg.join("sessions").join("4242.json"),
            json!({"pid": 4242, "sessionId": id1, "cwd": cwd, "status": "busy", "startedAt": 1})
                .to_string(),
        )
        .unwrap();
        let spec = BindSpec {
            harness: Harness::Claude,
            profile_id: None,
            config_dir: Some(cfg.clone()),
            pid: Some(4242),
            cwd: cwd.clone(),
            started: SystemTime::now(),
            resume_id: None,
            fork_source: None,
        };
        let mut b = Binder::new(spec);
        let t0 = Instant::now();
        assert!(!b.poll(t0), "no transcript yet");
        assert_eq!(b.session_id(), Some(id1));
        assert_eq!(b.claude_busy(), Some(true), "Claude's own status");
        std::fs::write(proj.join(format!("{id1}.jsonl")), "{}\n").unwrap();
        let mut branch = Binder::new(BindSpec {
            fork_source: Some(id1.into()),
            ..b.spec().clone()
        });
        assert!(!branch.poll(t0), "a fork must never follow its source");
        assert!(branch.session_id().is_none());
        assert!(!b.poll(t0 + Duration::from_secs(1)), "rate limited");
        assert!(b.poll(t0 + CLAUDE_EVERY));
        assert!(b.path().unwrap().ends_with(format!("{id1}.jsonl")));
        assert!(!b.poll(t0 + CLAUDE_EVERY * 2), "unchanged");
        // /clear → a new session id for the same pid
        std::fs::write(
            cfg.join("sessions").join("4242.json"),
            json!({"pid": 4242, "sessionId": id2, "cwd": cwd}).to_string(),
        )
        .unwrap();
        assert!(b.poll(t0 + CLAUDE_EVERY * 3));
        assert!(b.path().is_none(), "the old transcript is gone before the new session writes anything");
        assert_eq!(b.session_id(), Some(id2));
        assert!(!b.poll(t0 + CLAUDE_EVERY * 4), "the empty conversation stays empty");
        std::fs::write(proj.join(format!("{id2}.jsonl")), "{}\n").unwrap();
        assert!(b.poll(t0 + CLAUDE_EVERY * 5));
        assert!(branch.poll(t0 + CLAUDE_EVERY * 5));
        assert_eq!(branch.session_id(), Some(id2));
        assert!(b.path().unwrap().ends_with(format!("{id2}.jsonl")));
        assert_eq!(b.session_id(), Some(id2));

        // A shim pid: falls back to a session file for the cwd started with the pane.
        let started = SystemTime::now();
        let ms = crate::util::system_time_ms(started) as i64;
        std::fs::write(
            cfg.join("sessions").join("777.json"),
            json!({"pid": 777, "sessionId": id1, "cwd": cwd, "startedAt": ms}).to_string(),
        )
        .unwrap();
        let mut b2 = Binder::new(BindSpec {
            pid: Some(1),
            started,
            ..b.spec().clone()
        });
        assert!(b2.poll(Instant::now()));
        assert!(b2.path().unwrap().ends_with(format!("{id1}.jsonl")));
        assert_eq!(b2.claude_busy(), None, "status follows the matched file's pid, which has none");
        std::fs::write(
            cfg.join("sessions").join("777.json"),
            json!({"pid": 777, "sessionId": id1, "cwd": cwd, "startedAt": ms, "status": "idle"}).to_string(),
        )
        .unwrap();
        assert_eq!(b2.claude_busy(), Some(false), "read live, not cached");

        // Pi panes are never bound.
        let mut b3 = Binder::new(BindSpec {
            harness: Harness::Pi,
            ..b.spec().clone()
        });
        assert!(!b3.poll(Instant::now()));
        assert!(b3.path().is_none());
    }

    #[test]
    fn a_new_claude_pane_never_shows_another_sessions_conversation() {
        let sb = sandbox();
        let cfg = sb.home().join(".claude");
        let cwd = PathBuf::from(if cfg!(windows) { "F:\\proj" } else { "/proj" });
        let busy = "33333333-3333-4333-8333-333333333333";
        let quiet = "44444444-4444-4444-8444-444444444444";
        let ours = "55555555-5555-4555-8555-555555555555";
        let sessions = cfg.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let write = |id: &str| {
            let user = json!({"type": "user", "cwd": cwd, "sessionId": id, "message": {"content": "on it"}});
            crate::sessions::tests::write_claude_session(&cfg, &claude_project_slug(&cwd), id, &[user]);
        };
        // another Claude in the same folder, mid-turn
        write(busy);
        std::fs::write(
            sessions.join("9001.json"),
            json!({"pid": 9001, "sessionId": busy, "cwd": cwd, "status": "busy", "startedAt": 1}).to_string(),
        )
        .unwrap();
        // this pane's Claude hasn't written its session file yet
        let mut b = Binder::new(BindSpec {
            harness: Harness::Claude,
            profile_id: None,
            config_dir: Some(cfg.clone()),
            pid: Some(4343),
            cwd: cwd.clone(),
            started: SystemTime::now(),
            resume_id: None,
            fork_source: None,
        });
        let t0 = Instant::now();
        assert!(!b.poll(t0), "the busy session's transcript is that session's");
        assert!(b.path().is_none());

        // A transcript no running Claude names is a guess, dropped once Claude names its own session.
        write(quiet);
        assert!(b.poll(t0 + CLAUDE_EVERY));
        assert!(b.path().unwrap().ends_with(format!("{quiet}.jsonl")));
        std::fs::write(
            sessions.join("4343.json"),
            json!({"pid": 4343, "sessionId": ours, "cwd": cwd, "status": "idle"}).to_string(),
        )
        .unwrap();
        assert!(b.poll(t0 + CLAUDE_EVERY * 2), "the guess is dropped");
        assert!(b.path().is_none());
        assert_eq!(b.session_id(), Some(ours));
        assert!(!b.poll(t0 + CLAUDE_EVERY * 3), "nothing written yet");
        write(ours);
        assert!(b.poll(t0 + CLAUDE_EVERY * 4));
        assert!(b.path().unwrap().ends_with(format!("{ours}.jsonl")));
    }

    #[test]
    fn a_new_codex_pane_passes_over_rollouts_begun_before_it() {
        let sb = sandbox();
        let day = sb.home().join(".codex").join("sessions").join("2026").join("10").join("02");
        std::fs::create_dir_all(&day).unwrap();
        let cwd = PathBuf::from(if cfg!(windows) { "F:\\tools" } else { "/tools" });
        let busy = "019a0000-0000-7000-8000-000000000002";
        let lines = [
            json!({"type": "session_meta", "payload": {"id": busy, "cwd": cwd, "originator": "codex-tui"}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "busy codex"}]}}),
            json!({"type": "pad", "x": "y".repeat(600)}),
        ];
        let path = day.join(format!("rollout-2026-10-02T09-00-00-{busy}.jsonl"));
        std::fs::write(&path, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        if std::fs::metadata(&path).and_then(|m| m.created()).is_err() {
            return; // no creation times here
        }
        // the pane opens after that rollout began, while the other Codex keeps writing it
        let started = SystemTime::now() + Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(started + Duration::from_secs(5))
            .unwrap();
        let mut b = Binder::new(BindSpec {
            harness: Harness::Codex,
            profile_id: None,
            config_dir: None,
            pid: None,
            cwd: cwd.clone(),
            started,
            resume_id: None,
            fork_source: None,
        });
        assert!(!b.poll(Instant::now()));
        assert!(b.path().is_none());
        // resuming it: found by its id
        let mut r = Binder::new(BindSpec {
            resume_id: Some(busy.into()),
            ..b.spec().clone()
        });
        assert!(r.poll(Instant::now()));
        assert_eq!(r.session_id(), Some(busy));
    }

    #[test]
    fn a_codex_pane_binds_the_rollout_its_own_process_has_open() {
        let sb = sandbox();
        let day = sb.home().join(".codex").join("sessions").join("2026").join("10").join("02");
        std::fs::create_dir_all(&day).unwrap();
        let cwd = PathBuf::from(if cfg!(windows) { "F:\\tools" } else { "/tools" });
        let rollout = |id: &str, text: &str| {
            let lines = [
                json!({"type": "session_meta", "payload": {"id": id, "cwd": cwd, "originator": "codex-tui"}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}}),
                json!({"type": "pad", "x": "y".repeat(600)}),
            ];
            let path = day.join(format!("rollout-2026-10-02T09-00-00-{id}.jsonl"));
            std::fs::write(&path, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
            path
        };
        let started = SystemTime::now() - Duration::from_secs(60);
        let (mine, theirs) = ("019a0000-0000-7000-8000-00000000000a", "019a0000-0000-7000-8000-00000000000b");
        let own = rollout(mine, "this pane's codex");
        let other = rollout(theirs, "a sibling codex in the same folder");
        // the sibling's is the newer and busier one; this pane's was begun before it (a pane brought back after bro
        // restarted), and Windows keeps that time while it's written
        std::fs::File::options().write(true).open(&own).unwrap().set_modified(started - Duration::from_secs(3600)).unwrap();
        std::fs::File::options().write(true).open(&other).unwrap().set_modified(started + Duration::from_secs(50)).unwrap();
        // this process stands in for the pane's Codex: it keeps its rollout open
        let _writing = std::fs::File::options().append(true).open(&own).unwrap();
        if crate::sessions::holders::tree(std::process::id()).is_none() || crate::sessions::holders::held_by(&own).is_none() {
            return; // bro can't tell here
        }
        let spec = BindSpec { harness: Harness::Codex, profile_id: None, config_dir: None, pid: Some(std::process::id()), cwd: cwd.clone(), started, resume_id: None, fork_source: None };
        let mut b = Binder::new(spec.clone());
        assert!(b.poll(Instant::now()));
        assert_eq!(b.session_id(), Some(mine), "its own, not the newest in the folder");
        assert_eq!(b.path(), Some(own.as_path()));
        let mut fork = Binder::new(BindSpec { fork_source: Some(mine.into()), ..spec.clone() });
        let t0 = Instant::now();
        assert!(!fork.poll(t0), "opening the source during a fork does not make it the pane's rollout");
        let mut branch = std::fs::File::options().append(true).open(&other).unwrap();
        // Write past any cached negative holder check from the first poll.
        std::io::Write::write_all(&mut branch, b"{}\n").unwrap();
        assert!(fork.poll(t0 + CODEX_SEARCH_EVERY));
        assert_eq!(fork.path(), Some(other.as_path()));
        // without a pid, the folder's newest is the guess
        let mut guess = Binder::new(BindSpec { pid: None, ..spec.clone() });
        assert!(guess.poll(Instant::now()));
        assert_eq!(guess.session_id(), Some(theirs));
        // a pane whose processes hold none of them binds nothing yet
        let mut none = Binder::new(BindSpec { pid: Some(u32::MAX - 1), ..spec });
        assert!(!none.poll(Instant::now()));
        assert!(none.path().is_none());
    }

    fn test_rollout(dir: &Path, cwd: &Path, i: usize) -> PathBuf {
        let day = dir.join("sessions/2026/10/02");
        std::fs::create_dir_all(&day).unwrap();
        let id = format!("019a0000-0000-7000-8000-{i:012}");
        let path = day.join(format!("rollout-2026-10-02T09-00-00-{id}.jsonl"));
        let meta = json!({"type": "session_meta", "payload": {"id": id, "cwd": cwd, "originator": "codex-tui"}});
        let prompt = json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "test task"}]}});
        std::fs::write(&path, format!("{meta}\n{prompt}\n{}\n", " ".repeat(1024))).unwrap();
        path
    }

    #[test]
    fn shared_poll_separates_logins_and_folders_and_refreshes_for_new_panes() {
        let sb = sandbox();
        let mut spec = BindSpec {
            harness: Harness::Codex, profile_id: None, config_dir: None, pid: Some(std::process::id()),
            cwd: sb.home().join("app"), started: SystemTime::now(), resume_id: None, fork_source: None,
        };
        let local = paths::codex_local_dir();
        let mine = test_rollout(&local, &spec.cwd, 1);
        let other = test_rollout(&paths::codex_profiles_dir().join("work"), &spec.cwd, 2);
        test_rollout(&local, &sb.home().join("other"), 3);
        let now = Instant::now();
        let Some((_, found)) = CodexPoll::for_pane(&spec, now) else { return };
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, mine);
        spec.profile_id = Some("codex:work".into());
        let (_, found) = CodexPoll::for_pane(&spec, now).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, other);
        spec.profile_id = None;
        test_rollout(&local, &spec.cwd, 4);
        assert_eq!(CodexPoll::for_pane(&spec, now).unwrap().1.len(), 1);
        assert_eq!(CodexPoll::for_pane(&spec, now + CODEX_SEARCH_EVERY).unwrap().1.len(), 2);
        test_rollout(&local, &spec.cwd, 5);
        spec.started = SystemTime::now() + Duration::from_millis(1);
        assert_eq!(CodexPoll::for_pane(&spec, now + CODEX_SEARCH_EVERY).unwrap().1.len(), 3);
    }

    /// cargo test --locked --release -p bro-core --lib many_session_binding -- --ignored --nocapture
    #[test]
    #[ignore = "release timing for recurring transcript lookups across a workspace"]
    fn many_session_binding() {
        let sb = sandbox();
        let local = paths::codex_local_dir();
        let mut open = Vec::new();
        let mut binders = Vec::new();
        let started = SystemTime::now();
        for i in 0..164 {
            let cwd = sb.home().join(format!("project-{i}"));
            let path = test_rollout(&local, &cwd, i);
            if i < 14 {
                open.push(std::fs::OpenOptions::new().append(true).open(&path).unwrap());
            }
        }
        for i in 0..47 {
            binders.push(Binder::new(BindSpec {
                harness: Harness::Codex, profile_id: None, config_dir: None, pid: Some(std::process::id()),
                cwd: sb.home().join(format!("project-{}", i % 14)), started, resume_id: None, fork_source: None,
            }));
        }
        let start = Instant::now();
        let mut samples = vec![];
        for round in 0..10 {
            let now = start + CODEX_BOUND_EVERY * round;
            let timer = Instant::now();
            for (i, binder) in binders.iter_mut().enumerate() {
                assert_eq!(binder.poll(now), round == 0);
                assert_eq!(binder.session_id().unwrap(), format!("019a0000-0000-7000-8000-{:012}", i % 14));
            }
            if round > 0 {
                samples.push(timer.elapsed());
            }
        }
        samples.sort_unstable();
        println!("47 Codex lookups, 164 transcripts, 14 projects: median {:?}, slowest {:?}", samples[4], samples[8]);
    }

    #[test]
    fn binder_finds_new_codex_rollouts_for_the_cwd() {
        let sb = sandbox();
        let day = sb
            .home()
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("10")
            .join("02");
        std::fs::create_dir_all(&day).unwrap();
        let cwd = PathBuf::from(if cfg!(windows) { "F:\\tools" } else { "/tools" });
        let id = "019a0000-0000-7000-8000-000000000001";
        let lines = [
            json!({"type": "session_meta", "payload": {"id": id, "cwd": cwd, "originator": "codex-tui"}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hello codex"}]}}),
            json!({"type": "pad", "x": "y".repeat(600)}),
        ];
        let mut b = Binder::new(BindSpec {
            harness: Harness::Codex,
            profile_id: None,
            config_dir: None,
            pid: None,
            cwd: cwd.clone(),
            started: SystemTime::now(),
            resume_id: None,
            fork_source: None,
        });
        let t0 = Instant::now();
        assert!(!b.poll(t0));
        std::fs::write(
            day.join(format!("rollout-2026-10-02T09-00-00-{id}.jsonl")),
            lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
        )
        .unwrap();
        assert!(b.poll(t0 + CODEX_SEARCH_EVERY));
        assert_eq!(b.session_id(), Some(id));
    }

    fn iso(ms: i64) -> String {
        chrono::DateTime::from_timestamp_millis(ms).unwrap().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    /// How Codex links a file in its replies: a drive behind a slash on Windows.
    fn codex_link(p: &Path) -> String {
        let s = p.to_string_lossy().replace('\\', "/");
        if cfg!(windows) { format!("/{s}") } else { s }
    }

    #[test]
    fn codex_media_it_links_views_generates_and_makes_is_picked_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for f in ["compare.png", "ref.png", "face.png", "gen.png", "chart.png", "old.jpg", "clip.mp4"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        let now = crate::util::now_ms();
        let cwd_url = format!("file:///{}", root.to_string_lossy().replace('\\', "/").trim_start_matches('/'));
        let f = codex_facts(&[
            json!({"type": "session_meta", "timestamp": iso(now - 9000), "payload": {"id": "019a", "cwd": root}}),
            // looked at, as `file:///` URLs
            json!({"type": "event_msg", "timestamp": iso(now - 8000), "payload": {"type": "item_completed", "item": {"type": "ImageView", "path": format!("file:///{}", codex_link(&root.join("ref.png")).trim_start_matches('/'))}}}),
            // an older Codex's view_image
            json!({"type": "response_item", "timestamp": iso(now - 7900), "payload": {"type": "function_call", "name": "view_image", "call_id": "v1", "arguments": json!({"path": root.join("face.png")}).to_string()}}),
            json!({"type": "response_item", "timestamp": iso(now - 7800), "payload": {"type": "function_call_output", "call_id": "v1", "output": "attached image"}}),
            // made with image generation, from two pictures
            json!({"type": "event_msg", "timestamp": iso(now - 7000), "payload": {"type": "item_completed", "started_at_ms": now - 7500, "item": {"type": "Extension", "kind": "image_gen.generation", "status": "completed", "savedPath": root.join("gen.png"), "inputImages": [{"path": root.join("ref.png")}]}}}),
            // a command that wrote a chart, and one that only listed an older file
            json!({"type": "event_msg", "timestamp": iso(now - 5000), "payload": {"type": "item_completed", "started_at_ms": now - 6000, "item": {"type": "CommandExecution", "status": "completed", "exit_code": 0, "cwd": cwd_url, "command": ["pwsh", "-Command", "python plot.py --out chart.png"], "aggregated_output": "Saved chart.png\r\n"}}}),
            json!({"type": "event_msg", "timestamp": iso(now + 60_000), "payload": {"type": "item_completed", "started_at_ms": now + 60_000, "item": {"type": "CommandExecution", "status": "completed", "exit_code": 0, "cwd": cwd_url, "command": ["pwsh", "-Command", "Get-ChildItem"], "aggregated_output": "old.jpg\r\n"}}}),
            // a reply that links what it made, and something that isn't there
            json!({"type": "response_item", "timestamp": iso(now - 1000), "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": format!("[Before and after]({}) · [Gone]({}) · `clip.mp4`", codex_link(&root.join("compare.png")), codex_link(&root.join("gone.png")))}]}}),
        ]);
        let sent: Vec<_> = f.sent.iter().map(|s| (s.path.file_name().unwrap().to_string_lossy().to_string(), s.caption.clone(), s.is_image)).collect();
        assert_eq!(
            sent,
            vec![
                ("compare.png".into(), Some("Before and after".into()), true),
                ("clip.mp4".into(), None, false),
                ("gen.png".into(), None, true),
            ],
            "replies' links and generated pictures are sent; missing files aren't"
        );
        let touched: Vec<_> = f.touched.iter().map(|t| (t.path.file_name().unwrap().to_string_lossy().to_string(), t.kind)).collect();
        assert!(touched.contains(&("chart.png".into(), TouchKind::Create)), "{touched:?}");
        assert!(touched.contains(&("ref.png".into(), TouchKind::Read)), "{touched:?}");
        assert!(touched.contains(&("face.png".into(), TouchKind::Read)), "{touched:?}");
        assert!(!touched.iter().any(|t| t.0 == "old.jpg"), "a file older than the command that listed it wasn't made: {touched:?}");
        // every path is a plain one, wherever it came from
        for p in f.sent.iter().map(|s| &s.path).chain(f.touched.iter().map(|t| &t.path)) {
            assert!(p.is_file(), "{p:?}");
        }
    }

    #[test]
    fn claude_media_a_script_or_mcp_tool_makes_and_a_reply_names_is_picked_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("out.mp4"), b"x").unwrap();
        std::fs::write(root.join("cover.webp"), b"x").unwrap();
        let now = crate::util::now_ms();
        let cwd = root.to_string_lossy().to_string();
        let say = |ts: i64, content: Value| json!({"type": "assistant", "timestamp": iso(ts), "sessionId": "s1", "cwd": cwd, "message": {"id": format!("m{ts}"), "role": "assistant", "content": content}});
        let res = |ts: i64, id: &str, content: Value, tool: Value| json!({"type": "user", "timestamp": iso(ts), "cwd": cwd, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": content}]}, "toolUseResult": tool});
        let f = claude_facts(&[
            say(now - 5000, json!([{"type": "tool_use", "id": "b1", "name": "Bash", "input": {"command": "ffmpeg -i in.mov out.mp4"}}])),
            res(now - 4000, "b1", json!("done"), json!({"stdout": "", "stderr": ""})),
            say(now - 3000, json!([{"type": "tool_use", "id": "j1", "name": "mcp__justimagine__generate_image", "input": {"prompt": "a cover"}}])),
            res(now - 2000, "j1", json!([{"type": "text", "text": format!("{{\"saved\":{}}}", json!(root.join("cover.webp")))}, {"type": "image", "source": {"data": "iVBORw0KGgo"}}]), Value::Null),
            say(now - 1000, json!([{"type": "text", "text": "The cut is in `out.mp4`."}])),
        ]);
        let touched: Vec<_> = f.touched.iter().map(|t| (t.path.file_name().unwrap().to_string_lossy().to_string(), t.kind)).collect();
        assert!(touched.contains(&("out.mp4".into(), TouchKind::Create)), "{touched:?}");
        assert!(touched.contains(&("cover.webp".into(), TouchKind::Create)), "{touched:?}");
        assert_eq!(f.sent.first().map(|s| s.path.clone()), Some(root.join("out.mp4")), "a reply naming it by a relative path sends it");
    }

    #[test]
    fn a_reply_naming_what_send_user_file_sent_keeps_its_caption() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("chart.png");
        std::fs::write(&p, b"x").unwrap();
        let mut f = AgentFacts::new(Harness::Claude);
        f.send(SentFile { path: p.clone(), caption: Some("The chart".into()), at_ms: Some(1), size: Some(9), is_image: true, mime_type: Some("image/png".into()) });
        f.assistant_text(&format!("Sent {}", p.display()), Some(2));
        assert_eq!(f.sent.len(), 1);
        assert_eq!((f.sent[0].caption.as_deref(), f.sent[0].size, f.sent[0].at_ms), (Some("The chart"), Some(9), Some(2)));
    }

    #[test]
    fn media_from_before_a_long_transcripts_last_lines_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for f in ["gen.png", "seen.png", "late.png"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        let now = crate::util::now_ms();
        let pad = json!({"type": "event_msg", "timestamp": iso(now - 5000), "payload": {"type": "token_count", "info": "x".repeat(1 << 20)}}).to_string();
        let mut lines = vec![
            json!({"type": "session_meta", "timestamp": iso(now - 9000), "payload": {"id": "019a", "cwd": root}}).to_string(),
            json!({"type": "event_msg", "timestamp": iso(now - 8000), "payload": {"type": "item_completed", "item": {"type": "ImageView", "path": root.join("seen.png")}}}).to_string(),
            json!({"type": "event_msg", "timestamp": iso(now - 7000), "payload": {"type": "item_completed", "item": {"type": "Extension", "kind": "image_gen.generation", "status": "completed", "savedPath": root.join("gen.png"), "result": "iVBOR".repeat(200_000)}}}).to_string(),
        ];
        lines.extend(std::iter::repeat_n(pad, 6));
        lines.push(json!({"type": "response_item", "timestamp": iso(now - 1000), "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": format!("[Late]({})", codex_link(&root.join("late.png")))}]}}).to_string());
        let path = root.join("rollout-x.jsonl");
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();

        let mut tail = Tail::new(&path);
        let read = tail.read().unwrap();
        let began = read.began.filter(|b| *b > 0).expect("only the last lines were read");
        let mut f = AgentFacts::new(Harness::Codex);
        f.ingest(&read.lines);
        let names = |f: &AgentFacts| f.sent.iter().map(|s| s.path.file_name().unwrap().to_string_lossy().to_string()).collect::<Vec<_>>();
        assert_eq!(names(&f), ["late.png"]);
        assert!(f.media_history(&path, began).unwrap());
        assert_eq!(names(&f), ["late.png", "gen.png"], "the older ones go below");
        assert!(f.touched.iter().any(|t| t.path.ends_with("seen.png") && t.kind == TouchKind::Read));
        assert!(!f.media_history(&path, began).unwrap(), "reading back again adds nothing");
    }

    #[test]
    fn media_mentions_and_doubled_separators() {
        assert!(mentions_media("saved to out/Chart.PNG."));
        assert!(mentions_media("x.pdf"));
        assert!(!mentions_media("src/main.rs and v1.2.3"));
        assert!(!mentions_media("a.pngx"));
        if cfg!(windows) {
            assert_eq!(single_separators(Path::new(r"F:\\x\\\\y.png")), PathBuf::from(r"F:\x\y.png"));
            assert_eq!(single_separators(Path::new(r"\\server\share\a.png")), PathBuf::from(r"\\server\share\a.png"));
        }
        let long = format!("{}{}", "a".repeat(400_000), " out.png");
        assert!(ends_of(&long, MADE_SCAN_MAX).ends_with("out.png"));
    }

    /// The media bro finds in real transcripts: `BRO_MEDIA_TRANSCRIPTS` (paths, `;`-separated), else the newest
    /// ten of each agent's. Prints what each one sent, made and looked at.
    /// `cargo test -p bro-core live_real_media -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_real_media() {
        let mut all: Vec<(Harness, PathBuf, SystemTime)> = Vec::new();
        match std::env::var("BRO_MEDIA_TRANSCRIPTS") {
            Ok(list) => all.extend(list.split(';').filter(|s| !s.is_empty()).map(|p| {
                let h = if p.contains("rollout-") { Harness::Codex } else { Harness::Claude };
                (h, PathBuf::from(p), SystemTime::now())
            })),
            Err(_) => {
                let mut found = vec![];
                transcripts_newest_first(&crate::util::home_dir(), &mut found);
                for h in [Harness::Claude, Harness::Codex] {
                    all.extend(found.iter().filter(|f| f.0 == h).take(10).cloned());
                }
            }
        }
        for (h, p, _) in &all {
            let started = Instant::now();
            let r = Tail::new(p).read().expect("read");
            let mut f = AgentFacts::new(*h);
            f.ingest(&r.lines);
            let read_ms = started.elapsed().as_millis();
            if let Some(began) = r.began.filter(|b| *b > 0) {
                f.media_history(p, began).expect("media history");
            }
            println!("{} {} (last lines {read_ms} ms, all {} ms)", h.label(), p.display(), started.elapsed().as_millis());
            for s in &f.sent {
                println!("  sent   {} {}", s.path.display(), s.caption.as_deref().unwrap_or(""));
            }
            for t in f.touched.iter().filter(|t| media_mime(&t.path).is_some()) {
                println!("  {:6} {}", t.kind.as_str(), t.path.display());
            }
        }
    }

    /// Read-only sanity pass over the real local transcripts: parsing never panics and
    /// yields plausible counts. Prints counts only.
    /// `cargo test -p bro-core live_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_real_transcripts_sanity() {
        let home = crate::util::home_dir();
        let mut totals: HashMap<String, [usize; 7]> = HashMap::new();
        let mut all: Vec<(Harness, PathBuf, SystemTime)> = Vec::new();
        transcripts_newest_first(&home, &mut all);
        for h in [Harness::Claude, Harness::Codex] {
            for (_, p, _) in all.iter().filter(|f| f.0 == h).take(25) {
                let mut t = Tail::new(p);
                let started = Instant::now();
                let r = t.read().expect("read");
                let mut f = AgentFacts::new(h);
                f.ingest(&r.lines);
                assert!(started.elapsed() < Duration::from_secs(5));
                let e = totals.entry(h.label().to_string()).or_default();
                let counts = [
                    1,
                    f.sent.len(),
                    f.touched.len(),
                    usize::from(f.pending.is_some()),
                    usize::from(f.asked.is_some()),
                    usize::from(f.away_summary.is_some()),
                    usize::from(f.last_assistant.is_some()),
                ];
                for (total, n) in e.iter_mut().zip(counts) {
                    *total += n;
                }
            }
        }
        for (h, [n, sent, touched, pending, asked, away, last]) in &totals {
            println!(
                "{h}: files={n} sent={sent} touched={touched} pending={pending} asked={asked} away_summary={away} last_assistant={last}"
            );
        }
        // Transcripts that contain the rarer records.
        let (mut files, mut sent, mut images, mut away) = (0, 0, 0, 0);
        for (_, p, _) in all.iter().filter(|f| f.0 == Harness::Claude).take(600) {
            let r = Tail::new(p).read().expect("read");
            if !r
                .lines
                .iter()
                .any(|l| l.contains("\"SendUserFile\"") || l.contains("away_summary"))
            {
                continue;
            }
            let mut f = AgentFacts::new(Harness::Claude);
            f.ingest(&r.lines);
            files += 1;
            sent += f.sent.len();
            images += f.sent.iter().filter(|s| s.is_image).count();
            away += usize::from(f.away_summary.is_some());
        }
        println!(
            "claude with SendUserFile/away_summary: files={files} sent={sent} images={images} away_summary={away}"
        );
    }

    fn transcripts_newest_first(home: &Path, out: &mut Vec<(Harness, PathBuf, SystemTime)>) {
        let roots = [
            (
                Harness::Claude,
                home.join(".claude").join("projects"),
                1usize,
            ),
            (Harness::Codex, home.join(".codex").join("sessions"), 4),
            (Harness::Codex, home.join(".bro").join("codex-profiles"), 6),
        ];
        for (h, root, depth) in roots {
            let mut stack = vec![(root, 0usize)];
            while let Some((d, n)) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&d) else {
                    continue;
                };
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() && n < depth {
                        stack.push((p, n + 1));
                    } else if p.extension().is_some_and(|x| x == "jsonl") {
                        let m = e
                            .metadata()
                            .ok()
                            .and_then(|m| m.modified().ok())
                            .unwrap_or(SystemTime::UNIX_EPOCH);
                        out.push((h, p, m));
                    }
                }
            }
        }
        out.sort_by_key(|f| std::cmp::Reverse(f.2));
    }
}
