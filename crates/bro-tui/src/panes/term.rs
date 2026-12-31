//! A real terminal in a pane: an agent CLI or shell on a pseudo-terminal (ConPTY / Unix pty), parsed by vt100
//! and drawn cell by cell. Ported from z4-oriel with: lazy spawn at the real pane size, the DSR reply written
//! without holding the parser lock, output teed to the bridge, OSC titles, and session metadata for the sidebar.
//!
//! The pseudo-terminal is bro's own ([`Live::Local`]) or held by bro's session server ([`Live::Remote`], see
//! [`bro_host`]): the same bytes arrive either way and are parsed and drawn here, so the terminal UI and the
//! desktop app treat both alike. A hosted session keeps running when bro closes ([`Term::detach`]); the next bro
//! picks it up again with [`Term::reattach`].

#[cfg(all(test, windows))]
#[path = "process_tests.rs"]
mod process_tests;
#[cfg(test)]
#[path = "host_tests.rs"]
pub(crate) mod host_tests;
#[path = "term/input.rs"]
mod input;
pub(crate) use input::{Delivery, DeliveryState};
mod screen;
use screen::Parser;

use super::keys::{encode_key, encode_mouse};
use crate::pane::{Activity, Cx, Pane, Waker};
use crate::services::Services;
use crate::theme::Theme;
use bro_core::Harness;
use bro_core::projects::ProjectKey;
use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Environment variables a parent Claude Code session sets that must not leak into child sessions.
pub const CLAUDE_SESSION_ENV: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
];

/// Who is running in this pane (for the sidebar, titles and the bridge).
#[derive(Clone, Debug)]
pub struct Meta {
    /// Session id shared with the bridge.
    pub sid: String,
    pub harness: Option<Harness>,
    pub profile: Option<String>,
    /// The login whose folder holds this session's transcript ("claude:work", "codex:local"); None for
    /// shells and pi/omp. Used to move a running session to another login.
    pub store: Option<String>,
    pub model: Option<String>,
    /// "claude · work · opus"
    pub label: String,
    /// A name for it: yours (sidebar `r`, prefix `,`) when `renamed`, else a starting title (a resumed
    /// session's first prompt) that the agent's own title replaces once it sets one.
    pub name: Option<String>,
    /// `name` is one you typed
    pub renamed: bool,
    pub cwd: PathBuf,
    pub project: ProjectKey,
    pub started: Instant,
    /// Proxy route to drop when it exits.
    pub route_id: Option<String>,
    /// Staged files to delete when it exits.
    pub cleanup: Vec<PathBuf>,
    /// bro's orchestrator: the one session that drives the others (gold, pinned atop the sidebar).
    pub orchestrator: bool,
}

/// How long a session that hasn't drawn anything yet shows it's on its way up (a fire catching, in both UIs).
pub const BOOTING: Duration = Duration::from_secs(25);

/// The root Orchestrator's key, also used for the Orchestrators grid.
pub const ORCHESTRATOR_KEY: &str = bro_core::orchestrator::GLOBAL_KEY;

/// The orchestrator's stand-in project (named "★ orchestrator", rooted where it runs).
pub fn orchestrator_project(cwd: &std::path::Path) -> ProjectKey {
    if bro_core::orchestrator::is_global(cwd) {
        ProjectKey { root: cwd.to_path_buf(), key: ORCHESTRATOR_KEY.into(), name: "Orchestrator".into() }
    } else {
        bro_core::projects::project_for(cwd)
    }
}

/// What to run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Spawn {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
}

/// vt100 callbacks: remember the program's window title, and answer what the program asks its terminal (see
/// [`bro_host::answer`]: for a session bro runs itself; the session server answers for one it holds).
#[derive(Default)]
pub struct Cb {
    pub title: Option<String>,
    pub answers: bro_host::answer::Answers,
}

impl vt100::Callbacks for Cb {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let t = String::from_utf8_lossy(title).trim().to_string();
        self.title = (!t.is_empty()).then_some(t);
    }

    fn unhandled_csi(&mut self, screen: &mut vt100::Screen, i1: Option<u8>, i2: Option<u8>, params: &[&[u16]], c: char) {
        self.answers.csi(screen, i1, i2, params, c);
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        self.answers.osc(params);
    }
}

/// Small metadata published by the parser worker, independent of its screen lock.
struct ProgramState {
    title: Option<String>,
    app_cursor: bool,
    bracketed_paste: bool,
    mouse_mode: vt100::MouseProtocolMode,
    mouse_encoding: vt100::MouseProtocolEncoding,
}

impl ProgramState {
    fn of(parser: &Parser) -> Self {
        let screen = parser.screen();
        ProgramState {
            title: parser.callbacks().title.clone(),
            app_cursor: screen.application_cursor(),
            bracketed_paste: screen.bracketed_paste(),
            mouse_mode: screen.mouse_protocol_mode(),
            mouse_encoding: screen.mouse_protocol_encoding(),
        }
    }
}

/// The running program's pseudo-terminal: bro's own, one the session server holds, or one on another computer.
enum Live {
    Local { tree: bro_core::proc_tree::ProcessTree, master: Box<dyn MasterPty + Send>, child: Box<dyn Child + Send + Sync> },
    Remote(bro_host::Remote),
    /// Only ever watched from here: dropping it, or anything else this pane does, leaves the session running there
    /// (see [`Term::end_there`]).
    Away(bro_bridge::link::Pty),
}

impl Live {
    fn pid(&self) -> Option<u32> {
        match self {
            Live::Local { child, .. } => child.process_id(),
            Live::Remote(r) => r.pid(),
            Live::Away(_) => None,
        }
    }

    fn resize(&self, rows: u16, cols: u16) {
        match self {
            Live::Local { master, .. } => {
                let _ = master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
            }
            Live::Remote(r) => r.resize(rows, cols),
            Live::Away(p) => p.resize(rows, cols),
        }
    }

    /// End the program and everything it started (a hosted session is also forgotten by the server).
    fn kill(&mut self) {
        match self {
            Live::Local { tree, child, .. } => {
                tree.terminate();
                let _ = child.kill();
            }
            Live::Remote(r) => r.close(),
            Live::Away(_) => {}
        }
    }

    fn exit_code(&mut self) -> Option<i32> {
        match self {
            Live::Local { child, .. } => child.try_wait().ok().flatten().map(|s| s.exit_code() as i32),
            Live::Remote(r) => r.exit_code(),
            // its computer says when it's over (the app then closes the pane)
            Live::Away(_) => None,
        }
    }

    /// The program exited: end what it left running (the server does this for a hosted one).
    fn end_tree(&mut self) {
        if let Live::Local { tree, .. } = self {
            tree.terminate();
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        // End descendants before closing ConPTY: inherited output handles can hold its close open.
        // A hosted session isn't ended here: the pane decides (closing it ends it, quitting bro leaves it running).
        if let Live::Local { tree, child, .. } = self {
            tree.terminate();
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// What the session server keeps beside a hosted session, so the next bro can show it again as it was: the
/// pane's metadata and launch. In the server's memory only (the environment can hold keys).
#[derive(Serialize, Deserialize)]
struct Saved {
    sid: String,
    harness: Option<Harness>,
    profile: Option<String>,
    store: Option<String>,
    model: Option<String>,
    label: String,
    name: Option<String>,
    renamed: bool,
    cwd: PathBuf,
    project: ProjectKey,
    /// unix ms
    started_ms: u64,
    route_id: Option<String>,
    /// the proxy route it talks through, added again when it comes back (the next bro's proxy starts without it)
    route: Option<bro_proxy::Route>,
    cleanup: Vec<PathBuf>,
    orchestrator: bool,
    spawn: Spawn,
    launch_spec: Option<bro_core::launch::LaunchSpec>,
    /// The agent's conversation (Claude / Codex), so it resumes exactly that one if it has to come back.
    #[serde(default)]
    agent_session: Option<String>,
}

/// The last terminal image, before selection, hover, boot animation and other overlays.
struct CachedFrame {
    cells: ratatui::buffer::Buffer,
    cursor: Option<(u16, u16)>,
    blank_start: bool,
    expires: Option<Instant>,
    key: Viewport,
}

#[derive(PartialEq)]
struct Viewport {
    screen: u64,
    files: u64,
    scroll: usize,
    base: (u16, u16),
    fg: Color,
    bg: Color,
    ansi: Option<[Color; 16]>,
    light: bool,
}

/// The terminal pane.
pub struct Term {
    pub meta: Meta,
    /// Original launch choices, reused when reloading with current profile settings.
    pub launch_spec: Option<bro_core::launch::LaunchSpec>,
    pub reloading: bool,
    spawn: Option<Spawn>,
    live: Option<Live>,
    /// The computer it runs on, when that isn't this one.
    far: Option<super::far::Far>,
    parser: Arc<Mutex<Parser>>,
    program_state: Arc<Mutex<ProgramState>>,
    /// Reused on quiet frames and while the output worker owns the parser.
    frame_cache: Option<CachedFrame>,
    writer: Arc<Mutex<Option<super::writer::Writer>>>,
    exited: Arc<AtomicBool>,
    /// Cancels background work tied to this pane, including an in-progress recap.
    closed: Arc<AtomicBool>,
    /// Preserve the process status independently of whether the PTY output pipe has closed.
    exit_status: Option<i32>,
    /// rows, cols
    size: (u16, u16),
    /// What the pty would be without the remote minimum: the tile it was last drawn in, or
    /// what a remote client asked for while it was hidden. (rows, cols)
    base: (u16, u16),
    /// When a remote client last watched (the minimum outlives it by a grace period).
    hold: super::remote_min::RemoteHold,
    /// what the last remote viewer to say so can show (rows, cols)
    viewer: Option<(u16, u16)>,
    /// Screen row shown on the tile's top row. Above 0 while the remote minimum makes the pty
    /// taller than the tile: the tile then shows the bottom rows (pinned bottom-left).
    view_top: u16,
    /// Tests: remote viewers instead of asking the bridge.
    #[cfg(test)]
    pub test_viewers: Option<usize>,
    /// Tests: added to the clock (grace periods).
    #[cfg(test)]
    pub test_skew: Duration,
    /// Tests: a fixed pane sized by its tile like a live one.
    #[cfg(test)]
    pub test_sized: bool,
    /// lines scrolled back (0 = live)
    scroll: usize,
    /// ms since `born` of the last output (set by the reader thread)
    last_output: Arc<AtomicU64>,
    born: Instant,
    status: Option<Activity>,
    agent: bool,
    last_scan: Instant,
    error: Option<String>,
    /// Demo panes: fixed activity, never spawned when `spawn` is None.
    pub demo_activity: Option<Activity>,
    /// Bytes `send` delivered (tests: fixed panes have no program to write to).
    #[cfg(test)]
    pub sent: Vec<u8>,
    svc: Services,
    title_sent: Option<String>,
    /// Targets for the last displayed cells, including the current scrollback viewport.
    links: super::links::Links,
    /// Which path-like words on screen are files (resolved off the UI thread).
    files: super::file_cache::FileCache,
    /// The agent's transcript, followed on a worker (Claude / Codex panes).
    insights: Option<super::insights::Insights>,
    /// What was launched (a `/recap` runs the same program with the same env).
    launch: Option<Spawn>,
    /// While a prompt is on screen: its question line ("Do you want to proceed?").
    prompt_title: Option<String>,
    /// Last complete prompt, kept only when a concurrent output read holds the screen.
    prompt_choice: Option<bro_core::terminal_prompt::Choice>,
    queued_questions: Option<bro_core::terminal_prompt::QueuedQuestions>,
    /// The clock on the question on screen, with Claude's question timer on.
    timer: Option<bro_bridge::QuestionTimer>,
    /// The same clock as the session's mod last told it (each second, while a question is on it): the only word of it
    /// when the question is taller than the pane.
    told_timer: Option<(bro_bridge::QuestionTimer, Instant)>,
    /// Keep the native editor visible while its opening keystroke is being rendered.
    opening_questions: Option<(bro_core::terminal_prompt::QueuedQuestions, Instant)>,
    /// The browser page this session's agent handed you (the bridge's pending list, kept by the app).
    pub(crate) browser_handoff: Option<bro_bridge::BrowserHandoff>,
    answered_choice: Option<bro_core::terminal_prompt::Choice>,
    /// A remote launch can accept its agent's folder question once during startup.
    trust_startup_folder: bool,
    /// The cursor was sent to Claude Code's accepting option; Enter waits until it is seen there.
    trust_cursor_moved: bool,
    /// A currently rendered provider limit; this outranks a busy footer or transcript.
    limit: Option<bro_core::sessions::limits::UsageLimit>,
    cleared_limit_error: Option<String>,
    /// Types `continue` for an agent that stopped on an API error.
    resume: super::auto_resume::AutoResume,
    /// Input from you so far (auto-resume backs off when this moves).
    typed: u64,
    /// When you last typed into it: the Claude mod's question timer stops while you answer.
    typed_at: Option<Instant>,
    /// Auto-resume typed its prompt: press enter at this time (a separate write, so it isn't read as a paste).
    enter_at: Option<Instant>,
    /// Composed input stays ordered through its final Enter, paced after each write receipt.
    input: input::Queue,
    /// When auto-approve last answered a prompt (one answer per prompt while the screen catches up).
    approved_at: Option<Instant>,
    /// A resume waiting its turn: shows a loader until the real session takes this pane.
    pub queued: Option<Queued>,
    /// The desktop app's copy of the screen (see [`super::mirror`]); None in the terminal UI.
    mirror: Option<Arc<dyn super::mirror::ScreenMirror>>,
    /// A session the server already runs, picked up at the first render (see [`Term::reattach`]).
    attach: Option<bro_host::SessionInfo>,
    /// Quitting bro left this hosted session running: dropping the pane doesn't end it.
    detached: bool,
    /// What the server was last told about this pane (see [`Saved`]), to send again only when it changes.
    saved_sig: Option<u64>,
    /// The proxy route a reattached session came back with.
    saved_route: Option<bro_proxy::Route>,
    /// The agent conversation a reattached session came back with (until its insights find it again).
    saved_agent: Option<String>,
    /// A hosted session's size, as the server last said (it follows whoever controls the session).
    remote_size: Arc<Mutex<Option<(u16, u16)>>>,
    /// The size this pane last asked the server for.
    wanted: (u16, u16),
    /// A drawn pane (the demo): the screen as a function of its size, redrawn whenever its tile changes.
    scene: Option<Scene>,
}

/// What a [`Term::scene`] draws, and the size it last drew at.
struct Scene {
    draw: Arc<dyn Fn(u16, u16) -> String + Send + Sync>,
    drawn: Option<(u16, u16)>,
}

/// Where a queued resume stands (the app keeps it current).
#[derive(Clone, Copy, Debug)]
pub struct Queued {
    pub since: Instant,
    /// sessions that start before this one
    pub ahead: usize,
    /// its launch is building now
    pub starting: bool,
}


impl Term {
    #[cfg(test)]
    pub(crate) fn set_test_writer(&mut self, writer: Box<dyn Write + Send>) {
        *self.writer.lock() = Some(super::writer::Writer::direct(writer));
    }
    /// A session that spawns lazily at its first render (when the real size is known).
    pub fn new(meta: Meta, spawn: Spawn, svc: Services) -> Term {
        let agent = meta.harness.is_some();
        let files = super::file_cache::FileCache::new(bro_bridge::file_preview::ResolveRoots { cwd: meta.cwd.clone(), project: Some(meta.project.root.clone()) });
        // the desktop app scrolls its own mirror: vt100 then only needs the visible screen
        let mirror = super::mirror::create();
        let scrollback = if mirror.is_some() { 0 } else { 10_000 };
        let parser = Parser::new(scrollback);
        let program_state = ProgramState::of(&parser);
        Term {
            meta,
            launch_spec: None,
            reloading: false,
            spawn: Some(spawn),
            live: None,
            far: None,
            parser: Arc::new(Mutex::new(parser)),
            program_state: Arc::new(Mutex::new(program_state)),
            frame_cache: None,
            writer: Arc::new(Mutex::new(None)),
            exited: Arc::new(AtomicBool::new(false)),
            closed: Arc::new(AtomicBool::new(false)),
            exit_status: None,
            size: (24, 80),
            base: (24, 80),
            hold: Default::default(),
            viewer: None,
            view_top: 0,
            #[cfg(test)]
            test_viewers: None,
            #[cfg(test)]
            test_skew: Duration::ZERO,
            #[cfg(test)]
            test_sized: false,
            scroll: 0,
            last_output: Arc::new(AtomicU64::new(0)),
            born: Instant::now(),
            status: agent.then_some(Activity::Idle),
            agent,
            last_scan: Instant::now(),
            error: None,
            demo_activity: None,
            #[cfg(test)]
            sent: Vec::new(),
            svc,
            title_sent: None,
            links: Default::default(),
            files,
            insights: None,
            launch: None,
            prompt_title: None,
            prompt_choice: None,
            queued_questions: None,
            timer: None,
            told_timer: None,
            opening_questions: None,
            browser_handoff: None,
            answered_choice: None,
            trust_startup_folder: false,
            trust_cursor_moved: false,
            limit: None,
            cleared_limit_error: None,
            resume: Default::default(),
            typed: 0,
            typed_at: None,
            enter_at: None,
            input: Default::default(),
            approved_at: None,
            queued: None,
            mirror,
            attach: None,
            detached: false,
            saved_sig: None,
            saved_route: None,
            saved_agent: None,
            remote_size: Arc::new(Mutex::new(None)),
            wanted: (0, 0),
            scene: None,
        }
    }

    /// A pane that runs nothing and draws `draw(cols, rows)` (ANSI) as its screen, again at every size its tile takes,
    /// so it reads cleanly at any layout (no shell, no prompts, nothing to reflow).
    pub fn scene(meta: Meta, draw: impl Fn(u16, u16) -> String + Send + Sync + 'static, svc: Services) -> Term {
        let mut t = Term::new(meta, Spawn::default(), svc);
        t.spawn = None;
        t.scene = Some(Scene { draw: Arc::new(draw), drawn: None });
        t
    }

    /// Draw the scene at this size, replacing what the screen showed.
    fn draw_scene(&mut self, rows: u16, cols: u16) {
        let Some(scene) = self.scene.as_mut() else { return };
        if scene.drawn == Some((rows, cols)) {
            return;
        }
        scene.drawn = Some((rows, cols));
        let bytes = format!("\x1b[2J\x1b[3J\x1b[H{}", (scene.draw)(cols, rows));
        self.size = (rows, cols);
        self.base = (rows, cols);
        {
            let mut parser = self.parser.lock();
            parser.set_size(rows, cols);
            parser.process(bytes.as_bytes());
            *self.program_state.lock() = ProgramState::of(&parser);
        }
        if let Some(m) = &self.mirror {
            m.resize(rows, cols);
            m.feed(bytes.as_bytes());
        }
    }

    /// A session on another computer, picked up when it's first drawn (or warmed up behind the one on screen).
    pub fn far(on: Arc<super::far::Computer>, said: bro_bridge::link::Session, project: ProjectKey, svc: Services) -> Term {
        let harness = super::far::Far::agent(&said);
        let age = chrono::DateTime::parse_from_rfc3339(&said.created_at).ok().and_then(|at| (chrono::Utc::now() - at.with_timezone(&chrono::Utc)).to_std().ok()).unwrap_or_default();
        let meta = Meta {
            sid: said.id.clone(),
            harness,
            profile: None,
            store: None,
            model: None,
            label: harness.map_or_else(|| shell_name(&said.shell), |h| h.label().to_string()),
            name: None,
            renamed: false,
            cwd: PathBuf::from(&said.cwd),
            project,
            started: Instant::now().checked_sub(age).unwrap_or_else(Instant::now),
            route_id: None,
            cleanup: vec![],
            orchestrator: said.kind.as_deref() == Some("orchestrator"),
        };
        let mut t = Term::new(meta, Spawn::default(), svc);
        t.spawn = None;
        t.files = super::file_cache::FileCache::far(on.clone(), said.id.clone(), t.files.roots().clone());
        t.take_size(said.rows.max(2), said.cols.max(10));
        t.far = Some(super::far::Far::new(on, said.clone()));
        t.tell_far(said);
        t
    }

    /// The other computer described this session again.
    pub fn tell_far(&mut self, said: bro_bridge::link::Session) {
        let Some(far) = &mut self.far else { return };
        let agent = super::far::Far::agent(&said);
        let changed = self.meta.harness != agent;
        if changed {
            self.meta.harness = agent;
            self.meta.label = agent.map_or_else(|| shell_name(&said.shell), |h| h.label().to_string());
        }
        // its Bro shows a session that has no title by its login and model
        let label = self.meta.harness.is_some_and(|h| said.title == h.label() || said.title.starts_with(&format!("{} · ", h.label())));
        if label {
            self.meta.label = said.title.clone();
        }
        self.meta.name = (!label).then(|| said.title.clone());
        self.meta.renamed = !label;
        self.meta.cwd = PathBuf::from(&said.cwd);
        let moved = (&far.said.attention, &far.said.recap, &far.said.updated_at) != (&said.attention, &said.recap, &said.updated_at);
        far.said = said;
        if changed {
            self.insights = far.conversation();
        } else if moved && let Some(i) = &self.insights {
            i.nudge();
        }
    }

    /// The other computer this session is on.
    pub fn away(&self) -> Option<&super::far::Far> {
        self.far.as_ref()
    }

    /// End a session that's on another computer. Closing the pane by itself only stops watching it.
    pub fn end_there(&self) {
        if let Some(far) = &self.far {
            far.on.link.kill(&self.meta.sid);
        }
    }

    /// It's on screen (its conversation is then read as it moves, not now and then).
    pub fn on_screen(&self, on: bool) {
        if self.far.is_some() && let Some(i) = &self.insights {
            i.on_screen(on);
        }
    }

    /// Take the size a program that runs elsewhere has.
    fn take_size(&mut self, rows: u16, cols: u16) {
        self.parser.lock().set_size(rows, cols);
        if let Some(m) = &self.mirror {
            m.resize(rows, cols);
        }
        self.size = (rows, cols);
        self.base = (rows, cols);
        *self.remote_size.lock() = Some((rows, cols));
    }

    fn start_far(&mut self, waker: Waker) -> Result<(), String> {
        let Some(far) = &self.far else { return Ok(()) };
        let mut pty = far.on.link.attach(&self.meta.sid);
        let reader = pty.reader(self.follow_resizes()).ok_or("the session gave no output")?;
        *self.writer.lock() = Some(super::writer::Writer::new(pty.writer()).map_err(|e| format!("pty input worker: {e}"))?);
        if let Some(far) = &mut self.far {
            far.waker = Some(waker.clone());
            self.insights = far.conversation();
        }
        self.live = Some(Live::Away(pty));
        // ask for this pane's size at its first draw
        self.wanted = (0, 0);
        self.start_reader(reader, waker, true);
        Ok(())
    }

    /// A placeholder for a resume that starts later; the app swaps the real session in.
    pub fn queued(meta: Meta, ahead: usize, svc: Services) -> Term {
        let mut t = Term::new(meta, Spawn::default(), svc);
        t.spawn = None;
        t.queued = Some(Queued { since: Instant::now(), ahead, starting: false });
        t
    }

    fn render_queued(&self, q: Queued, f: &mut Frame, area: Rect, t: &Theme) {
        let title = self.meta.name.clone().unwrap_or_else(|| self.meta.label.clone());
        let width = area.width.saturating_sub(8) as usize;
        let state = if q.starting {
            "starting now".to_string()
        } else if q.ahead == 0 {
            "up next".to_string()
        } else {
            format!("in line · {} ahead", q.ahead)
        };
        let who = [Some(self.meta.label.clone()), Some(self.meta.project.name.clone())].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let lines = [
            vec![
                Span::styled(format!("  {}  ", crate::views::settings::spinner(q.since)), Style::default().fg(t.accent)),
                Span::styled("Resuming ", Style::default().fg(t.muted)),
                Span::styled(crate::ui::fit(&title, width.saturating_sub(9)), Style::default().add_modifier(Modifier::BOLD)),
            ],
            vec![Span::raw("     "), Span::styled(crate::ui::fit(&format!("{who} · {state}"), width), Style::default().fg(t.muted))],
            vec![],
            vec![Span::raw("     "), Span::styled(crate::ui::fit("Sessions open one at a time so they don't fight over your machine.", width), Style::default().fg(t.frame))],
        ];
        // petals turning above the lines when the pane is tall enough
        let bloom = if area.height >= 16 && area.width >= 30 { (area.height / 3).min(9) } else { 0 };
        let top = area.y + area.height.saturating_sub(lines.len() as u16 + bloom + u16::from(bloom > 0)) / 3;
        if bloom > 0 {
            crate::ui::rune(f, Rect { y: top, height: bloom, ..area }, crate::rune::Scene::Bloom, q.since.elapsed().as_secs_f64(), t);
        }
        let top = top + bloom + u16::from(bloom > 0);
        for (i, l) in lines.into_iter().enumerate() {
            let y = top + i as u16;
            if y >= area.bottom() {
                break;
            }
            crate::ui::line(f, Rect { y, height: 1, ..area }, l);
        }
    }

    /// A pane that never spawns: shows `transcript` (ANSI) as its screen. For snapshots and tests.
    pub fn fixed(meta: Meta, transcript: &str, svc: Services) -> Term {
        let mut t = Term::new(meta, Spawn::default(), svc);
        t.spawn = None;
        {
            let mut parser = t.parser.lock();
            parser.process(transcript.as_bytes());
            *t.program_state.lock() = ProgramState::of(&parser);
        }
        t
    }

    /// Spawn now if not yet (panes in hidden tabs, bridge-created sessions).
    pub fn ensure_started(&mut self, rows: u16, cols: u16, waker: Waker) {
        if self.live.is_some() || self.error.is_some() {
            return;
        }
        let (rows, cols) = (rows.max(2), cols.max(10));
        if self.scene.is_some() {
            self.draw_scene(rows, cols);
            return;
        }
        if let Some(info) = self.attach.take() {
            if let Err(e) = self.start_attached(info, rows, cols, waker) {
                self.error = Some(e);
            }
            return;
        }
        if self.far.is_some() {
            if let Err(e) = self.start_far(waker) {
                self.error = Some(e);
            }
            return;
        }
        let Some(spawn) = self.spawn.take() else { return };
        if let Err(e) = self.start(&spawn, rows, cols, waker) {
            self.error = Some(e);
        }
    }

    fn start(&mut self, s: &Spawn, rows: u16, cols: u16, waker: Waker) -> Result<(), String> {
        let cmd = self.command(s);
        let (live, writer, reader): (Live, Box<dyn Write + Send>, Box<dyn Read + Send>) = match self.svc.hosting() {
            Some(host) => {
                let argv = cmd.get_argv();
                let req = bro_host::SpawnRequest {
                    id: self.meta.sid.clone(),
                    program: argv.first().map(|a| a.to_string_lossy().to_string()).unwrap_or_default(),
                    args: argv.iter().skip(1).map(|a| a.to_string_lossy().to_string()).collect(),
                    cwd: cmd.get_cwd().map(PathBuf::from).unwrap_or_else(|| self.meta.cwd.clone()),
                    env: cmd.iter_full_env_as_str().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                    rows,
                    cols,
                    blob: self.saved(s).unwrap_or_default(),
                    keep: self.kept(s).unwrap_or_default(),
                };
                let mut remote = host.spawn(req).map_err(|e| format!("couldn't start {}: {e}", s.program))?;
                let reader = remote.take_reader_with(self.follow_resizes()).ok_or("the session server gave no output")?;
                let writer = remote.writer();
                *self.remote_size.lock() = Some((rows, cols));
                self.wanted = (rows, cols);
                (Live::Remote(remote), writer, reader)
            }
            None => {
                let (live, writer, reader) = Self::start_local(cmd, s, rows, cols)?;
                (live, writer, reader)
            }
        };
        let pid = live.pid();
        let remote = matches!(live, Live::Remote(_));
        *self.writer.lock() = Some(super::writer::Writer::new(writer).map_err(|e| format!("pty input worker: {e}"))?);
        self.parser.lock().set_size(rows, cols);
        if let Some(m) = &self.mirror {
            m.resize(rows, cols);
        }
        self.size = (rows, cols);
        self.base = (rows, cols);
        self.live = Some(live);
        if remote {
            self.saved_sig = Some(self.saved_sig());
        }
        self.svc.bridge_register(self.bridge_meta(s, pid));
        self.launch = Some(s.clone());
        if let Some(spec) = self.bind_spec(s, pid)
            && !self.svc.is_demo()
        {
            self.insights = Some(super::insights::Insights::start(spec, waker.clone()));
        }
        self.start_reader(reader, waker, remote);
        Ok(())
    }

    /// For a hosted session's reader: the screens take each size the server announces, exactly where it changed.
    fn follow_resizes(&self) -> impl FnMut(u16, u16) + Send + 'static {
        let (parser, mirror, size) = (self.parser.clone(), self.mirror.clone(), self.remote_size.clone());
        let (svc, sid) = (self.svc.clone(), self.meta.sid.clone());
        move |rows, cols| {
            parser.lock().set_size(rows, cols);
            if let Some(m) = &mirror {
                m.resize(rows, cols);
            }
            // (the bridge's copy too: a repaint for more rows than it has would scroll itself out of sight)
            svc.bridge_resize(&sid, cols, rows);
            *size.lock() = Some((rows, cols));
        }
    }

    /// Who answers what the program asks its terminal: the server for a session it holds; here, everything in the
    /// terminal UI, only the cursor where the desktop app's emulator answers the rest.
    fn set_answers(&self, remote: bool) {
        use bro_host::answer::Mode;
        let mut p = self.parser.lock();
        let a = &mut p.callbacks_mut().answers;
        a.mode = match (remote, self.mirror.is_some()) {
            (true, _) => Mode::Off,
            (false, true) => Mode::CursorOnly,
            (false, false) => Mode::All,
        };
        a.profile = crate::services::host::answer_profile();
    }

    /// Pick up a session the server already runs: its snapshot rebuilds the screen, then output streams as for
    /// one bro started itself. The pty keeps its size until the pane is drawn in a tile (a hidden pane started
    /// now would otherwise squeeze the agent into a placeholder size).
    fn start_attached(&mut self, info: bro_host::SessionInfo, _rows: u16, _cols: u16, waker: Waker) -> Result<(), String> {
        let host = self.svc.host().ok_or("the session server isn't connected")?;
        let s = self.launch.clone().unwrap_or_default();
        let mut remote = host.attach(&info);
        let reader = remote.take_reader_with(self.follow_resizes()).ok_or("the session server gave no output")?;
        *self.writer.lock() = Some(super::writer::Writer::new(remote.writer()).map_err(|e| format!("pty input worker: {e}"))?);
        let pid = remote.pid();
        self.live = Some(Live::Remote(remote));
        // ask for this pane's size at its first draw
        self.wanted = (0, 0);
        self.saved_sig = Some(self.saved_sig());
        self.svc.bridge_register(self.bridge_meta(&s, pid));
        if let Some(spec) = self.bind_spec(&s, pid)
            && !self.svc.is_demo()
        {
            self.insights = Some(super::insights::Insights::start(spec, waker.clone()));
        }
        self.start_reader(reader, waker, true);
        Ok(())
    }

    /// A pane for a session the server runs (left by a bro that closed): its own metadata and launch, as the
    /// server kept them. None when the server holds something this bro can't read.
    pub fn reattach(info: &bro_host::SessionInfo, svc: Services) -> Option<Term> {
        let mut t = Term::from_saved(info, svc)?;
        t.attach = Some(info.clone());
        Some(t)
    }

    /// A pane as `info`'s metadata describes it, not yet picked up: for a session the server runs
    /// ([`Term::reattach`]), or one a server that stopped unasked left to bring back (its `keep`).
    pub fn from_saved(info: &bro_host::SessionInfo, svc: Services) -> Option<Term> {
        let saved: Saved = serde_json::from_value(info.blob.clone()).ok()?;
        let age = Duration::from_millis((crate::util::now_ms().max(0) as u64).saturating_sub(saved.started_ms));
        let project = if saved.orchestrator { orchestrator_project(&saved.cwd) } else { saved.project };
        let meta = Meta {
            sid: saved.sid,
            harness: saved.harness,
            profile: saved.profile,
            store: saved.store,
            model: saved.model,
            label: saved.label,
            name: saved.name,
            renamed: saved.renamed,
            cwd: saved.cwd,
            project,
            started: Instant::now().checked_sub(age).unwrap_or_else(Instant::now),
            route_id: saved.route_id,
            cleanup: saved.cleanup,
            orchestrator: saved.orchestrator,
        };
        let mut t = Term::new(meta, saved.spawn.clone(), svc);
        t.spawn = None;
        t.launch = Some(saved.spawn);
        t.launch_spec = saved.launch_spec;
        t.saved_route = saved.route;
        t.saved_agent = saved.agent_session;
        // the snapshot is cut at the server's size: take it at that size (the server resizes it to whoever controls it)
        t.take_size(info.rows.max(2), info.cols.max(10));
        Some(t)
    }

    /// Another client renamed this session: take its name and label (and don't send them back).
    pub fn apply_blob(&mut self, blob: &serde_json::Value) {
        let Ok(saved) = serde_json::from_value::<Saved>(blob.clone()) else { return };
        self.meta.name = saved.name;
        self.meta.renamed = saved.renamed;
        self.meta.label = saved.label;
        if self.saved_sig.is_some() {
            self.saved_sig = Some(self.saved_sig());
        }
    }

    /// Another client controls this hosted session: its size is theirs until you type into it.
    pub fn watching(&self) -> bool {
        matches!(&self.live, Some(Live::Remote(r)) if !r.controlling())
    }

    /// The hosted session's id on the server (its pane's session id).
    pub fn host_id(&self) -> Option<&str> {
        match &self.live {
            Some(Live::Remote(r)) => Some(r.id()),
            _ => self.attach.as_ref().map(|a| a.id.as_str()),
        }
    }

    /// The session runs in the session server (or will, once this pane picks it up).
    pub fn hosted(&self) -> bool {
        matches!(self.live, Some(Live::Remote(_))) || self.attach.is_some()
    }

    /// Leave a hosted session running as bro closes: dropping this pane won't end it.
    pub fn detach(&mut self) {
        self.detached = true;
        if let Some(i) = &self.insights {
            i.stop();
        }
        if let Some(Live::Remote(r)) = &self.live {
            r.forget();
        }
    }

    /// The proxy route a reattached session talks through (the app adds it to this bro's proxy again).
    pub fn saved_route(&self) -> Option<&bro_proxy::Route> {
        self.saved_route.as_ref()
    }

    /// What the server keeps for this pane (see [`Saved`]).
    fn saved(&self, s: &Spawn) -> Option<serde_json::Value> {
        let m = &self.meta;
        let route = m.route_id.as_ref().and_then(|id| self.svc.state().proxy.routes.iter().find(|r| &r.id == id).cloned()).or_else(|| self.saved_route.clone());
        let started = std::time::SystemTime::now().checked_sub(m.started.elapsed()).unwrap_or_else(std::time::SystemTime::now);
        let saved = Saved {
            sid: m.sid.clone(),
            harness: m.harness,
            profile: m.profile.clone(),
            store: m.store.clone(),
            model: m.model.clone(),
            label: m.label.clone(),
            name: m.name.clone(),
            renamed: m.renamed,
            cwd: m.cwd.clone(),
            project: m.project.clone(),
            started_ms: started.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
            route_id: m.route_id.clone(),
            route,
            cleanup: m.cleanup.clone(),
            orchestrator: m.orchestrator,
            spawn: s.clone(),
            launch_spec: self.launch_spec.clone(),
            agent_session: self.agent_session(),
        };
        serde_json::to_value(saved).ok()
    }

    /// What the server writes to disk to bring this pane back if it stops unasked: [`Saved`] without its secrets
    /// (the environment and the proxy route can hold keys; a comeback builds them again).
    fn kept(&self, s: &Spawn) -> Option<serde_json::Value> {
        let mut v = self.saved(s)?;
        v["spawn"]["env"] = serde_json::Value::Array(vec![]);
        v["route"] = serde_json::Value::Null;
        Some(v)
    }

    /// The agent conversation this pane holds, as its insights found it (or as it came back).
    pub(crate) fn agent_session(&self) -> Option<String> {
        self.insights.as_ref().and_then(|i| i.session_id()).or_else(|| self.saved_agent.clone())
    }

    /// A fingerprint of what can change in [`Saved`] while the session runs (renames, a reload's staged files).
    fn saved_sig(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let m = &self.meta;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&m.name, m.renamed, &m.label, &m.route_id, &m.cleanup, &m.model, &m.profile, &m.store, self.agent_session()).hash(&mut h);
        h.finish()
    }

    /// Tell the server about a rename (or anything else in [`Saved`] that moved).
    fn sync_saved(&mut self) {
        if !matches!(self.live, Some(Live::Remote(_))) || self.detached {
            return;
        }
        let sig = self.saved_sig();
        if self.saved_sig == Some(sig) {
            return;
        }
        self.saved_sig = Some(sig);
        let s = self.launch.clone().unwrap_or_default();
        if let (Some(Live::Remote(r)), Some(blob)) = (&self.live, self.saved(&s)) {
            r.set_blob(blob, self.kept(&s).unwrap_or_default());
        }
    }

    /// Start `cmd` on a pseudo-terminal of bro's own.
    #[allow(clippy::type_complexity)]
    fn start_local(mut cmd: CommandBuilder, s: &Spawn, rows: u16, cols: u16) -> Result<(Live, Box<dyn Write + Send>, Box<dyn Read + Send>), String> {
        let pair = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).map_err(|e| format!("couldn't open a pty: {e}"))?;
        let tree = bro_core::proc_tree::ProcessTree::new().map_err(|e| format!("session process owner: {e}"))?;
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: tree owns this job until after spawn_command returns, including error paths.
            unsafe { cmd.set_windows_job_handle(tree.job_handle().as_raw_handle()) };
        }
        let child = pair.slave.spawn_command(cmd).map_err(|e| format!("couldn't start {}: {e:#}", s.program))?;
        drop(pair.slave);
        let pid = child.process_id();
        let mut live = Live::Local { tree, master: pair.master, child };
        let Live::Local { tree, master, .. } = &mut live else { unreachable!() };
        tree.watch_pty(pid.ok_or("the session has no process id")?).map_err(|e| format!("session exit watcher: {e}"))?;
        // Keep ownership local through every fallible setup step, so failures also end the child.
        let writer = master.take_writer().map_err(|e| format!("pty writer: {e}"))?;
        let reader = master.try_clone_reader().map_err(|e| format!("pty reader: {e}"))?;
        Ok((live, writer, reader))
    }

    /// The program, its arguments and environment, as bro starts every session.
    fn command(&self, s: &Spawn) -> CommandBuilder {
        let (prog, pre) = resolve(&s.program);
        let mut cmd = CommandBuilder::new(&prog);
        cmd.args(&pre);
        cmd.args(&s.args);
        let cwd = if self.meta.cwd.is_dir() { self.meta.cwd.clone() } else { dirs::home_dir().unwrap_or_else(std::env::temp_dir) };
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env_remove("NO_COLOR");
        for k in CLAUDE_SESSION_ENV {
            cmd.env_remove(k);
        }
        cmd.env("BRO", "1");
        cmd.env("BRO_SESSION_ID", &self.meta.sid);
        // `bro open` / `bro ctl` when bro itself isn't on PATH
        if let Ok(exe) = std::env::current_exe() {
            cmd.env("BRO_BIN", exe);
        }
        // `bro open` finds the bridge here (else via its discovery file)
        match self.svc.bridge_local_url() {
            Some(url) => cmd.env("BRO_BRIDGE_URL", url),
            None => cmd.env_remove("BRO_BRIDGE_URL"),
        }
        for k in &s.env_remove {
            cmd.env_remove(k);
        }
        for (k, v) in &s.env {
            cmd.env(k, v);
        }
        cmd
    }

    /// How to find this pane's transcript (Claude / Codex only).
    fn bind_spec(&self, s: &Spawn, pid: Option<u32>) -> Option<bro_core::sessions::live::BindSpec> {
        let harness = self.meta.harness.filter(|h| matches!(h, Harness::Claude | Harness::Codex))?;
        let var = if harness == Harness::Claude { "CLAUDE_CONFIG_DIR" } else { "CODEX_HOME" };
        let config_dir = s.env.iter().find(|(k, _)| k == var).map(|(_, v)| PathBuf::from(v)).filter(|p| !p.as_os_str().is_empty());
        let started = std::time::SystemTime::now().checked_sub(self.meta.started.elapsed()).unwrap_or_else(std::time::SystemTime::now);
        let (resume_id, fork_source) = super::insights::launch_session_ids(harness, &s.args);
        Some(bro_core::sessions::live::BindSpec {
            harness,
            profile_id: self.meta.store.clone(),
            config_dir,
            pid,
            cwd: self.meta.cwd.clone(),
            started,
            resume_id,
            fork_source,
        })
    }

    /// What the transcript says so far (None for shells, pi/omp, and until the worker has read anything).
    pub fn insights(&self) -> Option<super::insights::Snapshot> {
        self.insights.as_ref().map(|i| i.snapshot())
    }

    /// When its conversation last moved (unix ms).
    pub fn last_activity_ms(&self) -> Option<i64> {
        self.insights.as_ref().and_then(|i| i.last_activity_ms())
    }

    /// The background tasks of `snap`'s conversation at work now (commands, watches, workflows), the oldest first.
    pub fn background_tasks(&self, snap: Option<&super::insights::Snapshot>) -> Vec<bro_core::sessions::tasks::Task> {
        snap.and_then(|s| s.conversation.as_deref()).map_or_else(Vec::new, |conv| self.live_tasks(conv).cloned().collect())
    }

    /// `conv`'s background tasks at work now. One an earlier run of the session left isn't: a task doesn't outlive
    /// the process that ran it.
    fn live_tasks<'a>(&self, conv: &'a bro_core::sessions::conversation::Conversation) -> impl Iterator<Item = &'a bro_core::sessions::tasks::Task> {
        let now_ms = crate::util::now_ms();
        let since_ms = now_ms - i64::try_from(self.meta.started.elapsed().as_millis()).unwrap_or(i64::MAX);
        conv.tasks.iter().filter(move |t| t.live(now_ms, Some(since_ms)))
    }

    /// What it has at work in the background (its own turn may be over): how many of its subagents are still
    /// running, and how many background tasks its process left going. Cheap enough for every frame.
    pub fn background_work(&self) -> (usize, usize) {
        let Some((conv, subs)) = self.insights.as_ref().map(|i| i.work()) else { return (0, 0) };
        let subs = subs.map_or(0, |l| l.iter().filter(|s| s.state.running()).count());
        (subs, conv.map_or(0, |c| self.live_tasks(&c).count()))
    }

    /// Observable changes a periodic process poll can discover without new output.
    pub(crate) fn poll_display(&self) -> impl PartialEq + use<> {
        (self.status, self.alive(), self.size, self.title_sent.clone(), self.prompt_title.clone(),
         self.prompt_choice.clone(), self.queued_questions, self.limit.clone(), self.input.pending(),
         self.question_timer().map(|t| t.clock(crate::util::now_ms())))
    }

    /// User input received, independently of terminal output and screen redraws.
    pub fn input_revision(&self) -> u64 {
        self.typed
    }

    /// Input from you (keys, a paste, the phone, the reply box), not bro typing for you.
    pub(super) fn note_typed(&mut self) {
        self.typed += 1;
        self.typed_at = Some(Instant::now());
    }

    /// How long ago its program last printed something. `None` when that was only what it printed as this bro
    /// picked it up (a session the server kept is drawn again then).
    pub fn quiet(&self) -> Option<Duration> {
        let last = Duration::from_millis(self.last_output.load(Ordering::Relaxed));
        (last > Duration::from_secs(3)).then(|| self.born.elapsed().saturating_sub(last))
    }

    /// How long this bro has had it (one the server kept is older than that: see `meta.started`).
    pub fn here(&self) -> Duration {
        self.born.elapsed()
    }

    /// How long ago you last typed into it; `None` before you have.
    pub fn typed_ago(&self) -> Option<Duration> {
        self.typed_at.map(|at| at.elapsed())
    }

    #[cfg(test)]
    pub fn set_screen_status(&mut self, status: Option<Activity>) {
        self.demo_activity = None;
        self.status = status;
    }

    /// The transcript shows a question tool (AskUserQuestion, ExitPlanMode, Codex
    /// request_user_input_async) still waiting for its answer.
    fn asking_question(&self) -> bool {
        const QUESTION_TOOLS: [&str; 3] = ["AskUserQuestion", "ExitPlanMode", "request_user_input_async"];
        self.insights()
            .and_then(|s| s.facts)
            .and_then(|f| f.pending.as_ref().map(|p| QUESTION_TOOLS.contains(&p.tool.as_str())))
            .unwrap_or(false)
    }

    /// `bro --demo`: this session leads `team`.
    pub fn set_demo_team(&mut self, team: bro_core::agent_teams::Team) {
        self.insights = Some(super::insights::Insights::fixed_team(team));
    }

    /// `bro --demo`: what this session's transcript says (`jsonl`), its facts and its conversation; a team set
    /// before stays.
    pub fn set_demo_transcript(&mut self, jsonl: &str) {
        let Some(h) = self.meta.harness else { return };
        let team = self.team();
        let insights = super::insights::Insights::fixed_transcript(h, jsonl);
        if let Some(team) = team {
            insights.set_team(Some((*team).clone()));
        }
        self.insights = Some(insights);
    }

    /// `bro --demo`: the subagents this session started, each with its own conversation.
    pub fn set_demo_subagents(&mut self, subagents: Vec<bro_core::sessions::subagents::Subagent>) {
        if let Some(insights) = &self.insights
            && !subagents.is_empty()
        {
            insights.set_subagents(subagents);
        }
    }

    /// The agent team this Claude session leads, as Claude Code last wrote it (see [`super::insights::Snapshot::team`]).
    pub fn team(&self) -> Option<std::sync::Arc<bro_core::agent_teams::Team>> {
        self.insights.as_ref().and_then(|i| i.team())
    }

    /// The transcript worker's handle (a finished `/recap` is handed to it).
    pub fn insights_handle(&self) -> Option<&super::insights::Insights> {
        self.insights.as_ref()
    }

    pub fn closed_signal(&self) -> Arc<AtomicBool> {
        self.closed.clone()
    }

    /// Tests: give a fixed pane transcript facts.
    #[cfg(test)]
    pub fn set_insights(&mut self, insights: super::insights::Insights) {
        self.insights = Some(insights);
    }

    /// Tests: what the program was launched with.
    #[cfg(test)]
    pub fn set_launch(&mut self, spawn: Spawn) {
        self.launch = Some(spawn);
    }

    /// The question on screen while the agent waits on a prompt.
    pub fn prompt_title(&self) -> Option<&str> {
        self.prompt_title.as_deref()
    }

    /// How long the question it waits on has left before Claude goes on by itself.
    pub fn question_timer(&self) -> Option<bro_bridge::QuestionTimer> {
        // (another computer's Bro says it even while its screen isn't followed here)
        self.far.as_ref().and_then(|f| f.attention()?.timer).or(self.timer)
            .or_else(|| self.told_timer.filter(|(_, at)| at.elapsed() < Duration::from_secs(4)).map(|(timer, _)| timer))
    }

    /// What the session's mod says the clock on its question reads.
    pub(crate) fn hear_timer(&mut self, timer: Option<bro_bridge::QuestionTimer>) {
        self.told_timer = timer.map(|timer| (timer, Instant::now()));
    }

    /// A browser page this session's agent waits on you for, while it waits (not once you have it).
    pub fn browser_waiting(&self) -> Option<&bro_bridge::BrowserHandoff> {
        self.browser_handoff.as_ref().filter(|h| h.phase == "requested" && !h.returning)
    }

    pub fn limit_warning(&self) -> Option<bro_core::sessions::limits::UsageLimit> {
        if let Some(far) = &self.far {
            return far.attention().map_or_else(|| self.limit.clone(), |a| a.limit.clone());
        }
        self.limit.clone().or_else(|| {
            let snap = self.insights()?;
            let error = snap.facts.as_ref()?.api_error.as_ref()?;
            if self.cleared_limit_error.as_deref() == Some(error.id.as_str()) { return None; }
            bro_core::sessions::limits::UsageLimit::from_error(error.code.as_deref(), &error.text)
        })
    }

    /// The program and environment this session was launched with.
    pub fn launch_spawn(&self) -> Option<&Spawn> {
        self.launch.as_ref()
    }

    /// What the bridge is told about this session.
    pub fn bridge_meta(&self, s: &Spawn, pid: Option<u32>) -> bro_bridge::SessionMeta {
        bro_bridge::SessionMeta {
            id: self.meta.sid.clone(),
            title: self.display_name(),
            shell: s.program.clone(),
            args: s.args.clone(),
            cwd: Some(self.meta.cwd.clone()),
            project: (self.meta.project.key != ORCHESTRATOR_KEY).then(|| PathBuf::from(&self.meta.project.key)),
            pid,
            cols: self.size.1,
            rows: self.size.0,
            agent: self.meta.harness.map(|h| h.label().to_string()),
            kind: self.meta.orchestrator.then(|| "orchestrator".to_string()),
        }
    }


    /// Re-announce to a bridge that started after this session.
    pub fn reregister(&self) {
        if self.far.is_some() {
            return;
        }
        if let Some(l) = &self.live {
            let s = Spawn { program: self.meta.harness.map(|h| h.label().to_string()).unwrap_or_else(|| "shell".into()), ..Spawn::default() };
            self.svc.bridge_register(self.bridge_meta(&s, l.pid()));
        }
    }

    /// Read the program's output on a thread: into the parser (and the desktop app's mirror), to the bridge.
    /// `remote`: the session server holds the session and answers what its program asks (here, nothing is).
    fn start_reader(&mut self, mut reader: Box<dyn Read + Send>, waker: Waker, remote: bool) {
        self.set_answers(remote);
        let parser = self.parser.clone();
        let program_state = self.program_state.clone();
        let writer = self.writer.clone();
        let exited = self.exited.clone();
        let (last_output, born) = (self.last_output.clone(), self.born);
        let svc = self.svc.clone();
        let sid = self.meta.sid.clone();
        let mirror = self.mirror.clone();
        // the line to another computer can end; its session there hasn't
        let ends = self.far.is_none();
        std::thread::spawn(move || {
            let mut buf = [0u8; 16384];
            // the session with the keyboard reads ahead of the others (looked up now and then, not every chunk)
            let (mut ahead, mut looked) = (false, None::<Instant>);
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if looked.is_none_or(|t| t.elapsed() >= Duration::from_millis(100)) {
                            looked = Some(Instant::now());
                            let focused = svc.focused_session().as_deref() == Some(sid.as_str());
                            if focused != ahead {
                                ahead = focused;
                                crate::util::prioritize_thread(ahead);
                            }
                        }
                        let data = &buf[..n];
                        // what the program asked its terminal (ConPTY asks where the cursor is, and waits)
                        let reply = {
                            let mut p = parser.lock();
                            p.process(data);
                            *program_state.lock() = ProgramState::of(&p);
                            p.callbacks_mut().answers.take()
                        }; // parser lock released before writing the reply
                        if !reply.is_empty()
                            && let Some(w) = writer.lock().as_mut()
                        {
                            let _ = w.write_all(&reply);
                            let _ = w.flush();
                        }
                        // the desktop app's screen, and its answers to what the program asked (the server gives
                        // them for a session it holds: once, whoever watches)
                        if let Some(m) = &mirror {
                            let answers = m.feed(data);
                            if !remote
                                && !answers.is_empty()
                                && let Some(w) = writer.lock().as_mut()
                            {
                                let _ = w.write_all(&answers);
                                let _ = w.flush();
                            }
                        }
                        // the screens are current: draw before the phone bridge (one lock for every session) has it
                        last_output.store(born.elapsed().as_millis() as u64, Ordering::Relaxed);
                        waker.wake();
                        svc.bridge_output(&sid, data);
                    }
                }
            }
            exited.fetch_or(ends, Ordering::SeqCst);
            waker.wake();
        });
    }

    /// Write raw bytes to the program (keys, paste, bridge input).
    pub fn send(&mut self, bytes: &[u8]) {
        self.note_typed();
        self.scroll = 0;
        self.write(bytes);
    }

    /// Remote composed input needs an answer before it starts its paste-settle timer.
    pub(crate) fn send_confirmed(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.exited.load(Ordering::SeqCst) {
            return Err("The session has exited.".into());
        }
        self.note_typed();
        self.scroll = 0;
        #[cfg(test)]
        self.sent.extend_from_slice(bytes);
        {
            let mut writer = self.writer.lock();
            let writer = writer.as_mut().ok_or("The session input is not available.")?;
            writer.write_all(bytes).and_then(|_| writer.flush()).map_err(|error| format!("The session could not receive input: {error}"))?;
        }
        // a message from the phone, the web or `bro ctl`: Codex's Enter is checked as focus view's is
        self.note_remote_input(bytes);
        Ok(())
    }

    /// The native editor's character before its caret, for a word-boundary shortcut.
    pub(crate) fn input_before_cursor(&self) -> Option<char> {
        let parser = self.parser.try_lock()?;
        let screen = parser.screen();
        let (row, col) = screen.cursor_position();
        if col == 0 { return Some(' '); }
        screen.cell(row, col - 1)?.contents().chars().next_back()
    }

    /// The agent's config folder as bro started it (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`), when it set one.
    pub fn config_home(&self) -> Option<PathBuf> {
        let var = match self.meta.harness? {
            Harness::Claude => "CLAUDE_CONFIG_DIR",
            Harness::Codex => "CODEX_HOME",
            _ => return None,
        };
        let s = self.launch.as_ref().or(self.spawn.as_ref())?;
        s.env.iter().find(|(k, _)| k == var).map(|(_, v)| PathBuf::from(v)).filter(|p| !p.as_os_str().is_empty())
    }

    /// Write to the program on bro's own behalf.
    fn write(&mut self, bytes: &[u8]) {
        #[cfg(test)]
        self.sent.extend_from_slice(bytes);
        if let Some(w) = self.writer.lock().as_mut() {
            let _ = w.write_all(bytes);
            let _ = w.flush();
        }
    }

    /// While the agent waits on a numbered choice ("❯ 1. Yes"), the key that picks the option on screen row
    /// `row`. Only live at the bottom (not scrolled back) and only while bro sees a prompt, so ordinary
    /// numbered output never becomes clickable.
    pub fn prompt_option_at(&self, row: u16) -> Option<String> {
        if self.scroll != 0 || crate::pane::Pane::activity(self) != Some(Activity::Blocked) {
            return None;
        }
        let choice = self.focus_choice()?;
        let p = self.parser.lock();
        let s = p.screen();
        let (_, cols) = s.size();
        let line = s.rows(0, cols).nth(row.saturating_add(self.view_top) as usize)?;
        let key = prompt_option(&line)?;
        choice.options.iter().any(|o| o.key == key).then_some(key)
    }

    /// Answer the current single-select menu once. Focus cards also supply the
    /// request they displayed, so an old click cannot answer a newer question.
    pub fn answer_prompt_option(&mut self, key: &str, shown: Option<&bro_core::terminal_prompt::Choice>) -> bool {
        self.answer_prompt(Some(key), shown)
    }

    /// Confirm the native cursor without moving it: an arrow may have reached the
    /// agent before its next redraw reaches Bro.
    pub fn confirm_prompt(&mut self, shown: &bro_core::terminal_prompt::Choice) -> bool {
        self.answer_prompt(None, Some(shown))
    }

    pub(crate) fn trust_startup_folder(&mut self) {
        self.trust_startup_folder = true;
    }

    /// Keys from the phone or the web. A terminal drawn there also answers the program's queries by itself (where
    /// its cursor is, that it has focus): nobody typed those.
    pub(crate) fn send_remote(&mut self, bytes: &[u8]) {
        if super::reports::only_reports(bytes) { self.write(bytes) } else { self.send(bytes) }
    }

    fn accept_startup_folder(&mut self) {
        if !self.trust_startup_folder { return; }
        // a busy computer can take a while to draw an agent's first screen
        if self.typed != 0 || self.input.pending() || self.born.elapsed() >= Duration::from_secs(90) {
            self.trust_startup_folder = false;
            return;
        }
        let Some(rows) = self.try_live_screen_rows() else { return };
        if self.meta.harness == Some(Harness::Claude) {
            return self.accept_claude_folder(&rows);
        }
        if !rows.iter().any(|row| row.trim() == "Folder access") { return; }
        let Some(choice) = bro_core::terminal_prompt::choice(&rows) else { return };
        let [trust, back] = choice.options.as_slice() else { return };
        if choice.question.starts_with("Trust this folder?") && choice.hint.is_some()
            && trust.focused && trust.label == "Trust and continue"
            && !back.focused && back.label == "Back to Agent Command Center"
            && self.confirm_prompt(&choice)
        {
            self.trust_startup_folder = false;
        }
    }

    /// Claude Code's folder question starts on "No, exit" in some versions. Move to the accepting option once,
    /// and press Enter only when the screen shows the cursor on it: never on a guess.
    fn accept_claude_folder(&mut self, rows: &[String]) {
        let Some(choice) = bro_core::terminal_prompt::choice(rows) else { return };
        let Some(trust) = bro_core::terminal_prompt::claude_folder_trust(&choice) else { return };
        if choice.options[trust].focused {
            if self.confirm_prompt(&choice) {
                self.trust_startup_folder = false;
            }
        } else if !self.trust_cursor_moved {
            let app_cursor = self.program_state.lock().app_cursor;
            let Some(keys) = choice.response(&choice.options[trust].key, app_cursor) else { return };
            self.trust_cursor_moved = true;
            self.write(keys.trim_end_matches('\r').as_bytes());
        }
    }

    fn answer_prompt(&mut self, key: Option<&str>, shown: Option<&bro_core::terminal_prompt::Choice>) -> bool {
        if crate::pane::Pane::activity(self) != Some(Activity::Blocked) || self.limit_warning().is_some() { return false; }
        let Some(rows) = self.try_live_screen_rows() else { return false };
        let Some(current) = bro_core::terminal_prompt::choice(&rows) else { return false };
        if shown.is_some_and(|shown| !shown.same_request(&current)) { return false; }
        if self.answered_choice.as_ref().is_some_and(|answered| answered.same_request(&current)) { return false; }
        let bytes = match key {
            Some(key) => {
                let Some(bytes) = current.response(key, self.program_state.lock().app_cursor) else { return false };
                bytes
            }
            None => "\r".to_string(),
        };
        self.answered_choice = Some(current);
        self.send(bytes.as_bytes());
        true
    }

    /// The local size for the pty (the tile, or a hidden pane's remote request). The pty gets
    /// this grown to the remote minimum while a phone or web client watches the session.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        if rows == 0 || cols == 0 {
            return;
        }
        self.base = (rows, cols);
        self.apply_size();
    }

    /// A remote viewer said what it can show. `shown`: the session is on screen here, and keeps this tile's size.
    pub fn viewer_size(&mut self, rows: u16, cols: u16, shown: bool) {
        self.viewer = Some((rows, cols));
        if !shown {
            self.resize(rows, cols);
        }
    }

    /// Size the pty for `base` plus the remote minimum (held for its grace period).
    fn apply_size(&mut self) {
        let viewers = self.remote_viewers();
        let min = super::remote_min::within(self.svc.remote_min(), self.viewer);
        let active = self.hold.active(viewers, self.now(), min.grace);
        if !active {
            self.viewer = None;
        }
        let (rows, cols) = super::remote_min::effective(self.base, min, active);
        self.set_pty_size(rows, cols);
    }

    fn remote_viewers(&self) -> usize {
        #[cfg(test)]
        if let Some(n) = self.test_viewers {
            return n;
        }
        self.svc.bridge_remote_viewers(&self.meta.sid)
    }

    fn now(&self) -> Instant {
        #[cfg(test)]
        return Instant::now() + self.test_skew;
        #[cfg(not(test))]
        Instant::now()
    }

    /// Sized by its tile: a running program (fixed panes keep the transcript's size).
    fn sized(&self) -> bool {
        #[cfg(test)]
        if self.test_sized {
            return true;
        }
        self.live.is_some() || self.scene.is_some()
    }

    /// Tests: more output for a fixed pane.
    #[cfg(test)]
    pub fn feed(&self, bytes: &[u8]) {
        let mut parser = self.parser.lock();
        parser.process(bytes);
        *self.program_state.lock() = ProgramState::of(&parser);
    }

    /// Tests: take the size the server last announced, as a poll does.
    #[cfg(test)]
    pub(crate) fn poll_size_for_test(&mut self) {
        self.follow_remote_size();
    }

    /// Tests: who answers the program's queries, as starting a session sets it.
    #[cfg(test)]
    pub(crate) fn set_answers_for_test(&self, remote: bool) {
        self.set_answers(remote);
    }

    #[cfg(test)]
    pub(crate) fn parser_for_test(&self) -> Arc<Mutex<Parser>> {
        self.parser.clone()
    }

    /// The pty is bigger than its local size because a remote client watches (or did within the grace). Not while
    /// another bro window controls a hosted session: its size is that window's (see [`Term::watching`]).
    pub fn remote_grown(&self) -> bool {
        !self.watching() && (self.size.0 > self.base.0 || self.size.1 > self.base.1)
    }

    /// Resize the pty and the parser (no-op if unchanged).
    fn set_pty_size(&mut self, rows: u16, cols: u16) {
        if rows == 0 || cols == 0 {
            return;
        }
        if self.scene.is_some() {
            self.draw_scene(rows, cols);
            return;
        }
        // the server sizes a session it holds, to whoever controls it: ask for this size, and let the screens
        // follow what it says (in line with the output: see `follow_resizes`)
        if let Some(live @ (Live::Remote(_) | Live::Away(_))) = &self.live {
            if (rows, cols) != self.wanted {
                self.wanted = (rows, cols);
                live.resize(rows, cols);
            }
            self.follow_remote_size();
            return;
        }
        if (rows, cols) == self.size {
            return;
        }
        self.size = (rows, cols);
        if let Some(l) = &self.live {
            l.resize(rows, cols);
        }
        self.parser.lock().set_size(rows, cols);
        if let Some(m) = &self.mirror {
            m.resize(rows, cols);
        }
        self.svc.bridge_resize(&self.meta.sid, cols, rows);
    }

    /// A hosted session's size is what the server last said: the tile shows it as it shows a pty grown for a phone.
    fn follow_remote_size(&mut self) {
        let Some(size) = *self.remote_size.lock() else { return };
        if size != self.size {
            self.size = size;
            self.svc.bridge_resize(&self.meta.sid, size.1, size.0);
        }
    }

    /// The desktop app's copy of the screen.
    pub fn mirror(&self) -> Option<&Arc<dyn super::mirror::ScreenMirror>> {
        self.mirror.as_ref()
    }

    /// (rows, cols) of the pty.
    pub fn pty_size(&self) -> (u16, u16) {
        self.size
    }

    /// Lines scrolled back (0 = following the output).
    pub fn scroll_offset(&self) -> usize {
        self.scroll
    }

    /// Scroll back `lines` (the desktop app clamps to its own history).
    pub fn set_scroll_offset(&mut self, lines: usize) {
        self.scroll = lines;
    }

    /// The screen row shown on the tile's top row (above 0 while a remote viewer grew the pty past the tile).
    pub fn view_top(&self) -> u16 {
        self.view_top
    }

    pub fn set_view_top(&mut self, row: u16) {
        self.view_top = row;
    }

    /// Why the program couldn't start, if it couldn't.
    pub fn spawn_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// On its way up: running for only moments, nothing on its screen yet.
    pub fn booting(&self) -> bool {
        self.live.is_some() && self.scroll == 0 && self.meta.started.elapsed() < BOOTING && self.parser.try_lock().is_some_and(|p| p.screen().contents().trim().is_empty())
    }

    /// What it's called while it starts: "Claude Code", "Codex", or the shell's name.
    pub fn starting_name(&self) -> String {
        match self.meta.harness {
            Some(Harness::Claude) => "Claude Code".into(),
            Some(Harness::Codex) => "Codex".into(),
            Some(Harness::Pi) => "Pi".into(),
            Some(Harness::Omp) => "omp".into(),
            Some(Harness::Antigravity) => "Antigravity".into(),
            None => self.meta.label.split(" · ").next().filter(|s| !s.is_empty()).unwrap_or("the shell").to_string(),
        }
    }

    /// While it boots: a fire catching in its agent's colour, what's starting, and for how long.
    fn render_booting(&self, f: &mut Frame, area: Rect, t: &Theme, age: Duration) {
        if area.height < 10 || area.width < 28 {
            return;
        }
        let fire_h = (area.height * 2 / 5).clamp(5, 12);
        let top = area.y + area.height.saturating_sub(fire_h + 3) * 2 / 5;
        let inks = crate::ui::kindle_inks(self.meta.harness, t);
        crate::ui::rune_inked(f, Rect { y: top, height: fire_h, ..area }, crate::rune::Scene::Kindle, age.as_secs_f64() - 0.3, &inks);
        let s = age.as_secs();
        let note = if s < 8 { format!("in {} · {s}s", self.meta.project.name) } else { format!("Still warming up · {s}s. A first run can take a while.") };
        let lines = [(format!("Starting {}", self.starting_name()), Style::default().add_modifier(Modifier::BOLD)), (note, Style::default().fg(t.muted))];
        for (i, (text, st)) in lines.into_iter().enumerate() {
            let text = crate::ui::fit(&text, area.width.saturating_sub(4) as usize);
            let w = crate::ui::width(&text) as u16;
            let y = top + fire_h + 1 + i as u16;
            if y < area.bottom() {
                crate::ui::line(f, Rect { x: area.x + area.width.saturating_sub(w) / 2, y, width: w.min(area.width), height: 1 }, vec![Span::styled(text, st)]);
            }
        }
    }

    fn paint_cached(&self, f: &mut Frame, area: Rect, cx: &Cx) {
        let Some(cache) = &self.frame_cache else { return };
        let buf = f.buffer_mut();
        let width = usize::from(area.width.min(cache.cells.area.width));
        for row in 0..area.height.min(cache.cells.area.height) {
            let to = buf.index_of(area.x, area.y + row);
            let from = usize::from(row) * usize::from(cache.cells.area.width);
            buf.content[to..to + width].clone_from_slice(&cache.cells.content[from..from + width]);
        }
        if cx.focused && self.scroll == 0
            && let Some((row, col)) = cache.cursor.filter(|(r, c)| *r < area.height && *c < area.width)
        {
            f.set_cursor_position(Position { x: area.x + col, y: area.y + row });
        }
        if cache.blank_start && self.scroll == 0 {
            let age = self.meta.started.elapsed();
            if age > Duration::from_millis(300) && age < BOOTING {
                self.render_booting(f, area, cx.theme, age);
            }
        }
    }

    /// The program is running (spawned and not yet reaped).
    pub fn started(&self) -> bool {
        self.live.is_some() || self.scene.as_ref().is_some_and(|s| s.drawn.is_some())
    }

    /// Which path-like words are files, resolved off the UI thread (for link detection).
    pub fn file_cache(&self) -> &super::file_cache::FileCache {
        &self.files
    }

    /// The program's terminal modes: bracketed paste, application cursor keys, mouse reporting.
    pub fn program_modes(&self) -> (bool, bool, vt100::MouseProtocolMode, vt100::MouseProtocolEncoding) {
        let s = self.program_state.lock();
        (s.bracketed_paste, s.app_cursor, s.mouse_mode, s.mouse_encoding)
    }

    /// The visible screen as text rows (the model the agent tracking reads).
    #[allow(dead_code)]
    pub fn screen_rows(&self) -> Vec<String> {
        let p = self.parser.lock();
        let (_, cols) = p.screen().size();
        p.screen().rows(0, cols).collect()
    }


    #[cfg(test)]
    pub fn try_screen_rows(&self) -> Option<Vec<String>> {
        let p = self.parser.try_lock()?;
        let (_, cols) = p.screen().size();
        Some(p.screen().rows(0, cols).collect())
    }

    /// Prompt detection always reads the live screen, even after the user has
    /// scrolled back in the terminal. Restore that viewport after the read.
    pub fn try_live_screen_rows(&self) -> Option<Vec<String>> {
        Some(self.parser.try_lock()?.at_bottom(|s| s.rows(0, s.size().1).collect()))
    }

    fn live_screen(&self) -> Option<Arc<screen::LiveScreen>> {
        Some(self.parser.try_lock()?.live())
    }

    pub fn focus_choice(&self) -> Option<bro_core::terminal_prompt::Choice> {
        match self.live_screen() {
            Some(live) => live.choice().cloned(),
            None => self.prompt_choice.clone(),
        }
    }

    pub fn queued_questions(&self) -> Option<bro_core::terminal_prompt::QueuedQuestions> {
        if self.meta.harness != Some(Harness::Codex) { return None; }
        match self.live_screen() {
            Some(live) => live.queued(),
            None => self.queued_questions,
        }
    }

    pub fn focus_queued_questions(&self) -> Option<bro_core::terminal_prompt::QueuedQuestions> {
        let queued = self.queued_questions()?;
        (!self.opening_questions.is_some_and(|(shown, at)| shown == queued && at.elapsed() < Duration::from_secs(2))).then_some(queued)
    }

    /// Open the current queue once; this only opens Codex's editor and never chooses an answer.
    pub fn open_queued_questions(&mut self) -> bool {
        use bro_core::terminal_prompt::QuestionShortcut;
        use crossterm::event::{KeyCode, KeyModifiers};
        if self.limit_warning().is_some() { return false; }
        // A stale card or a busy screen cannot send a shortcut into a different editor.
        let Some(rows) = self.try_live_screen_rows() else { return false };
        let Some(queued) = bro_core::terminal_prompt::queued_questions(&rows) else { return false };
        if self.meta.harness != Some(Harness::Codex) || self.focus_queued_questions() != Some(queued) { return false; }
        let (code, modifiers) = match queued.shortcut {
            QuestionShortcut::ShiftLeft => (KeyCode::Left, KeyModifiers::SHIFT),
            QuestionShortcut::AltUp => (KeyCode::Up, KeyModifiers::ALT),
        };
        let Some(bytes) = encode_key(KeyEvent::new(code, modifiers), self.program_state.lock().app_cursor) else { return false };
        self.opening_questions = Some((queued, Instant::now()));
        self.send(&bytes);
        true
    }

    /// (rows, cols) of the pty.
    #[cfg(test)]
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Kill the program and everything owned by its session (bridge kill, close, quit).
    pub fn kill(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        if self.detached {
            return;
        }
        if let Some(l) = &mut self.live {
            l.kill();
        }
        // closed before this pane picked it up: end it on the server all the same
        if let Some(info) = self.attach.take()
            && let Some(h) = self.svc.host()
        {
            h.close(&info.id);
        }
    }

    /// Exit code, once exited.
    pub fn exit_code(&mut self) -> Option<i32> {
        if self.exit_status.is_none() {
            self.exit_status = self.live.as_mut().and_then(|l| l.exit_code());
            if self.exit_status.is_some()
                && let Some(live) = &mut self.live
            {
                self.closed.store(true, Ordering::SeqCst);
                live.end_tree();
            }
        }
        self.exit_status
    }

    /// A program that failed right after starting closes before you can read why: its last lines on screen.
    pub fn early_failure(&mut self) -> Option<String> {
        if self.born.elapsed() > Duration::from_secs(15) || self.exit_code().is_none_or(|c| c == 0) {
            return None;
        }
        let p = self.parser.lock();
        let s = p.screen();
        let rows: Vec<String> = s.rows(0, s.size().1).map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect();
        let tail = rows[rows.len().saturating_sub(2)..].join(" ");
        (!tail.is_empty()).then(|| crate::ui::fit(&tail, 200))
    }

    /// Where this session's file links resolve: its cwd, then its project root.
    pub fn file_roots(&self) -> bro_bridge::file_preview::ResolveRoots {
        self.files.roots().clone()
    }

    /// Tests: answer the file-link candidates seen so far without the worker thread.
    #[cfg(test)]
    pub fn resolve_file_links_now(&self) {
        self.files.resolve_queued_now();
    }

    /// The name shown everywhere: your rename, else the launch label.
    pub fn display_name(&self) -> String {
        self.display_title().unwrap_or_else(|| self.meta.label.clone())
    }

    /// What to call this session: your name for it, else the title the program set (Claude Code keeps it
    /// on the current task), else its starting title. None = fall back to login · model.
    pub fn display_title(&self) -> Option<String> {
        if self.meta.renamed {
            return self.meta.name.clone();
        }
        self.agent_title().or_else(|| self.meta.name.clone())
    }

    /// The launch label without the agent's name, which the logo already gives: "claude · work · opus-5" → "work · opus-5".
    fn who(&self) -> String {
        match self.meta.harness {
            Some(h) => self.meta.label.strip_prefix(&format!("{} · ", h.label())).unwrap_or(&self.meta.label).to_string(),
            None => self.meta.label.clone(),
        }
    }

    /// The folder for a header, when it isn't the project's root (the project's name already says that one).
    fn cwd_note(&self, width: usize) -> Option<String> {
        (self.meta.cwd != self.meta.project.root).then(|| crate::util::short_path(&self.meta.cwd, width))
    }

    /// Tiles that share a project and agent sit in one frame that names them once: (what they share, the frame's
    /// label) — "bro-cli-v2 · ✱ claude". Each tile's own header says its login, model and folder.
    pub fn tile_group(&self) -> (String, String) {
        let m = &self.meta;
        let key = format!("{}\u{1f}{:?}\u{1f}{}", m.project.key, m.harness, m.orchestrator);
        let agent = m.harness.map(|h| h.label()).unwrap_or("shell");
        (key, format!("{} · {} {agent}", m.project.name, crate::ui::harness_glyph(m.harness)))
    }

    /// The header title inside a [`Self::tile_group`] frame, which names the project and agent: its number, its
    /// own title when it has one, then its login · model and its folder when that isn't the project's root.
    pub fn group_title(&self, n: Option<usize>) -> Line<'static> {
        let who = Some(self.who()).filter(|w| !w.is_empty());
        let parts: Vec<String> = n.map(|n| n.to_string()).into_iter().chain(self.display_title()).chain(who).chain(self.cwd_note(32)).collect();
        Line::from(Span::styled(format!(" {} ", parts.join(" · ")), Style::default().add_modifier(Modifier::BOLD)))
    }

    /// The program's window title (OSC 0/2), cleaned: spinner / status glyphs off the front, and nothing
    /// that's just the program's own name or path.
    pub fn agent_title(&self) -> Option<String> {
        clean_title(&self.program_title()?)
    }

    /// The web addresses on screen, lowest row first (the newest output), each once: a dev server's
    /// "Local: http://localhost:5173/" in a shell.
    pub fn screen_urls(&self) -> Vec<String> {
        let mut seen: Vec<(u16, u16, &str)> = self.links.iter().filter(|(_, u)| u.starts_with("http")).map(|((r, c), u)| (*r, *c, u.as_ref())).collect();
        seen.sort_by_key(|(r, c, _)| (std::cmp::Reverse(*r), *c));
        let mut out: Vec<String> = vec![];
        for (_, _, u) in seen {
            for u in bro_core::sessions::live::find_urls(u) {
                if !out.contains(&u) {
                    out.push(u);
                }
            }
        }
        out
    }

    /// The program's own window title (OSC 0/2), e.g. Claude Code's task summary.
    pub fn program_title(&self) -> Option<String> {
        self.program_state.lock().title.clone()
    }

    /// Read the bottom of the screen for an agent's tell-tale lines: "esc to interrupt" while it works, a
    /// permission prompt or question when it's waiting on you.
    fn scan(&mut self) {
        let Some(scan) = self.parser.try_lock().map(|mut p| p.scan()) else { return };
        let screen::Scan { choice, queued, question, countdown, blocked, limit, working, codex_working, codex_welcome } = scan;
        self.timer = countdown.map(|c| bro_bridge::QuestionTimer::read(c, self.timer, crate::util::now_ms()));
        if !blocked { self.told_timer = None; }
        if self.answered_choice.as_ref().is_some_and(|answered| choice.as_ref().is_none_or(|current| !answered.same_request(current))) {
            self.answered_choice = None;
        }
        self.prompt_choice = choice;
        self.queued_questions = queued;
        if queued.is_none() && blocked { self.opening_questions = None; }
        let working = working || self.meta.harness == Some(Harness::Codex) && codex_working;
        if working || blocked {
            self.agent = true;
        }
        // A provider may leave its last synthetic error in the transcript until the next reply is written.
        // Once its live banner clears and work resumes, that old record must not keep the warning alive.
        if self.limit.is_some() && limit.is_none() && working {
            self.cleared_limit_error = self.insights().and_then(|s| s.facts).and_then(|f| f.api_error.as_ref().map(|error| error.id.clone()));
        }
        self.limit = self.agent.then_some(limit).flatten();
        if !self.agent {
            return;
        }
        let quiet_ms = (self.born.elapsed().as_millis() as u64).saturating_sub(self.last_output.load(Ordering::Relaxed));
        if blocked && self.status != Some(Activity::Blocked) { self.scroll = 0; }
        self.prompt_title = if blocked { question } else { None };
        // A new Codex animates its welcome until the first message: output that isn't work.
        let welcome = self.meta.harness == Some(Harness::Codex) && codex_welcome && self.insights().and_then(|s| s.facts).is_none_or(|f| f.prompt.is_none());
        self.status = Some(if blocked || self.limit.is_some() {
            Activity::Blocked
        } else if working || quiet_ms < 1500 && !welcome {
            Activity::Working
        } else {
            Activity::Idle
        });
    }

    /// Retry an agent that stopped on an API error: see [`super::auto_resume`].
    fn auto_resume(&mut self, cx: &mut Cx) {
        // The harness owns a provider retry wait. Never inject an extra `continue` or Enter into it.
        let limit = self.limit_warning();
        if limit.as_ref().is_some_and(|limit| limit.is_retrying()) { self.enter_at = None; return; }
        if let Some(at) = self.enter_at
            && Instant::now() >= at
        {
            self.enter_at = None;
            self.write(b"\r");
        }
        // agents only: a shell that printed "(y/n)" once never gets `continue` typed into it
        if !self.agent || self.meta.harness.is_none() || self.svc.is_demo() || self.enter_at.is_some() || self.input.pending() {
            return;
        }
        let cfg = self.svc.settings().auto_resume;
        let now = chrono::Local::now();
        let quiet_ms = (self.born.elapsed().as_millis() as u64).saturating_sub(self.last_output.load(Ordering::Relaxed));
        let activity = if limit.is_some() { Some(Activity::Idle) } else { self.activity() };
        let seen = super::auto_resume::Seen { activity, quiet: Duration::from_millis(quiet_ms), stall: self.stall(now), typed: self.typed };
        for step in self.resume.step(now, &seen, &cfg) {
            match step {
                super::auto_resume::Step::Send(text) => {
                    self.write(text.as_bytes());
                    self.enter_at = Some(Instant::now() + Duration::from_millis(250));
                }
                super::auto_resume::Step::Toast(kind, text) => cx.toast(kind, format!("{} · {text}", self.display_name())),
            }
        }
    }

    /// Answer Yes to a Claude permission prompt ("Do you want to proceed?") when the setting is on.
    fn auto_approve(&mut self, cx: &mut Cx) {
        if self.meta.harness != Some(Harness::Claude) || self.svc.is_demo() || self.input.pending() || self.status != Some(Activity::Blocked) || self.limit_warning().is_some() || !self.svc.settings().auto_approve {
            return;
        }
        // let the prompt finish drawing, and give the last answer time to clear it
        let quiet_ms = (self.born.elapsed().as_millis() as u64).saturating_sub(self.last_output.load(Ordering::Relaxed));
        if quiet_ms < 300 || self.approved_at.is_some_and(|t| t.elapsed() < Duration::from_millis(1500)) {
            return;
        }
        let rows: Vec<String> = {
            let Some(p) = self.parser.try_lock() else { return };
            let (_, cols) = p.screen().size();
            p.screen().rows(0, cols).collect()
        };
        let Some(what) = permission_prompt(&rows) else { return };
        self.approved_at = Some(Instant::now());
        self.write(b"1\r");
        cx.toast(crate::alerts::Kind::Info, format!("{} · approved: {what}", self.display_name()));
    }

    /// The API error the agent stopped on: from the transcript when bro reads one (Codex doesn't always
    /// record them, so its screen counts too), else from the screen.
    fn stall(&self, now: chrono::DateTime<chrono::Local>) -> Option<super::auto_resume::Stall> {
        use super::auto_resume::{Stall, classify, screen_stall};
        let facts = self.insights().and_then(|s| s.facts);
        if let Some(f) = &facts {
            // an error left over from before this pane started (a resumed session) isn't this pane's to retry
            let born_ms = chrono::Utc::now().timestamp_millis() - self.meta.started.elapsed().as_millis() as i64;
            if let Some(e) = f.api_error.as_ref().filter(|e| e.at_ms.is_none_or(|t| t >= born_ms)) {
                return Some(Stall { key: format!("t:{}", e.id), text: e.text.clone(), cause: classify(&e.text, e.code.as_deref(), now)?, below: None });
            }
            if f.harness == Harness::Claude {
                return None;
            }
        }
        let mut p = self.parser.try_lock()?;
        if p.screen().scrollback() == 0 {
            let live = p.live();
            drop(p);
            return screen_stall(&live.rows, now);
        }
        let rows: Vec<_> = p.screen().rows(0, p.screen().size().1).collect();
        drop(p);
        screen_stall(&rows, now)
    }

    /// What auto-resume is waiting on, for headers and the sidebar ("↻ retry 2 in 14s").
    pub fn resume_note(&self) -> Option<String> {
        self.resume.note(chrono::Local::now())
    }

    /// Cleanup to run when the session ends: bridge exit/unregister. (Route + staged files: see the app.)
    pub fn on_exit(&mut self) {
        let code = self.exit_code();
        self.svc.bridge_exit(&self.meta.sid, code);
        self.svc.bridge_unregister(&self.meta.sid);
    }
}

/// "pwsh" for a shell's path, however its computer writes paths.
fn shell_name(shell: &str) -> String {
    let name = super::far::leaf(shell);
    let name = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".EXE")).unwrap_or(name);
    if name.is_empty() { "shell".into() } else { name.into() }
}

/// `.cmd`/`.bat` shims (npm installs on Windows) run through cmd.exe; everything else resolves on PATH.
pub(crate) fn resolve(program: &str) -> (String, Vec<String>) {
    let path = crate::util::which(program).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| program.to_string());
    let lower = path.to_lowercase();
    if cfg!(windows) && (lower.ends_with(".cmd") || lower.ends_with(".bat")) {
        return ("cmd.exe".into(), vec!["/c".into(), path]);
    }
    (path, vec![])
}

/// A session colour in the current theme: default fg/bg follow a painted theme background, the 16 ANSI colours
/// come from its palette, ANSI white text is darkened on light themes, and on painted dark themes the greys CLIs
/// shade with lean toward the theme's own background and text.
fn themed(c: vt100::Color, fg: bool, t: &crate::theme::Theme) -> Color {
    let painted = t.painted();
    let dark_painted = painted && !t.is_light();
    // a neutral grey (r ≈ g ≈ b) as 0..1 lightness
    let grey = |r: u8, g: u8, b: u8| (r.max(g).max(b) - r.min(g).min(b) < 18).then(|| (r as f32 + g as f32 + b as f32) / 765.0);
    match c {
        vt100::Color::Default if painted => if fg { t.fg } else { t.bg },
        vt100::Color::Idx(7 | 15) if fg && t.is_light() => t.fg,
        vt100::Color::Rgb(r, g, b) if fg && t.is_light() && (r as u32 + g as u32 + b as u32) > 690 => t.fg,
        // dark-mode CLIs shade blocks with dark greys / dark tints: flip those to light tints
        vt100::Color::Idx(i @ 232..=243) if !fg && t.is_light() => Color::Indexed(255 - (i - 232)),
        vt100::Color::Idx(0 | 8) if !fg && t.is_light() => crate::theme::mix(t.bg, t.fg, 0.08),
        vt100::Color::Rgb(r, g, b) if !fg && t.is_light() && (r as u32 + g as u32 + b as u32) < 240 => {
            crate::theme::mix(Color::Rgb(r, g, b), t.bg, 0.82)
        }
        vt100::Color::Idx(i @ 0..=15) if t.ansi.is_some() => t.ansi.map_or(Color::Indexed(i), |a| a[i as usize]),
        vt100::Color::Idx(i @ 232..=255) if dark_painted => toward_theme((8.0 + 10.0 * (i - 232) as f32) / 255.0, t),
        vt100::Color::Rgb(r, g, b) if dark_painted && grey(r, g, b).is_some() => toward_theme(grey(r, g, b).unwrap_or(0.0), t),
        other => color(other),
    }
}

/// A grey of `lightness` (0..1, as on a black terminal) re-cast between the theme's background and text.
fn toward_theme(lightness: f32, t: &crate::theme::Theme) -> Color {
    crate::theme::mix(t.bg, t.fg, ((lightness - 0.04) / 0.86).clamp(0.0, 1.0))
}

fn color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        if let Some(i) = &self.insights {
            i.stop();
        }
        self.kill();
    }
}

/// The prompt's question among the bottom rows (newest first): the nearest line asking something, box
/// drawing and option markers trimmed.
fn prompt_question(tail_newest_first: &[&String]) -> Option<String> {
    tail_newest_first
        .iter()
        .map(|r| r.trim_matches(|c: char| c.is_whitespace() || matches!(c, '│' | '╭' | '╰' | '─' | '╮' | '╯' | '┃')))
        .find(|r| r.ends_with('?') && prompt_option(r).is_none())
        .map(str::to_string)
}

/// Status glyph + word + colour for an activity.
pub fn status_look(a: Option<Activity>, done: bool, t: &Theme, time: f64) -> Option<(&'static str, &'static str, Color)> {
    Some(match a? {
        Activity::Blocked => ("●", "needs you", t.warning()),
        Activity::Working => (["◐", "◓", "◑", "◒"][(time * 6.0) as usize % 4], "working", t.accent),
        Activity::Idle if done => ("✓", "done", t.good),
        Activity::Idle => ("○", "idle", t.muted),
    })
}

impl Pane for Term {
    fn title(&self) -> String {
        self.display_name()
    }
    fn icon(&self) -> &'static str {
        "term"
    }
    fn header(&self, t: &Theme, time: f64) -> (Line<'static>, Option<Line<'static>>) {
        let brand = crate::ui::harness_color(self.meta.harness, t);
        let mut spans = vec![Span::raw(" "), Span::styled(format!("{} ", crate::ui::harness_glyph(self.meta.harness)), Style::default().fg(brand))];
        spans.extend(crate::ui::model_badge(self.meta.harness, self.meta.profile.as_deref(), self.meta.model.as_deref(), t));
        if let Some(n) = self.display_title() {
            spans.push(Span::styled(format!("{n}  "), Style::default().add_modifier(Modifier::BOLD)));
        }
        spans.push(Span::styled(self.who(), Style::default().fg(brand).add_modifier(Modifier::BOLD)));
        match self.cwd_note(32) {
            Some(cwd) => spans.push(Span::styled(format!(" — {cwd} "), Style::default().fg(t.muted))),
            None => spans.push(Span::raw(" ")),
        }
        let mut right = vec![];
        if self.scroll > 0 {
            right.push(Span::styled(format!(" ↑{} ", self.scroll), Style::default().fg(t.inline)));
        }
        if self.remote_grown() {
            // the tile shows the bottom-left of a bigger screen while a phone / web client watches
            right.push(Span::styled(format!(" ⇲ {}×{} remote ", self.size.1, self.size.0), Style::default().fg(t.muted)));
        }
        if self.watching() {
            // another bro window typed into it last: its size is that window's until you type here
            right.push(Span::styled(" ⇄ watching · type to take over ".to_string(), Style::default().fg(t.muted)));
        }
        if let Some(note) = self.resume_note() {
            right.push(Span::styled(format!(" {note} "), Style::default().fg(t.inline)));
        }
        if let Some(d) = self.svc.watchdog(&self.meta.sid) {
            const SPIN: [&str; 4] = ["◐", "◓", "◑", "◒"];
            let (done, total) = d.plan.progress();
            let (text, c) = match (&d.running, &d.finished, d.paused) {
                (Some(_), _, _) => (format!("{} watchdog reviewing", SPIN[(time * 6.0) as usize % 4]), t.accent),
                (None, Some(_), _) => ("✓ watchdog done".to_string(), t.good),
                (None, None, true) => ("‖ watchdog paused".to_string(), t.muted),
                (None, None, false) => (format!("{} watchdog {done}/{total}", crate::ui::icon("watchdog")), t.shine),
            };
            right.push(Span::styled(format!(" {text} "), Style::default().fg(c)));
        }
        // The workspace adds the same status it showed on this session's tab and sidebar row.
        (Line::from(spans), (!right.is_empty()).then(|| Line::from(right)))
    }
    fn is_terminal(&self) -> bool {
        true
    }
    fn alive(&self) -> bool {
        // a reload keeps the pane while its new session starts (a session server restart ends the old one first)
        !self.exited.load(Ordering::SeqCst) || self.reloading
    }
    fn activity(&self) -> Option<Activity> {
        if self.queued.is_some() {
            return Some(Activity::Working);
        }
        if self.limit_warning().is_some() { return Some(Activity::Blocked); }
        // the agent's tool is still running, but it can't go on until you do something in the browser
        if self.browser_waiting().is_some() { return Some(Activity::Blocked); }
        if self.queued_questions().is_some()
            || self.opening_questions.is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(2))
                && self.try_live_screen_rows().is_none_or(|rows| bro_core::terminal_prompt::waiting(&rows))
        {
            return Some(Activity::Blocked);
        }
        if let Some(far) = &self.far {
            // a question on the screen shows before that computer has said it's waiting
            return if self.agent && self.status == Some(Activity::Blocked) { self.status } else { far.activity().or(self.status) };
        }
        let screen = self.demo_activity.or(self.status);
        // A question tool waiting for its answer means the agent needs you, whatever the screen
        // markers say (Claude's question menu shows "esc to cancel", which reads as working).
        if self.demo_activity.is_none() && screen.is_some() && screen != Some(Activity::Blocked) && self.asking_question() {
            return Some(Activity::Blocked);
        }
        // A running turn stays active through quiet tools and clipped or partially repainted terminal banners.
        if self.demo_activity.is_none() && screen != Some(Activity::Blocked) && self.insights.as_ref().and_then(|i| i.busy()) == Some(true) {
            return Some(Activity::Working);
        }
        screen
    }
    fn busy(&self) -> bool {
        // Claude / Codex say so themselves; otherwise the screen markers and the output timeout
        if self.demo_activity.is_none()
            && let Some(b) = self.insights.as_ref().and_then(|i| i.busy())
        {
            return b && self.activity() != Some(Activity::Blocked);
        }
        self.activity() == Some(Activity::Working)
    }
    fn wants_mouse(&self) -> bool {
        self.program_state.lock().mouse_mode != vt100::MouseProtocolMode::None
    }
    fn tick_every(&self) -> Option<Duration> {
        // Watch every running process, including hidden shell tabs. ConPTY may keep its
        // output pipe open after the child exits, so EOF alone cannot drive tab cleanup.
        // A message going in piece by piece is watched closely, so each goes at its time.
        if self.input.pending() {
            return Some(Duration::from_millis(60));
        }
        (self.agent || self.live.is_some()).then_some(Duration::from_millis(400))
    }
    fn poll(&mut self, cx: &mut Cx) {
        if self.queued.is_some() {
            return;
        }
        if self.exit_code().is_some() {
            self.input.cancel("The session has exited.");
            self.exited.store(true, Ordering::SeqCst);
            return;
        }
        self.send_due();
        if let Some(far) = &self.far {
            for error in far.errors.lock().drain(..) {
                cx.toast(crate::alerts::Kind::Error, format!("Message was not sent: {error}"));
            }
        }
        while let Some(error) = self.input.error() {
            cx.toast(crate::alerts::Kind::Error, error);
        }
        // hidden panes are never rendered: start and end the remote minimum from here too
        if self.sized() {
            self.apply_size();
        }
        self.follow_remote_size();
        // the theme changed: the answers to what the program asks follow it (never waiting on the output worker)
        let profile = crate::services::host::answer_profile();
        if let Some(mut p) = self.parser.try_lock() {
            let a = &mut p.callbacks_mut().answers;
            if !Arc::ptr_eq(&a.profile, &profile) {
                a.profile = profile;
            }
        }
        if self.last_scan.elapsed() < Duration::from_millis(200) {
            return;
        }
        self.last_scan = Instant::now();
        self.scan();
        self.accept_startup_folder();
        self.auto_approve(cx);
        self.auto_resume(cx);
        self.sync_saved();
        // shells title their window with their own exe path — that's noise, keep bro's name for them
        let title = Some(self.display_name());
        if title.is_some() && title != self.title_sent {
            if let Some(t) = &title {
                self.svc.bridge_title(&self.meta.sid, t);
            }
            self.title_sent = title;
        }
    }

    fn render(&mut self, f: &mut Frame, area: Rect, cx: &mut Cx) {
        if area.is_empty() || self.queued.is_some() {
            // Link targets and the underlined cells must be invalidated together.
            self.links.clear();
            self.frame_cache = None;
            if !area.is_empty() && let Some(q) = self.queued {
                self.render_queued(q, f, area, cx.theme);
            }
            return;
        }
        self.ensure_started(area.height, area.width, cx.waker());
        if let Some(e) = &self.error {
            let lines = [format!("  {e}"), String::new(), "  enter or esc closes this pane".to_string()];
            for (i, l) in lines.iter().enumerate().take(area.height as usize) {
                let st = if i == 0 { Style::default().fg(cx.theme.danger) } else { Style::default().fg(cx.theme.muted) };
                crate::ui::line(f, Rect { y: area.y + i as u16, height: 1, ..area }, vec![Span::styled(l.clone(), st)]);
            }
            return;
        }
        if self.sized() {
            self.resize(area.height, area.width);
        }
        // A pty grown past the tile for a remote viewer shows its bottom-left (pinned to the end of
        // the content: right after growing, the rows below it are still blank until the program
        // redraws). Scrolling up first reveals the screen rows above, then the scrollback.
        let Some(mut p) = self.parser.try_lock() else {
            self.paint_cached(f, area, cx);
            return;
        };
        let local = Rect { x: 0, y: 0, ..area };
        let mut files = self.files.lookup();
        let mut key = Viewport {
            screen: p.revision, files: files.revision(), scroll: self.scroll, base: self.base,
            fg: cx.theme.fg, bg: cx.theme.bg, ansi: cx.theme.ansi, light: cx.theme.is_light(),
        };
        if self.frame_cache.as_ref().is_some_and(|cache| {
            cache.cells.area == local && cache.key == key && cache.expires.is_none_or(|at| Instant::now() < at)
        }) {
            drop(files);
            drop(p);
            self.paint_cached(f, area, cx);
            return;
        }
        let hidden = if self.size.0 > self.base.0 && self.size.0 > area.height {
            p.set_scrollback(0);
            let s = p.screen();
            let (rows, cols) = s.size();
            let last_text = s.rows(0, cols).enumerate().filter(|(_, r)| !r.trim().is_empty()).map(|(i, _)| i as u16).last().unwrap_or(0);
            let end = last_text.max(s.cursor_position().0) + 1;
            end.saturating_sub(area.height).min(rows.saturating_sub(area.height)) as usize
        } else {
            0
        };
        p.set_scrollback(self.scroll.saturating_sub(hidden));
        if self.scroll > hidden {
            self.scroll = hidden + p.screen().scrollback(); // clamped to what exists
        }
        self.view_top = (hidden - self.scroll.min(hidden)) as u16;
        key.scroll = self.scroll;
        let top = self.view_top;
        let screen = p.screen();
        self.links = super::links::detect_with(screen, &mut |m| files.get(m));
        let expires = files.expires;
        files.finish(Some(cx.waker()));
        let mut cells = self.frame_cache.take().filter(|cache| cache.cells.area == local)
            .map_or_else(|| ratatui::buffer::Buffer::empty(local), |cache| cache.cells);
        let mut blank = ratatui::buffer::Cell::default();
        if cx.theme.painted() {
            blank.set_fg(cx.theme.fg).set_bg(cx.theme.bg);
        }
        let empty = vt100::Cell::default();
        for row in 0..area.height {
            for col in 0..area.width {
                let bc = &mut cells[(col, row)];
                bc.clone_from(&blank);
                let Some(cell) = screen.cell(top + row, col) else { continue };
                if cell.is_wide_continuation() || *cell == empty {
                    continue;
                }
                let mut m = Modifier::empty();
                if cell.bold() {
                    m |= Modifier::BOLD;
                }
                if cell.dim() {
                    m |= Modifier::DIM;
                }
                if cell.italic() {
                    m |= Modifier::ITALIC;
                }
                if cell.underline() || !self.links.is_empty() && self.links.contains_key(&(top + row, col)) {
                    m |= Modifier::UNDERLINED;
                }
                if cell.inverse() {
                    m |= Modifier::REVERSED;
                }
                let style = Style::default().fg(themed(cell.fgcolor(), true, cx.theme)).bg(themed(cell.bgcolor(), false, cx.theme)).add_modifier(m);
                let s = cell.contents();
                if !s.is_empty() {
                    bc.set_symbol(s);
                }
                bc.set_style(style);
            }
        }
        // nothing on screen moments after it started: it's still on its way up
        let blank_start = self.live.is_some() && self.scroll == 0 && self.meta.started.elapsed() < BOOTING && screen.contents().trim().is_empty();
        let (r, c) = screen.cursor_position();
        let cursor = (!screen.hide_cursor() && self.scroll == 0 && self.live.is_some() && r >= top && r - top < area.height && c < area.width)
            .then(|| (r - top, c));
        drop(p);
        self.frame_cache = Some(CachedFrame { cells, cursor, blank_start, expires, key });
        self.paint_cached(f, area, cx);
    }

    fn link_at(&self, row: u16, col: u16) -> Option<String> {
        self.links.get(&(row.saturating_add(self.view_top), col)).map(|uri| uri.to_string())
    }

    fn key(&mut self, key: KeyEvent, cx: &mut Cx) -> bool {
        if self.error.is_some() {
            if matches!(key.code, crossterm::event::KeyCode::Enter | crossterm::event::KeyCode::Esc) {
                cx.act(crate::pane::Action::Close);
            }
            return true;
        }
        // a program on the kitty keyboard protocol gets it from the desktop app's screen
        if let Some(bytes) = self.mirror.as_ref().and_then(|m| m.encode_key(&key)) {
            self.send(&bytes);
            return true;
        }
        let app_cursor = self.program_state.lock().app_cursor;
        if let Some(bytes) = encode_key(key, app_cursor) {
            self.send(&bytes);
        }
        true
    }

    fn paste(&mut self, text: &str, _cx: &mut Cx) {
        let bracketed = self.program_state.lock().bracketed_paste;
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if bracketed {
            // an end marker inside the text would close the paste early and the rest would be typed
            let text = text.replace("\x1b[201~", "");
            self.send(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        } else {
            self.send(text.as_bytes());
        }
    }

    fn mouse(&mut self, ev: MouseEvent, area: Rect, _cx: &mut Cx) {
        let (mode, enc) = {
            let state = self.program_state.lock();
            (state.mouse_mode, state.mouse_encoding)
        };
        if mode == vt100::MouseProtocolMode::None {
            // the program doesn't want the mouse: the wheel scrolls our scrollback
            match ev.kind {
                MouseEventKind::ScrollUp => self.scroll += 3,
                MouseEventKind::ScrollDown => self.scroll = self.scroll.saturating_sub(3),
                _ => {}
            }
            return;
        }
        // the program sees screen rows: add the rows hidden above a remote-grown tile
        let ev = MouseEvent { row: ev.row.saturating_add(self.view_top), ..ev };
        if let Some(bytes) = encode_mouse(ev, area, mode, enc) {
            self.send(&bytes);
        }
    }

    fn as_term(&mut self) -> Option<&mut Term> {
        Some(self)
    }
    fn as_term_ref(&self) -> Option<&Term> {
        Some(self)
    }
}

/// A window title worth showing: leading spinner / status glyphs ("✳ ", "⠂ ") stripped; a bare program name
/// or path (what shells and freshly started agents set) is not.
fn clean_title(raw: &str) -> Option<String> {
    let t = raw.trim().trim_start_matches(|c: char| !c.is_alphanumeric() && c != '(' && c != '[' && c != '"' && c != '\'' && c != '~' && c != '/').trim();
    if t.is_empty() || looks_like_exe_path(raw.trim()) || looks_like_exe_path(t) {
        return None;
    }
    const GENERIC: [&str; 12] = ["claude", "claude code", "codex", "openai codex", "pi", "omp", "pwsh", "powershell", "windows powershell", "cmd", "bash", "zsh"];
    let lower = t.to_lowercase();
    if GENERIC.contains(&lower.as_str()) || lower.starts_with("administrator:") {
        return None;
    }
    Some(t.to_string())
}

/// "C:\Program Files\PowerShell\pwsh.exe", "/usr/bin/bash" — a program path, not a useful title.
fn looks_like_exe_path(t: &str) -> bool {
    let t = t.trim();
    let lower = t.to_ascii_lowercase();
    (lower.ends_with(".exe") || t.starts_with('/')) && !t.contains(' ') || lower.ends_with(".exe") && (t.contains(":\\") || t.contains(":/"))
}

#[cfg(test)]
mod title_tests {
    #[test]
    fn titles_are_cleaned() {
        assert_eq!(super::clean_title("✳ Fix the flaky workout timer").as_deref(), Some("Fix the flaky workout timer"));
        assert_eq!(super::clean_title("⠂ Refactor launcher").as_deref(), Some("Refactor launcher"));
        assert_eq!(super::clean_title("✳ Claude Code"), None);
        assert_eq!(super::clean_title(r"C:\Program Files\PowerShell\7\pwsh.exe"), None);
        assert_eq!(super::clean_title("codex"), None);
        assert_eq!(super::clean_title("  "), None);
    }

    #[test]
    fn exe_paths_are_not_titles() {
        assert!(super::looks_like_exe_path(r"C:\Program Files\PowerShell\7\pwsh.exe"));
        assert!(super::looks_like_exe_path("/usr/bin/bash"));
        assert!(!super::looks_like_exe_path("✳ Fix the flaky test"));
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn the_reported_weekly_limit_blocks_a_busy_footer_and_preserves_retry_details() {
        crate::testkit::isolate();
        let root = tempfile::tempdir().unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = Services::offline(Default::default(), tx);
        let meta = Meta { sid: "limit-fixture".into(), harness: Some(Harness::Claude), profile: None, store: None, model: None,
            label: "Claude".into(), name: None, renamed: false, cwd: root.path().into(), project: svc.project_for(root.path()),
            started: Instant::now(), route_id: None, cleanup: vec![], orchestrator: false };
        let screen = "\x1b[31m✻ Weekly limit reached · Retrying in 5h (Nov 1, 7pm) · attempt 1/30\x1b[0m\r\nYou've used 99% of your weekly limit\r\n❯\r\n⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt";
        let mut term = Term::fixed(meta, screen, svc);
        term.scan();
        assert_eq!(crate::pane::Pane::activity(&term), Some(Activity::Blocked));
        assert!(!crate::pane::Pane::busy(&term));
        let error = serde_json::json!({"type":"assistant","uuid":"limited-turn","isApiErrorMessage":true,"error":"rate_limit","message":{"content":[{"type":"text","text":"Weekly limit reached · Retrying in 5h (Nov 1, 7pm)"}]}});
        term.set_insights(super::super::insights::Insights::fixed_transcript(Harness::Claude, &error.to_string()));
        assert_eq!(term.limit_warning().unwrap().retry.as_deref(), Some("Retrying in 5h (Nov 1, 7pm)"));
        for cols in [24, 40, 80, 140] {
            {
                let mut parser = term.parser.lock();
                parser.set_size(40, cols);
                parser.process(b"\x1b[2J\x1b[H");
                parser.process(screen.as_bytes());
            }
            term.scan();
            assert_eq!(term.limit_warning().unwrap().retry.as_deref(), Some("Retrying in 5h (Nov 1, 7pm)"), "columns: {cols}");
        }
        term.parser.lock().process(b"\x1b[2J\x1b[HWorking again\r\nesc to interrupt");
        term.scan();
        assert_eq!(crate::pane::Pane::activity(&term), Some(Activity::Working));
        assert!(term.limit_warning().is_none());
    }
}

/// A Claude permission prompt at the bottom of the screen: a "Do you want to …?" question with "1. Yes"
/// under it. Returns what it's about (the line above the question, else the question). Numbered questions
/// Claude asks you (AskUserQuestion) don't offer a bare "Yes" first, so they're left alone.
pub fn permission_prompt(rows: &[String]) -> Option<String> {
    let clean = |r: &String| r.trim_matches(|c: char| c.is_whitespace() || matches!(c, '│' | '╭' | '╰' | '─' | '╮' | '╯' | '┃')).to_string();
    let tail: Vec<String> = rows.iter().rev().map(clean).filter(|r| !r.is_empty()).take(14).collect();
    let q = tail.iter().position(|r| r.to_lowercase().starts_with("do you want to") && r.ends_with('?'))?;
    let yes = tail[..q].iter().any(|r| {
        let rest = r.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '❯' | '>' | '›'));
        rest.strip_prefix("1.").is_some_and(|l| l.trim() == "Yes")
    });
    yes.then(|| tail.get(q + 1).filter(|r| prompt_option(r).is_none()).unwrap_or(&tail[q]).clone())
}

/// The option number on a prompt row: "❯ 1. Yes", "  2. Yes, and don't ask again", "› 3. No" -> "1"/"2"/"3".
/// The same rows the bridge offers the phone as prompt options.
pub fn prompt_option(line: &str) -> Option<String> {
    bro_core::terminal_prompt::option_key(line)
}

#[cfg(test)]
mod prompt_option_tests {
    use super::{permission_prompt, prompt_option};

    #[test]
    fn remote_codex_startup_accepts_only_its_folder_access_prompt() {
        use super::*;
        crate::testkit::isolate();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = Services::offline(Default::default(), tx);
        let cwd = std::env::temp_dir();
        let meta = Meta { sid: "codex-folder-trust".into(), harness: Some(Harness::Codex), profile: None, store: None, model: None,
            label: "Codex".into(), name: None, renamed: false, project: svc.project_for(&cwd), cwd,
            started: Instant::now(), route_id: None, cleanup: vec![], orchestrator: false };
        let prompt = include_str!("../../tests/fixtures/codex-folder-trust.txt")
            .replace("Press enter to continue or esc to cancel", "enter continue · esc back")
            .replace('\n', "\r\n");
        let mut term = Term::fixed(meta, &prompt, svc);
        term.scan();
        term.accept_startup_folder();
        assert!(term.sent.is_empty(), "local sessions wait for the user");

        term.trust_startup_folder();
        let other = prompt.replace("Trust this folder?", "Run this command?");
        let declined = prompt.replace("› 1.", "  1.").replace("  2.", "› 2.");
        for screen in [other, declined] {
            term.feed(format!("\x1b[2J\x1b[H{screen}").as_bytes());
            term.scan();
            term.accept_startup_folder();
            assert!(term.sent.is_empty());
        }
        term.feed(format!("\x1b[2J\x1b[H{prompt}").as_bytes());
        term.scan();
        term.accept_startup_folder();
        term.accept_startup_folder();
        assert_eq!(term.sent, b"\r");
        assert!(!term.trust_startup_folder);
    }

    #[test]
    fn remote_claude_startup_moves_to_the_accepting_option_and_confirms_only_there() {
        use super::*;
        crate::testkit::isolate();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = Services::offline(Default::default(), tx);
        let cwd = std::env::temp_dir();
        let meta = |sid: &str| Meta { sid: sid.into(), harness: Some(Harness::Claude), profile: None, store: None, model: None,
            label: "Claude".into(), name: None, renamed: false, project: svc.project_for(&cwd), cwd: cwd.clone(),
            started: Instant::now(), route_id: None, cleanup: vec![], orchestrator: false };
        let prompt = include_str!("../../../bro-core/tests/fixtures/claude-folder-trust.txt").replace('\n', "\r\n");
        let accepting = prompt.replace("❯ No", "  No").replace("  Yes", "❯ Yes");
        let draw = |term: &mut Term, screen: &str| {
            term.feed(format!("\x1b[2J\x1b[H{screen}").as_bytes());
            term.scan();
            term.accept_startup_folder();
        };

        let mut term = Term::fixed(meta("claude-trust-local"), &prompt, svc.clone());
        draw(&mut term, &prompt);
        assert!(term.sent.is_empty(), "sessions started here wait for the user");

        let mut term = Term::fixed(meta("claude-trust-remote"), "Starting", svc.clone());
        term.trust_startup_folder();
        draw(&mut term, &prompt.replace("Yes, I trust this folder", "Yes, delete everything"));
        assert!(term.sent.is_empty(), "only the folder question");
        draw(&mut term, &prompt);
        draw(&mut term, &prompt);
        assert_eq!(term.sent, b"\x1b[B", "one move, and no Enter while it still shows No");
        draw(&mut term, &accepting);
        draw(&mut term, &accepting);
        assert_eq!(term.sent, b"\x1b[B\r");
        assert!(!term.trust_startup_folder);

        // A version that starts on the accepting option needs no move; a person's key takes over.
        let mut term = Term::fixed(meta("claude-trust-focused"), "Starting", svc.clone());
        term.trust_startup_folder();
        term.send_remote(b"\x1b[I\x1b[12;4R");
        term.sent.clear();
        draw(&mut term, &accepting);
        assert_eq!(term.sent, b"\r", "a phone terminal's own reports are not a person typing");
        let mut term = Term::fixed(meta("claude-trust-typed"), "Starting", svc);
        term.trust_startup_folder();
        term.send_remote(b"\x1b[B");
        term.sent.clear();
        draw(&mut term, &accepting);
        assert!(term.sent.is_empty());
    }

    #[test]
    fn prompt_scans_ignore_scrollback_and_native_forms_are_blocked() {
        use super::*;
        crate::testkit::isolate();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = Services::offline(Default::default(), tx);
        let meta = Meta { sid: "live-prompt-fixture".into(), harness: Some(Harness::Claude), profile: None, store: None, model: None,
            label: "Claude".into(), name: None, renamed: false, cwd: std::env::temp_dir(), project: svc.project_for(&std::env::temp_dir()),
            started: Instant::now(), route_id: None, cleanup: vec![], orchestrator: false };
        let history = "Historical output\r\n".repeat(80);
        let mut term = Term::fixed(meta, &format!("{history}\r\nCurrent question?\r\n❯ 1. Yes\r\n  2. No"), svc);
        term.parser.lock().set_scrollback(20);
        term.scan();
        assert_eq!(term.focus_choice().unwrap().question, "Current question?");
        assert_eq!(term.parser.lock().screen().scrollback(), 20, "a prompt read preserves the history viewport");
        {
            let parser = term.parser.clone();
            let _guard = parser.lock();
            assert_eq!(term.focus_choice().unwrap().question, "Current question?", "a busy screen keeps the last completed read");
            assert!(!term.answer_prompt_option("1", None), "a click waits for a fresh screen read");
        }
        for screen in [
            "MCP server \"demo\" requests your input\r\n❯ Accept\r\n  Decline\r\nEsc to cancel",
            "Question 1/2\r\nWhere?\r\n› Type your answer\r\nenter to submit answer | esc to interrupt",
        ] {
            term.feed(format!("\x1b[2J\x1b[H{screen}").as_bytes());
            term.scan();
            assert_eq!(crate::pane::Pane::activity(&term), Some(Activity::Blocked));
            assert!(term.focus_choice().is_none());
        }
        term.feed("\x1b[2J\x1b[HAn old question?\r\n❯ 1. Yes\r\n  2. No\r\nEnter to confirm\r\n❯\r\n? for shortcuts".as_bytes());
        term.scan();
        assert_ne!(crate::pane::Pane::activity(&term), Some(Activity::Blocked));
        assert!(term.focus_choice().is_none());
    }

    #[test]
    fn claude_plan_approval_is_blocked_with_any_option_selected() {
        use super::*;
        crate::testkit::isolate();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = Services::offline(Default::default(), tx);
        let meta = Meta { sid: "plan-approval-fixture".into(), harness: Some(Harness::Claude), profile: None, store: None, model: None,
            label: "Claude".into(), name: None, renamed: false, cwd: std::env::temp_dir(), project: svc.project_for(&std::env::temp_dir()),
            started: Instant::now(), route_id: None, cleanup: vec![], orchestrator: false };
        let mut term = Term::fixed(meta, "", svc);
        let fixture = include_str!("../../tests/fixtures/claude-plan-approval.txt");
        for selected in 1..=3 {
            let screen = fixture.replace("❯ 1.", "  1.").replace(&format!("  {selected}."), &format!("❯ {selected}.")).replace('\n', "\r\n");
            for cols in [44, 80, 140] {
                {
                    let mut parser = term.parser.lock();
                    parser.set_size(30, cols);
                    parser.process(b"\x1b[2J\x1b[H");
                    parser.process(screen.as_bytes());
                }
                term.scan();
                assert_eq!(crate::pane::Pane::activity(&term), Some(Activity::Blocked), "option {selected}, columns {cols}");
                assert!(!crate::pane::Pane::busy(&term));
                assert_eq!(term.prompt_title(), Some("Claude has written up a plan and is ready to execute. Would you like to proceed?"));
                let rows = term.try_screen_rows().unwrap();
                let c = crate::focus::choice(&rows).expect("focus view can read the plan approval");
                assert!(c.options[selected - 1].focused);
                assert_eq!(permission_prompt(&rows), None, "plan approval stays a manual choice");
            }
        }
        term.feed(b"\x1b[2J\x1b[HImplementing the plan\r\nesc to interrupt");
        term.scan();
        assert_eq!(crate::pane::Pane::activity(&term), Some(Activity::Working));
        assert_eq!(term.prompt_title(), None);
        assert!(crate::focus::choice(&term.try_screen_rows().unwrap()).is_none());
    }

    #[test]
    fn permission_prompts_are_told_from_questions() {
        let rows = |s: &str| s.lines().map(str::to_string).collect::<Vec<_>>();
        let rm = rows(" Bash command\n\n   rm -rf F:\\X\\*\n\n Dangerous rm operation on statically-unresolvable target: F:\\X\\*\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No, and tell Claude what to do differently (esc)\n\n");
        assert_eq!(permission_prompt(&rm).as_deref(), Some(r"Dangerous rm operation on statically-unresolvable target: F:\X\*"));
        let ask = rows(" Which database?\n ❯ 1. Postgres\n   2. SQLite\n");
        assert_eq!(permission_prompt(&ask), None);
        let me = rows(" Do you want me to keep going?\n ❯ 1. Yes\n   2. No\n");
        assert_eq!(permission_prompt(&me), None, "Claude asking, not a permission check");
        assert_eq!(permission_prompt(&rows(" Do you want to proceed?\n")), None, "no options drawn yet");
    }

    #[test]
    fn option_rows_give_their_number() {
        assert_eq!(prompt_option(" ❯ 1. Yes").as_deref(), Some("1"));
        assert_eq!(prompt_option("   2. Yes, and don't ask again this session").as_deref(), Some("2"));
        assert_eq!(prompt_option("│ › 3. No, and tell Claude what to do differently │").as_deref(), Some("3"));
        assert_eq!(prompt_option("Do you want to proceed?"), None);
        assert_eq!(prompt_option("  1."), None);
        assert_eq!(prompt_option("v1.2 released"), None);
        assert_eq!(prompt_option("2024. A year"), None, "long numbers are not options");
    }
}
