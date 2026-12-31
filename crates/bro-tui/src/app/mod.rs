//! The workspace: tabs of split panes, the project sidebar, overlays, and the event loop.
//!
//! Event-driven (oriel's loop): sleep until input, pane output, a service update or the next deadline a
//! visible pane / animation asked for; coalesce bursts for ~12 ms; redraw once.
//!
//! Split by concern: `input` (keys), `commands` (what actions do), `mouse`, `draw` (+ `side_view`,
//! `welcome`), `sessions` (launch results, bridge commands, agent tracking), `overlays`.

mod alt_hints;
mod browser_handoff;
mod commands;
mod draw;
mod asks;
pub(crate) mod far;
mod files;
pub(crate) mod focus;
pub(crate) mod dictation;
/// The desktop app (`bro gui`): this workspace drawn on the GPU.
#[cfg(feature = "gui")]
pub(crate) mod gui;
mod history;
pub(crate) mod hosting;
mod input;
pub(crate) mod insights;
pub(crate) mod inbox_store;
mod menu;
mod mouse;
mod overlays;
mod project_tabs;
mod screensaver;
mod session_list;
mod sessions;
mod side_view;
pub(crate) mod switcher;
mod teams;
mod theme_editor;
pub(crate) mod tips;
mod voice;
mod watchdogs;
mod welcome;

use crate::alerts::{Kind, Toasts};
use crate::keymap::Keymap;
use crate::layout::{Dir, Node, PaneId};
use crate::pane::{Action, Activity, Cx, Event, Pane, Place};
use crate::recents::Recent;
use crate::services::Services;
use crate::sidebar::SideState;
use crate::theme::{self, Theme};
use crate::ui;
use ratatui::{
    DefaultTerminal,
    layout::{Position, Rect},
};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// What moves by the clock (a working agent's spinner, a pulse, a caret) draws at most this often, and so does
/// output from a session on screen that doesn't have the keyboard. The session that has it, and whatever you do,
/// draw at once: with a dozen agents busy, the window would otherwise redraw at the display's full rate all the time.
const AMBIENT: Duration = Duration::from_millis(33);
/// Output from a session that isn't on screen (only its sidebar row can change) draws at most this often.
const OFFSCREEN: Duration = Duration::from_millis(250);

/// When a pane's output has to be on screen, the last frame having been drawn at `drawn_at`: None for at once (the
/// session with the keyboard, or nothing drawn for a while), else [`AMBIENT`] after that frame ([`OFFSCREEN`] for a
/// session not on screen).
fn redraw_due(focused: bool, on_screen: bool, drawn_at: Instant, now: Instant) -> Option<Instant> {
    if focused {
        return None;
    }
    let at = drawn_at + if on_screen { AMBIENT } else { OFFSCREEN };
    (at > now).then_some(at)
}

/// The background bro stops after this long with no session running (unless bro starts at sign-in).
const BACKGROUND_IDLE: Duration = Duration::from_secs(10 * 60);

pub use overlays::Overlay;

/// One tab: a split tree of panes.
pub(crate) struct Tab {
    pub root: Node,
    pub focus: PaneId,
    pub zoom: bool,
}

/// A mouse selection inside one pane.
#[derive(Clone, Copy)]
pub(crate) struct Sel {
    pub pane: PaneId,
    pub area: Rect,
    pub a: Position,
    pub b: Position,
    pub active: bool,
}

impl Sel {
    /// start and end in reading order
    fn ordered(&self) -> (Position, Position) {
        if (self.a.y, self.a.x) <= (self.b.y, self.b.x) { (self.a, self.b) } else { (self.b, self.a) }
    }
    fn contains(&self, x: u16, y: u16) -> bool {
        let (s, e) = self.ordered();
        if y < s.y || y > e.y || x < self.area.x || x >= self.area.right() {
            return false;
        }
        !(y == s.y && x < s.x) && !(y == e.y && x > e.x)
    }
}

/// Clickable things in the sidebar.
#[derive(Clone, Debug)]
pub(crate) enum SideHit {
    /// index into the current sidebar rows
    Row(usize),
    Usage,
    /// Start a session from a harness total or a specific usage account.
    LaunchUsage(bro_core::Harness, Option<String>),
    UsageToggle,
    /// the ⓘ on "usage left": token stats
    Stats,
    /// the × on a running session's row
    Close(PaneId),
    /// the × on what a session asks: put that away
    Dismiss(PaneId),
    /// "Dismiss all" over what needs you
    DismissAll,
    /// the agent team under a session's row: its team board
    Team(PaneId),
    /// the × on a project row: (root, running sessions)
    CloseProject(std::path::PathBuf, usize),
    /// the disclosure arrow beside the Claude usage total
    Fable,
    /// the session counter over proxy and phone: every session
    Sessions,
    Proxy,
    Bridge,
    /// the new-session strip's gear: the settings view
    Settings,
    Tasks,
    /// the new-session strip's icons: claude / codex, or a terminal (None)
    Quick(Option<bro_core::Harness>),
    /// the new-session strip's "+" and key hint: the launcher
    Launcher,
    Continue,
    TileAll,
    SessionLayout,
    /// how far back All sessions looks
    Within(bro_core::config::Recency),
    /// All sessions as a list, tiled or in one column
    SessionsAs(bro_core::config::SessionsView),
    Minimized,
    /// the window's sidebar's Recent heading: open or fold the projects with no session running
    Recent,
    /// a scope in the window's sidebar: every session, or the orchestrators (a project is its row)
    Scope(project_tabs::StripTab),
    /// the session tabs over the sessions
    Strip(project_tabs::StripHit),
}

/// Startup options.
#[derive(Clone, Copy, Default)]
pub struct Opts {
    /// `bro --demo`: open the demo sessions
    pub demo: bool,
    /// demo sessions are fixed transcripts instead of shells (snapshots)
    pub fixed_demo: bool,
    /// read ~/.bro/v2-recents.json
    pub load_recents: bool,
}

/// The app.
pub struct App {
    pub(crate) panes: HashMap<PaneId, Box<dyn Pane>>,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) cur: usize,
    next_id: PaneId,
    /// launch order per pane (sidebar grouping)
    seqs: HashMap<PaneId, u64>,
    pub(crate) theme: Theme,
    pub(crate) theme_editor: Option<crate::theme::editor::Editor>,
    pub(crate) keymap: Keymap,
    pub(crate) svc: Services,
    tx: Sender<Event>,
    pub(crate) toasts: Toasts,
    pub(crate) prefix_armed: bool,
    pub(crate) menu: menu::Menu,
    pub(crate) overlay: Overlay,
    quit: bool,
    start: Instant,
    last_tick: HashMap<PaneId, Instant>,
    // geometry from the last draw, for the mouse
    inner: Vec<(PaneId, Rect)>,
    outer: Vec<(PaneId, Rect)>,
    body: Rect,
    side_hits: Vec<(Rect, SideHit)>,
    pane_close: Vec<(Rect, PaneId)>,
    pane_minimize: Vec<(Rect, PaneId)>,
    drag: Option<(Vec<bool>, Dir, Rect)>,
    side_area: Rect,
    side_drag: bool,
    sidebar_width: Option<u16>,
    side_edge_click: Option<Instant>,
    sel: Option<Sel>,
    copy_pending: bool,
    /// Cancel a delayed clipboard read when the user changes the input target.
    clipboard_request: Option<Instant>,
    hover: Position,
    last_click: Option<(Instant, u16, u16)>,
    /// The confirmation dialog's buttons as last drawn: (area, is_yes).
    confirm_hits: Vec<(Rect, bool)>,
    /// The last left click bro kept for itself on a pane, for double-click to full screen.
    last_pane_click: Option<(Instant, PaneId, Position)>,
    /// Open only on release at the same cell, so dragging a link still selects text.
    link_press: Option<(PaneId, Position, String)>,
    /// The file an agent last opened with `bro open` (prefix f).
    last_opened: Option<files::Opened>,
    // sidebar
    pub(crate) sidebar: bool,
    pub(crate) side_focus: bool,
    /// sidebar usage block: every profile (true) or the Claude / Codex totals
    pub(crate) usage_expanded: bool,
    /// the Fable line under the Claude usage total
    pub(crate) show_fable: bool,
    pub(crate) side_sel: usize,
    pub(crate) side: SideState,
    pub(crate) side_filtering: bool,
    pub(crate) renaming: Option<(PaneId, String)>,
    side_scroll: usize,
    /// Wheel scrolling holds its viewport until the next keyboard navigation.
    side_manual_scroll: bool,
    /// when the sidebar last scrolled or its selection moved (the scrollbar shows for a moment)
    pub(crate) side_nav_at: Option<Instant>,
    /// `side_scroll` as last drawn, to notice scrolling that wasn't a key or the wheel
    side_drawn_scroll: usize,
    /// the scrollbar thumb as last drawn (empty when hidden)
    side_thumb: Rect,
    // agents
    agent_state: HashMap<PaneId, Activity>,
    /// resumes picked together, launching one at a time
    resume_queue: sessions::ResumeQueue,
    pub(crate) done: HashSet<PaneId>,
    /// per agent pane: attention state, what the bridge was told, recap attempts
    tracks: HashMap<PaneId, insights::Track>,
    /// the sidebar's second line per agent pane (`⏸ why it waits` / `↳ recap`)
    pub(crate) notes: HashMap<PaneId, String>,
    /// what sessions asked that you put away
    dismissed: asks::Dismissed,
    /// generated `/recap`s: one at a time
    pub(crate) recaps: insights::Recaps,
    pub(crate) recents: Vec<Recent>,
    /// archived earlier sessions (hidden from the sidebar)
    sidebar_cache: std::cell::RefCell<sessions::SidebarCache>,
    pub(crate) archive: crate::archive::Archive,
    /// write ~/.bro files (off in demo and tests)
    pub(crate) persist: bool,
    /// a second bro beside a running one (the desktop app with `--new`): the orchestrator is that bro's, so this
    /// one neither starts one nor touches its saved state
    pub(crate) guest: bool,
    /// The startup look at whether to open the setup guide has happened.
    setup_offered: bool,
    /// the projects in the sidebar (you open them; ~/.bro/v2-projects.json)
    pub(crate) open_projects: crate::projects::OpenProjects,
    /// the project new sessions start in (last one you picked in the sidebar or worked in)
    pub(crate) cur_project: Option<std::path::PathBuf>,
    /// the pane focus was on when `cur_project` last followed it
    last_focus: Option<PaneId>,
    /// when the Tasks view's project choices were last rebuilt
    task_choices_at: Option<Instant>,
    /// sessions shown together (shift+click in the sidebar); 2+ = stacked view
    pub(crate) stack: Vec<PaneId>,
    pub(crate) stack_focus: Option<PaneId>,
    /// Keep newly opened sessions in the all-sessions grid.
    tile_all: bool,
    /// One column with just the focused session open for input.
    full_width: bool,
    /// When you last opened a session here, or went to one the time filter had left out: that counts as using it.
    touched: HashMap<PaneId, Instant>,
    /// Sessions kept out of the grid while minimized sessions are hidden.
    minimized: Vec<PaneId>,
    /// Show minimized sessions in the full grid without restoring their state.
    show_minimized: bool,
    /// The grid shows only this project's sessions (click a project in the sidebar). Only set with `tile_all`.
    pub(crate) tile_project: Option<String>,
    /// The session tabs as last drawn (height 0 while nothing is open).
    pub(crate) strip: Rect,
    /// The live sessions' time filter and view switch as last drawn in the terminal (height 0 when they're not there).
    live_bar: Rect,
    /// The scope (every session, the orchestrators, a project) whose grid or lone session showed in the last draw.
    pub(crate) drawn_tab: Option<project_tabs::StripTab>,
    /// What the sidebar picked and the session tabs list: every session, the orchestrators, or one project.
    pub(crate) scope: project_tabs::StripTab,
    /// The session tabs have the keyboard (alt+b without a sidebar): the selected tab.
    pub(crate) strip_sel: Option<usize>,
    /// When the wheel last switched tabs (a trackpad's burst switches once).
    strip_wheel: Option<Instant>,
    /// How far along the session tabs are scrolled, when they're more than fit and the setting scrolls them.
    pub(crate) strip_scroll: project_tabs::StripScroll,
    /// The scope showing now and the one before it, for the last-tab key.
    tab_now: Option<project_tabs::StripTab>,
    pub(crate) tab_before: Option<project_tabs::StripTab>,
    /// Held tile edges belong to the grid they were dragged in: the others' wait here.
    saved_locks: HashMap<Option<project_tabs::StripTab>, Vec<crate::priority::Lock>>,
    lock_scope: Option<project_tabs::StripTab>,
    stack_zoom: bool,
    /// The session ctrl+click grew to a working size (until ctrl+clicked again or focus moves on).
    pub(crate) priority: Option<PaneId>,
    /// Sessions turned over (alt+double-click) or turning: the back says what each is working on
    pub(crate) flips: HashMap<PaneId, crate::card::Flip>,
    /// Focus mode (the desktop app): agent sessions as their conversation, with a reply box each
    pub(crate) focus: crate::focus::Focus,
    pub(crate) dictation: dictation::ComposerDictation,
    /// When alt went down on its own: key hints show once it's been held a moment
    pub(crate) alt_down: Option<Instant>,
    /// Whether the dev servers sessions mention are listening (checked off the UI thread)
    pub(crate) probe: crate::devprobe::Probe,
    /// The links and files on turned-over cards as last drawn: click one to open it
    card_links: Vec<(Rect, PaneId, String)>,
    /// Your last key, click, scroll or mouse move (the summary screensaver counts from it)
    pub(crate) last_input: Instant,
    /// The cards the summary screensaver turned over: the next touch turns them back
    pub(crate) saver: Vec<PaneId>,
    /// The welcome screen's "Did you know?" tips: which one shows and since when
    pub(crate) tips: tips::Tips,
    /// The terminal UI's tip as last drawn: its arrows (-1 back, 1 on) and the tip itself (0)
    tip_hits: Vec<(Rect, i32)>,
    /// The priority grow changed the layout in the last draw (the split dividers aren't where the tree says).
    grown: bool,
    /// Tile edges you dragged in the tiled view: each holds where you left it as the tiles change around it
    /// (double-click one to let it go).
    pub(crate) locks: Vec<crate::priority::Lock>,
    /// The tile edge being dragged: (pane, axis, far side, the edge's offset from the grab).
    tile_drag: Option<(PaneId, usize, bool, i32)>,
    /// The project regions of the tiled view as last drawn, (region, framed), to tell which tile edges are one cut.
    tile_regions: Vec<(Rect, bool)>,
    /// back/forward through the sessions you looked at (mouse back/forward buttons)
    history: history::History,
    /// The session the list of every session last opened, with the list's filter and search as you left them:
    /// while it's the one on screen its tabs lead with a way back to the list.
    list_left: Option<(PaneId, crate::session_list::Filter, String)>,
    /// per watched session: when its watchdog should wake
    pub(crate) watch: HashMap<PaneId, crate::watchdog::Trigger>,
    /// Launches in flight, keyed by project (or the root Orchestrator), so scopes start independently.
    pub(crate) orchestrator_pending: HashMap<String, Instant>,
    /// bro is shutting down: sessions closing now weren't closed by you (the orchestrator is kept for next time).
    quitting: bool,
    /// Panes held open while the session server restarts, and how each comes back (see [`hosting`]).
    comebacks: Vec<(PaneId, hosting::Comeback)>,
    /// Another bro took over the session server: this one quits, leaving the sessions running.
    pub(crate) taken_over: bool,
    /// Another computer is on screen: how many of this one's sessions need you (while the switcher is open).
    pub(crate) waiting_at_home: usize,
    /// Sessions left running in the session server when bro quit.
    pub(crate) left_running: usize,
    /// Quitting handed the sessions to the background bro.
    pub(crate) left_to_background: bool,
    /// This is the background bro: no session is on a screen here.
    pub(crate) headless: bool,
    /// Sessions a server that stopped unasked left, while bro asks whether to bring them back.
    lost: Vec<bro_host::SessionInfo>,
    /// Hosted panes held open while the connection to the server is picked up again.
    held: Vec<PaneId>,
    /// push-to-talk messages on their way to the orchestrator, and spoken requests awaiting its answer
    voice: voice::VoiceRoute,
    browser_handoffs: browser_handoff::State,
    term_focused: bool,
    opts: Opts,
    _theme_watcher: Option<notify::RecommendedWatcher>,
    /// the loop pass being timed (slow ones go to `~/.bro/v2-perf.log`)
    perf: crate::perf::Pass,
    /// This workspace is on another computer.
    pub(crate) far: Option<far::Side>,
}

impl App {
    pub fn new(svc: Services, tx: Sender<Event>, opts: Opts) -> App {
        let settings = svc.settings();
        let theme = theme::get(&settings.theme);
        ui::NERD.store(settings.nerd_font && std::env::var_os("BRO_PLAIN").is_none(), std::sync::atomic::Ordering::Relaxed);
        let keymap = Keymap::new(&settings.prefix, &settings.keys);
        let away = svc.is_away();
        let mut app = App {
            panes: HashMap::new(),
            tabs: vec![],
            cur: 0,
            next_id: 1,
            seqs: HashMap::new(),
            theme,
            theme_editor: None,
            keymap,
            svc,
            tx: tx.clone(),
            toasts: Toasts::default(),
            prefix_armed: false,
            menu: menu::Menu::default(),
            overlay: Overlay::None,
            quit: false,
            start: Instant::now(),
            last_tick: HashMap::new(),
            inner: vec![],
            outer: vec![],
            body: Rect::default(),
            side_hits: vec![],
            pane_close: vec![],
            pane_minimize: vec![],
            drag: None,
            side_area: Rect::default(),
            side_drag: false,
            sidebar_width: settings.sidebar_width,
            side_edge_click: None,
            sel: None,
            copy_pending: false,
            clipboard_request: None,
            hover: Position { x: u16::MAX, y: u16::MAX },
            last_click: None,
            last_pane_click: None,
            confirm_hits: vec![],
            link_press: None,
            last_opened: None,
            sidebar: true,
            side_focus: false,
            usage_expanded: settings.usage_expanded,
            show_fable: false,
            side_sel: 0,
            side: SideState::default(),
            side_filtering: false,
            renaming: None,
            side_scroll: 0,
            side_manual_scroll: false,
            side_nav_at: None,
            side_drawn_scroll: 0,
            side_thumb: Rect::default(),
            agent_state: HashMap::new(),
            resume_queue: Default::default(),
            done: HashSet::new(),
            tracks: HashMap::new(),
            notes: HashMap::new(),
            dismissed: if opts.load_recents { asks::Dismissed::load() } else { Default::default() },
            recaps: insights::Recaps::default(),
            recents: if opts.load_recents { crate::recents::load() } else { vec![] },
            sidebar_cache: Default::default(),
            archive: if opts.load_recents { crate::archive::Archive::load() } else { Default::default() },
            persist: opts.load_recents,
            guest: false,
            setup_offered: false,
            open_projects: if opts.load_recents { crate::projects::OpenProjects::load() } else { Default::default() },
            cur_project: None,
            last_focus: None,
            task_choices_at: None,
            stack: vec![],
            stack_focus: None,
            tile_all: false,
            full_width: false,
            touched: HashMap::new(),
            minimized: vec![],
            show_minimized: false,
            tile_project: None,
            strip: Rect::default(),
            live_bar: Rect::default(),
            drawn_tab: None,
            scope: project_tabs::StripTab::All,
            strip_sel: None,
            strip_wheel: None,
            strip_scroll: Default::default(),
            tab_now: None,
            tab_before: None,
            saved_locks: HashMap::new(),
            lock_scope: None,
            stack_zoom: false,
            priority: None,
            grown: false,
            locks: vec![],
            tile_drag: None,
            tile_regions: vec![],
            history: Default::default(),
            list_left: None,
            watch: HashMap::new(),
            orchestrator_pending: HashMap::new(),
            quitting: false,
            comebacks: vec![],
            taken_over: false,
            waiting_at_home: 0,
            left_running: 0,
            left_to_background: false,
            headless: false,
            lost: vec![],
            held: vec![],
            voice: Default::default(),
            browser_handoffs: Default::default(),
            term_focused: true,
            opts,
            _theme_watcher: None,
            perf: Default::default(),
            flips: HashMap::new(),
            focus: crate::focus::Focus {
                quips: if opts.demo || cfg!(test) { crate::quips::Library::default() } else { crate::quips::Library::load(crate::quips::path()) },
                ..crate::focus::Focus::default()
            },
            dictation: dictation::ComposerDictation::default(),
            alt_down: None,
            far: None,
            // (what a session on another computer calls localhost is that computer)
            probe: if cfg!(test) || away { Default::default() } else { crate::devprobe::Probe::start(tx.clone()) },
            card_links: vec![],
            last_input: Instant::now(),
            saver: vec![],
            tips: tips::Tips::start(opts.demo),
            tip_hits: vec![],
        };
        app.seed_projects();
        let t2 = tx.clone();
        // (this computer's own workspace watches for the whole window)
        if !app.svc.is_away() {
            app._theme_watcher = theme::watch(move || {
                let _ = t2.send(Event::ThemeFilesChanged);
            });
        }
        for e in app.keymap.errors.clone() {
            app.toast(Kind::Error, e);
        }
        if opts.demo {
            if std::env::var_os("BRO_SHOWCASE").is_some() {
                app.open_showcase();
            } else {
                app.open_demo_sessions();
            }
        }
        app
    }

    // ------------------------------------------------------------------ panes & tabs

    fn add(&mut self, p: Box<dyn Pane>) -> PaneId {
        let id = self.next_id;
        self.next_id += 1;
        self.seqs.insert(id, id);
        self.panes.insert(id, p);
        id
    }

    pub(crate) fn new_tab(&mut self, p: Box<dyn Pane>) -> PaneId {
        let id = self.add(p);
        self.tabs.push(Tab { root: Node::Leaf(id), focus: id, zoom: false });
        self.cur = self.tabs.len() - 1;
        self.include_in_tiles(id);
        id
    }

    /// The focused pane, if any tab is open.
    pub(crate) fn focused(&self) -> Option<PaneId> {
        if self.stacked() {
            return self.stack_focus.filter(|f| self.stack.contains(f)).or_else(|| self.stack.first().copied());
        }
        self.tabs.get(self.cur).map(|t| t.focus)
    }

    /// Showing several sessions at once (shift+click in the sidebar).
    pub(crate) fn stacked(&self) -> bool {
        self.tile_all || self.stack.len() >= 2
    }

    fn clear_stack(&mut self) {
        self.full_width = false;
        self.stack.clear();
        self.stack_focus = None;
        self.stack_zoom = false;
        self.tile_all = false;
        self.tile_project = None;
        self.minimized.clear();
        self.show_minimized = false;
    }

    /// Live sessions in sidebar order: one project's, or all of them the time filter leaves.
    fn tile_ids(&self, project: Option<&str>) -> Vec<PaneId> {
        self.tile_ids_in(&self.sidebar_model(), project)
    }

    fn tile_ids_in(&self, model: &sessions::SidebarModel, project: Option<&str>) -> Vec<PaneId> {
        let within = if project.is_none() { self.within() } else { Default::default() };
        let now_ms = crate::util::now_ms();
        model.ordered()
            .filter(|l| match project {
                Some(crate::panes::term::ORCHESTRATOR_KEY) => l.orchestrator,
                Some(key) => l.project_key == key,
                None => true,
            })
            .filter(|l| self.show_minimized || !self.minimized.contains(&l.pane))
            .filter(|l| within == Default::default() || within.admits(self.used_secs(l, now_ms)))
            .map(|l| l.pane)
            .collect()
    }

    /// Rebuild the grid after changing which sessions are in it.
    fn retile(&mut self, preferred: Option<PaneId>) {
        self.stack = self.tile_ids(self.tile_project.as_deref());
        self.stack_focus = preferred.filter(|id| self.stack.contains(id))
            .or_else(|| self.stack_focus.filter(|id| self.stack.contains(id)))
            .or_else(|| self.stack.first().copied());
        self.stack_zoom = false;
    }

    fn minimize_pane(&mut self, id: PaneId) {
        if !self.tile_all || !self.panes.get(&id).is_some_and(|p| p.is_terminal()) {
            return;
        }
        if self.minimized.contains(&id) {
            self.minimized.retain(|pane| *pane != id);
        } else {
            // A new minimization hides the newest session and releases the earlier ones.
            if self.show_minimized {
                self.minimized.clear();
                self.show_minimized = false;
            }
            self.minimized.push(id);
        }
        self.retile(Some(id));
        self.sel = None;
        self.leave_sidebar();
        self.last_pane_click = None;
    }

    fn toggle_minimized_visibility(&mut self) {
        if self.tile_all {
            self.show_minimized = !self.show_minimized;
            self.retile(None);
        }
    }

    fn include_in_tiles(&mut self, id: PaneId) {
        if self.tile_all && self.panes.get(&id).is_some_and(|p| p.is_terminal()) {
            let mut ids = self.tile_ids(self.tile_project.as_deref());
            if !ids.contains(&id) && self.tile_project.is_none() {
                // one the time filter would leave out: you just opened it
                self.touched.insert(id, Instant::now());
                ids = self.tile_ids(None);
            }
            if !ids.contains(&id) {
                // a session in another project: its own project's grid
                self.tile_project = self.panes.get(&id).and_then(|p| p.as_term_ref()).map(|t| t.meta.project.key.clone());
                ids = self.tile_ids(self.tile_project.as_deref());
            }
            self.stack = ids;
            self.stack_focus = Some(id);
            self.stack_zoom = false;
        } else {
            self.clear_stack();
        }
    }

    fn toggle_tiles(&mut self) {
        let focus = self.focused();
        if self.tile_all && self.tile_project.is_none() {
            self.clear_stack();
            if let Some(id) = focus {
                self.focus_pane(id);
            }
        } else {
            // from one session or one project's grid: every session
            let ids = self.tile_ids(None);
            if ids.len() < 2 && self.minimized.is_empty() && self.older_sessions().is_empty() {
                self.toast(Kind::Info, "open two sessions to tile them");
                return;
            }
            self.stack_focus = focus.filter(|id| ids.contains(id)).or_else(|| ids.first().copied());
            self.stack = ids;
            self.tile_all = true;
            self.tile_project = None;
            self.stack_zoom = false;
        }
        self.leave_sidebar();
    }

    /// Click / ⏎ on a project: tile only its sessions; again: back to every session.
    pub(crate) fn toggle_project_tiles(&mut self, key: &str) {
        if self.showing_tab() == Some(project_tabs::StripTab::Project(key.to_string())) {
            self.toggle_tiles();
            return;
        }
        self.show_project_tiles(key, None);
    }

    /// Show `key`'s sessions: tiled when there are two or more (or a grid already shows), else its one session
    /// on its own. `focus` (else the focused one, if it's there) takes the focus. False when none can show.
    pub(crate) fn show_project_tiles(&mut self, key: &str, focus: Option<PaneId>) -> bool {
        let ids = self.tile_ids(Some(key));
        let Some(&first) = ids.first() else {
            let of_key = |id: &PaneId| self.panes.get(id).and_then(|p| p.as_term_ref()).is_some_and(|t| t.meta.project.key == key);
            if let Some(name) = self.minimized.iter().find(|id| of_key(id)).and_then(|id| self.panes.get(id)).and_then(|p| p.as_term_ref()).map(|t| t.meta.project.name.clone()) {
                self.toast(Kind::Info, format!("every {name} session is minimized · ▸ minimized shows them"));
            }
            return false;
        };
        let focus = focus.filter(|id| ids.contains(id)).or_else(|| self.focused().filter(|id| ids.contains(id))).unwrap_or(first);
        if ids.len() >= 2 || self.tile_all || self.panes.get(&first).and_then(|p| p.as_term_ref()).is_some_and(|t| t.meta.orchestrator) {
            self.stack = ids;
            self.stack_focus = Some(focus);
            self.stack_zoom = false;
            self.tile_all = true;
            self.tile_project = Some(key.to_string());
        } else {
            self.clear_stack();
            self.focus_pane(focus);
        }
        self.leave_sidebar();
        true
    }

    /// shift+click / shift+⏎ on a session: add it to the stacked view, or take it out again.
    pub(crate) fn toggle_stack(&mut self, id: PaneId) {
        if !self.panes.contains_key(&id) {
            return;
        }
        self.tile_all = false;
        self.tile_project = None;
        self.minimized.clear();
        self.show_minimized = false;
        self.stack_zoom = false;
        if self.stack.is_empty()
            && let Some(cur) = self.focused()
            && cur != id
            && self.panes.get(&cur).is_some_and(|p| p.is_terminal())
        {
            self.stack.push(cur);
        }
        if let Some(i) = self.stack.iter().position(|x| *x == id) {
            self.stack.remove(i);
            if self.stack_focus == Some(id) {
                self.stack_focus = self.stack.last().copied();
            }
        } else {
            self.stack.push(id);
            self.stack_focus = Some(id);
        }
        if self.stack.len() < 2 {
            let rest = self.stack.pop();
            self.stack_focus = None;
            if let Some(r) = rest.or(Some(id)).filter(|r| self.panes.contains_key(r)) {
                self.focus_pane(r);
            }
        }
        self.leave_sidebar();
    }

    /// Open a pane at `place` relative to the focused pane; returns its id.
    pub(crate) fn open(&mut self, p: Box<dyn Pane>, place: Place) -> PaneId {
        if place != Place::Behind {
            // (its id: a session resumed from days ago is one you're using now)
            self.touched.insert(self.next_id, Instant::now());
        }
        let Some(from) = self.focused() else { return self.new_tab(p) };
        let dir = match place {
            Place::Tab => return self.new_tab(p),
            Place::Behind => return self.open_quietly(p),
            Place::SplitRight => Dir::Right,
            Place::SplitDown => Dir::Down,
            Place::Split => {
                // along the longer side (cells are ~2x taller than wide)
                let r = self.outer.iter().find(|(i, _)| *i == from).map(|x| x.1).unwrap_or(self.body);
                if r.width as f32 > r.height as f32 * 2.2 { Dir::Right } else { Dir::Down }
            }
        };
        let id = self.add(p);
        // The focused tile may belong to a different tab from the last single-session view.
        if let Some(i) = self.tabs.iter().position(|t| t.root.contains(from)) {
            self.cur = i;
        }
        let tab = &mut self.tabs[self.cur];
        if !tab.root.split(from, id, dir) {
            tab.root = Node::Split { dir, ratio: 0.5, a: Box::new(tab.root.clone()), b: Box::new(Node::Leaf(id)) };
        }
        tab.focus = id;
        tab.zoom = false;
        self.include_in_tiles(id);
        id
    }

    /// Close a pane: end its session (bridge, proxy route, staged files) and drop it from its tab.
    pub(crate) fn close(&mut self, id: PaneId) {
        self.dictation.cancel(id);
        let mut remaining = None;
        let orchestrator_cwd = self.panes.get(&id).and_then(|p| p.as_term_ref()).filter(|t| t.meta.orchestrator).map(|t| t.meta.cwd.clone());
        self.minimized.retain(|pane| *pane != id);
        self.touched.remove(&id);
        // sessions the grid has but doesn't show: it stays, with one or none on screen
        let hidden = !self.minimized.is_empty() || (self.live_all() && self.older_sessions().iter().any(|older| *older != id));
        if self.stack.contains(&id) {
            self.stack.retain(|x| *x != id);
            if self.stack_focus == Some(id) {
                self.stack_focus = self.stack.last().copied();
            }
            if self.stack.len() < 2 && !hidden {
                remaining = self.stack.first().copied();
                self.clear_stack();
            }
        }
        if self.tile_all && self.stack.len() < 2 && !hidden {
            remaining = self.stack.first().copied();
            self.clear_stack();
        }
        if let Some(mut p) = self.panes.remove(&id) {
            if let Some(t) = p.as_term() {
                // its watchdog (and a review in progress) ends with it
                self.svc.watchdog_stop(&t.meta.sid);
                t.kill();
                t.on_exit();
                if t.meta.label.starts_with(crate::views::profiles::LOGIN_LABEL)
                    && let Some(profile) = &t.meta.profile
                {
                    self.svc.login_closed(profile);
                }
                if t.meta.label == "sign in · gemini" { self.svc.login_closed("gemini-sub:local"); }
                // route ids are stable per (upstream, model): keep the route while another session uses it
                if let Some(r) = t.meta.route_id.take() {
                    let shared = self.panes.values().any(|o| o.as_term_ref().is_some_and(|o| o.meta.route_id.as_deref() == Some(r.as_str())));
                    if !shared {
                        self.svc.remove_route(&r);
                    }
                }
                let files = std::mem::take(&mut t.meta.cleanup);
                if !files.is_empty() {
                    std::thread::spawn(move || {
                        if crate::services::guard("sessions::cleanup_staged", || bro_core::sessions::cleanup_staged(&files)).is_err() {
                            for f in files.iter().rev() {
                                let _ = if f.is_dir() { std::fs::remove_dir_all(f) } else { std::fs::remove_file(f) };
                            }
                        }
                    });
                }
            }
            drop(p);
        }
        self.last_tick.remove(&id);
        self.seqs.remove(&id);
        self.done.remove(&id);
        if let Some(ti) = self.tabs.iter().position(|t| t.root.contains(id)) {
            let t = &mut self.tabs[ti];
            if t.root.remove(id) {
                if t.focus == id {
                    t.focus = t.root.leaf_ids()[0];
                }
                t.zoom = false;
            } else {
                self.tabs.remove(ti);
                if self.cur >= ti && self.cur > 0 {
                    self.cur -= 1;
                }
                self.cur = self.cur.min(self.tabs.len().saturating_sub(1));
            }
        }
        if let Some(id) = remaining {
            self.focus_pane(id);
        }
        if let Some(cwd) = orchestrator_cwd {
            if bro_core::orchestrator::is_global(&cwd) && self.orchestrator_for(&cwd).is_none() {
                self.orchestrator_closed();
            }
            if !self.quitting && self.persist && !self.guest && self.orchestrator_for(&cwd).is_none() {
                crate::orchestrator_state::forget(&cwd);
            }
        }
    }

    /// Switch to the tab holding `id` and focus it (inside a stack, just move the focus there).
    pub(crate) fn focus_pane(&mut self, id: PaneId) {
        if self.tile_all && self.minimized.contains(&id) && !self.stack.contains(&id) {
            self.minimized.retain(|pane| *pane != id);
            if self.tile_project.as_deref().is_some_and(|key| {
                self.panes.get(&id).and_then(|p| p.as_term_ref()).is_some_and(|t| if key == crate::panes::term::ORCHESTRATOR_KEY { !t.meta.orchestrator } else { t.meta.project.key != key })
            }) {
                self.tile_project = None;
            }
            self.retile(Some(id));
        }
        // every session is live on screen but for the ones the time filter leaves out: going to one brings it in
        if self.live_all() && !self.stack.contains(&id) && self.panes.get(&id).is_some_and(|p| p.is_terminal()) {
            self.touched.insert(id, Instant::now());
            self.retile(Some(id));
        }
        if self.stacked() && self.stack.contains(&id) {
            self.stack_focus = Some(id);
            self.done.remove(&id);
            return;
        }
        self.clear_stack();
        if let Some(i) = self.tabs.iter().position(|t| t.root.contains(id)) {
            self.cur = i;
            let t = &mut self.tabs[i];
            if t.zoom && t.focus != id {
                t.zoom = false;
            }
            t.focus = id;
            self.done.remove(&id);
        }
    }

    /// Panes on screen now.
    pub(crate) fn visible(&self) -> Vec<PaneId> {
        if self.stacked() {
            return if self.stack_zoom { self.focused().into_iter().collect() } else { self.stack.clone() };
        }
        match self.tabs.get(self.cur) {
            Some(t) if t.zoom => vec![t.focus],
            Some(t) => t.root.leaf_ids(),
            None => vec![],
        }
    }

    pub(crate) fn toast(&mut self, kind: Kind, s: impl Into<String>) {
        self.toasts.push(kind, s);
    }

    /// Keep notifications inside bro, without an additional OS popup.
    pub(crate) fn raise(&mut self, kind: Kind, text: String) {
        self.toast(kind, text);
    }

    pub(crate) fn set_theme(&mut self, name: &str, save: bool) {
        // An explicit theme selection supersedes an unfinished preview and its queued workers.
        self.theme_editor = None;
        self.theme = theme::get(name);
        crate::icons::retint(self.theme.is_light());
        // programs that ask their terminal its colours get the new ones (the desktop app says so itself)
        if !crate::fonts::GUI.load(std::sync::atomic::Ordering::Relaxed) {
            self.svc.set_answer_profile(crate::services::host::tui_profile(&self.theme));
        }
        if save {
            let mut s = self.svc.settings();
            s.theme = name.to_string();
            self.svc.save_settings(s);
        }
    }

    /// Run `f` on pane `id` with a Cx, then apply the actions it asked for.
    /// Input for the Tasks view reads where New Session would open: settle focus and publish it now, not at the
    /// next tick, so a project switch is seen by the very next New.
    pub(crate) fn settle_task_context(&mut self, id: PaneId) {
        if self.panes.get(&id).is_some_and(|p| p.view() == Some("tasks")) {
            self.follow_focus();
            self.publish_task_context();
        }
    }

    pub(crate) fn with_pane<R>(&mut self, id: PaneId, f: impl FnOnce(&mut dyn Pane, &mut Cx) -> R) -> Option<R> {
        self.settle_task_context(id);
        let mut actions = vec![];
        let focused = self.focused() == Some(id);
        let r = {
            let p = self.panes.get_mut(&id)?;
            let mut cx = Cx { id, theme: &self.theme, svc: services_for(&self.svc, p.as_ref()), tx: &self.tx, actions: &mut actions, focused };
            f(p.as_mut(), &mut cx)
        };
        self.apply(id, actions);
        Some(r)
    }

    pub(crate) fn apply(&mut self, from: PaneId, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Open(p, place) => {
                    // one pane per view: a view opened from another (setup's "add a Claude account") replaces it
                    if let Some(v) = p.view()
                        && let Some(old) = self.panes.iter().find(|(_, o)| o.view() == Some(v)).map(|(id, _)| *id)
                    {
                        self.close(old);
                    }
                    self.open(p, place);
                }
                Action::Close => self.close(from),
                Action::Toast(k, s) => self.toast(k, s),
                Action::LaunchUsage(h, profile) => self.launch_usage(h, profile),
                Action::GeminiSignIn => { self.sign_in_gemini(); }
                Action::ConfirmSystemDesktop(sign_in) => {
                    self.overlay = Overlay::Confirm(overlays::Confirm {
                        text: "Enable JustConnect system desktop on this computer?".into(),
                        detail: "Service lets you, admins and support staff control the screen and run commands.".into(),
                        action: overlays::ConfirmAction::SystemDesktop(sign_in),
                    });
                }
                Action::ThemeControl(which) => match which { 0=>self.open_theme_editor(),1=>self.run_palette(crate::palette::Cmd::ImportTheme),3=>self.open_aurora_editor(),_=>self.run_palette(crate::palette::Cmd::ExportTheme) },
                Action::Run(a) => self.run_act(a),
                Action::Preview(path) => self.preview_file(path),
                Action::Tell(sid, text) => self.tell_session(&sid, &text),
            }
        }
    }

    // ------------------------------------------------------------------ loop

    pub fn run(&mut self, term: &mut DefaultTerminal, rx: Receiver<Event>) -> anyhow::Result<()> {
        crate::icons::init(&self.svc.settings().icons, self.theme.is_light());
        if let Some(font) = self.svc.settings().font {
            crate::fonts::apply(Some(&font), &self.tx);
        }
        let mut drawn_at = Instant::now();
        let mut redraw_at = drawn_at;
        loop {
            let started = Instant::now();
            if started >= redraw_at {
                let mut render = Duration::ZERO;
                term.draw(|f| {
                    let t = Instant::now();
                    self.draw(f);
                    crate::icons::place(f.buffer_mut());
                    render = t.elapsed();
                })?;
                crate::icons::flush(term)?;
                crate::fonts::flush(term.backend_mut())?;
                self.perf.drawn(render, started.elapsed());
                drawn_at = Instant::now();
                redraw_at = drawn_at + self.frame_wait();
            }
            self.perf.finish();
            let poll_at = Instant::now() + self.pane_poll_wait();
            let timeout = redraw_at.min(poll_at).saturating_duration_since(Instant::now()).max(Duration::from_millis(4));
            let ev = match rx.recv_timeout(timeout) {
                Ok(e) => Some(e),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            self.perf.begin();
            let before = self.display_state();
            let burst = Instant::now();
            for e in ev.into_iter().chain(rx.try_iter()) {
                redraw_at = redraw_at.min(self.tui_event(e, drawn_at));
                if burst.elapsed() > Duration::from_millis(12) {
                    break;
                }
            }
            // A continuous stream of output must not starve process checks or queued input.
            if Instant::now() >= poll_at {
                let mut pass = std::mem::take(&mut self.perf);
                let changed = pass.event(Event::Tick, |_| self.poll_panes(true));
                self.perf = pass;
                if changed {
                    redraw_at = Instant::now();
                }
            }
            let t = Instant::now();
            self.after_events();
            self.perf.housekeeping(t.elapsed());
            if before != self.display_state() {
                redraw_at = Instant::now();
            }
            if self.quit {
                break;
            }
        }
        let _ = crate::fonts::restore(term.backend_mut());
        self.shutdown();
        Ok(())
    }

    /// Handle output immediately. Only the paint can wait for other panes to catch up.
    fn tui_event(&mut self, event: Event, drawn_at: Instant) -> Instant {
        let now = Instant::now();
        let due = match &event {
            Event::Wake(wake) => {
                let shown = self.inner.iter().any(|(id, _)| *id == wake.id);
                redraw_due(self.focused() == Some(wake.id), shown, drawn_at, now)
            }
            _ => None,
        };
        self.handle_timed(event);
        due.unwrap_or(now)
    }

    fn display_state(&self) -> impl PartialEq + use<> {
        (self.toasts.items.last().map(|t| t.at), self.toasts.items.len(), self.saver.len(), self.panes.len())
    }

    /// The background bro's loop (`bro background`): this same workspace with no screen, handling everything a window
    /// does with its sessions (their output, the phone bridge, auto-resume, watchdogs) until a window takes over, or
    /// there's nothing left to stand in for: no session runs and bro doesn't start at sign-in.
    pub fn run_headless(&mut self, rx: Receiver<Event>) {
        self.headless = true;
        // what a session the phone starts gets until a window sizes it
        if self.body.width == 0 {
            self.body = Rect::new(0, 0, 122, 42);
        }
        let mut idle_since: Option<Instant> = None;
        loop {
            let ev = match rx.recv_timeout(self.next_deadline()) {
                Ok(e) => e,
                Err(RecvTimeoutError::Timeout) => Event::Tick,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            self.handle_timed(ev);
            while let Ok(e) = rx.try_recv() {
                self.handle_timed(e);
            }
            self.after_events();
            if self.quit {
                break;
            }
            let busy = self.panes.values().any(|p| p.as_term_ref().is_some_and(|t| t.hosted() && p.alive())) || !self.held.is_empty();
            if busy {
                idle_since = None;
            } else if idle_since.get_or_insert_with(Instant::now).elapsed() >= BACKGROUND_IDLE {
                if !self.svc.host_resident() {
                    break;
                }
                idle_since = None;
            }
        }
        self.shutdown();
    }

    /// Housekeeping after each batch of events.
    pub(crate) fn after_events(&mut self) {
        self.screensaver_step();
        self.focus_settle_all();
        // the grown session snaps back once you work somewhere else
        if self.priority.is_some() && self.priority != self.focused() {
            self.priority = None;
        }
        self.follow_tab();
        if !self.locks.is_empty() {
            self.locks.retain(|l| self.panes.contains_key(&l.pane));
        }
        self.follow_focus();
        self.record_view();
        let focused = self.focused().and_then(|id| self.panes.get(&id)).and_then(|p| p.as_term_ref()).map(|t| t.meta.sid.clone());
        self.svc.set_focused_session(focused.as_deref());
        self.reap();
        self.sync_browser_handoffs();
        self.far_step();
        self.track_agents();
        self.tick_watchdogs();
        self.update_insights();
        self.publish_teams();
        self.publish_projects();
        self.publish_task_context();
        self.pump_voice();
        self.toasts.expire();
    }

    /// Moving focus onto a session (click, keys, tab switch) makes its project the current one, so new sessions
    /// (the usage panel's, the strip's) start where you are; a view pane keeps the last session's project.
    pub(crate) fn follow_focus(&mut self) {
        let focused = self.focused();
        if focused == self.last_focus {
            return;
        }
        self.last_focus = focused;
        if let Some(t) = focused.and_then(|id| self.panes.get(&id)).and_then(|p| p.as_term_ref()).filter(|t| t.meta.project.key != crate::panes::term::ORCHESTRATOR_KEY) {
            self.cur_project = Some(t.meta.project.root.clone());
        }
    }

    /// Make `root` current by choice (sidebar, folder picker): it holds until focus moves to another session.
    pub(crate) fn pick_project(&mut self, root: std::path::PathBuf) {
        self.cur_project = Some(root);
        self.last_focus = self.focused();
    }

    /// End every session (hosted ones keep running in the session server) and stop the services.
    pub fn shutdown(&mut self) {
        self.quitting = true;
        self.left_running = self.detach_hosted();
        let ids: Vec<PaneId> = self.panes.keys().copied().collect();
        for id in ids {
            self.close(id);
        }
        self.finish_inbox();
        // a server left with nothing to run stops: the next bro starts a fresh one (its own version). One that
        // starts when you sign in stays, unless it runs an older bro. A viewer leaves it to the bro it watched.
        if self.left_running == 0
            && !self.taken_over
            && crate::services::host::role() != bro_host::Role::Viewer
            && let Some(h) = self.svc.host()
            && (h.info().version != bro_core::self_update::CURRENT || !self.svc.host_resident())
        {
            h.shutdown(Duration::from_secs(1));
        }
        // the proxy and phone bridge stop and the connection goes first: the background bro takes them over
        self.svc.shutdown();
        self.leave_to_background();
    }

    /// Sleep until the soonest thing that needs a redraw without an event.
    fn next_deadline(&self) -> Duration {
        self.frame_wait().min(self.pane_poll_wait()).max(Duration::from_millis(4))
    }

    fn frame_wait(&self) -> Duration {
        let mut d = Duration::from_secs(30);
        // Session ages and question clocks still advance on a quiet terminal.
        if !self.headless && !self.panes.is_empty() {
            d = Duration::from_secs(1);
        }
        let spinning = self.panes.values().any(|p| p.activity() == Some(Activity::Working)
            || p.as_term_ref().is_some_and(|t| t.booting() || t.background_work() != (0, 0)))
            || matches!(self.overlay, Overlay::Watchdog(_))
            || self.svc.state().watchdogs.values().any(|d| d.running.is_some());
        // the rainbow only plays on the welcome logo
        if (self.theme.animated && self.tabs.is_empty()) || spinning {
            d = d.min(Duration::from_millis(125));
        }
        // the welcome screen's world keeps turning
        if self.tabs.is_empty() {
            d = d.min(Duration::from_millis(100));
        }
        // digital rain keeps moving
        let own = self.theme.skin.backdrop;
        let moving = match self.svc.state().settings.rain {
            bro_core::config::RainMode::Off => own.animated(),
            // "working" rain always falls in the sidebar and around the sessions
            bro_core::config::RainMode::Everywhere | bro_core::config::RainMode::Working => true,
        };
        if moving {
            d = d.min(Duration::from_millis(110));
        }
        if let Some(t) = self.toasts.next_expiry() {
            d = d.min(t + Duration::from_millis(10));
        }
        if let Some(t) = side_view::bar_wake(self.side_nav_at) {
            d = d.min(t);
        }
        // a card turning over draws every frame until it lands
        let now = Instant::now();
        if self.flips.values().any(|f| f.turning(now)) {
            d = d.min(Duration::from_millis(16));
        }
        if let Some(t) = self.alt_wake() {
            d = d.min(t);
        }
        if let Some(t) = self.screensaver_wake() {
            d = d.min(t);
        }
        d.max(Duration::from_millis(4))
    }

    /// Time until an actual pane poll is due, independent of visual timers.
    fn pane_poll_wait(&self) -> Duration {
        let visible = self.visible();
        self.panes.iter()
            .filter(|(id, p)| p.is_terminal() || visible.contains(id))
            .filter_map(|(id, p)| {
                let every = p.tick_every()?;
                Some(every.saturating_sub(self.last_tick.get(id).copied().unwrap_or(self.start).elapsed()))
            })
            .min().unwrap_or(Duration::from_secs(30))
    }

    /// Terminal output and transcript changes have their own wakeups. A quiet
    /// process poll only needs another frame if it changed displayed state.
    fn poll_panes(&mut self, observe: bool) -> bool {
        let mut changed = !self.resume_queue.waiting.is_empty() || self.resume_queue.starting.is_some();
        self.pump_resumes();
        let due: Vec<_> = self.panes.iter().filter_map(|(&id, p)| {
            let every = p.tick_every()?;
            self.last_tick.get(&id).is_none_or(|last| last.elapsed() >= every).then_some(id)
        }).collect();
        let visible = self.visible();
        for id in due {
            self.last_tick.insert(id, Instant::now());
            changed |= self.with_pane(id, |p, cx| {
                if observe && let Some(t) = p.as_term() {
                    let before = t.poll_display();
                    t.poll(cx);
                    return before != t.poll_display();
                }
                p.poll(cx);
                observe && visible.contains(&id)
            }).unwrap_or(false);
        }
        changed
    }

    /// [`Self::handle`], timed for the slow-pass log.
    fn handle_timed(&mut self, ev: Event) {
        let mut perf = std::mem::take(&mut self.perf);
        perf.event(ev, |ev| self.handle(ev));
        self.perf = perf;
    }

    pub(crate) fn handle(&mut self, ev: Event) {
        use crossterm::event::{Event as CEvent, KeyEventKind};
        match ev {
            // a key (even an alt chord) puts the hints away; the mouse says whether alt is held
            // (a key or click that wakes the summary screensaver does only that)
            Event::Input(CEvent::Key(k)) if k.kind != KeyEventKind::Release => {
                self.alt_held(false);
                if !self.touched() {
                    self.key(k)
                }
            }
            Event::Input(CEvent::Mouse(m)) => {
                self.alt_held(m.modifiers.contains(crossterm::event::KeyModifiers::ALT));
                let woke = self.touched();
                if !woke || matches!(m.kind, crossterm::event::MouseEventKind::Moved) {
                    self.mouse(m)
                }
            }
            Event::Input(CEvent::Paste(s)) => {
                self.alt_held(false);
                self.touched();
                self.paste(&s)
            }
            Event::Alt(down) => {
                self.alt_held(down);
                if down {
                    self.touched();
                }
            }
            Event::Input(CEvent::FocusGained) => {
                self.term_focused = true;
                self.touched();
            }
            Event::Input(CEvent::FocusLost) => {
                self.term_focused = false;
                self.clear_sidebar_filter();
                // alt+tab away: the release goes to the other window
                self.alt_held(false);
                if self.side_drag {
                    self.side_drag = false;
                    self.save_sidebar_width();
                }
                self.drag = None;
            }
            Event::Input(_) => {}
            Event::Navigate(back) => self.navigate(back),
            Event::Wake(wake) => {
                wake.acknowledge();
                self.with_pane(wake.id, |p, cx| p.poll(cx));
            }
            Event::Tick => {
                self.poll_panes(false);
            }
            Event::Services => {
                if self.dictation.active() {
                    self.dictation.settings_changed(&self.svc.settings().voice.dictation);
                }
                if !self.setup_offered {
                    self.offer_setup();
                }
                if let Overlay::Launcher(l) = &self.overlay {
                    let data = overlays::launcher_data_with_installed(self, l.data.installed.clone());
                    if let Overlay::Launcher(l) = &mut self.overlay {
                        l.set_data(data);
                    }
                }
                // New session and Continue share the same live session list.
                if matches!(self.overlay, Overlay::Launcher(_)) {
                    self.refresh_continue();
                }
            }
            Event::Launched(l) => self.launched(*l),
            Event::Bridge(c) => self.bridge_command(c),
            Event::BridgeStarted => {
                for p in self.panes.values() {
                    if let Some(t) = p.as_term_ref() {
                        t.reregister();
                    }
                }
            }
            Event::Toast(k, s) => self.raise(k, s),
            Event::Far(word) => self.far_word(*word),
            Event::OpenLink(uri) => {
                if !cfg!(test) {
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        if let Err(error) = crate::panes::links::open(&uri) {
                            let _ = tx.send(Event::Toast(Kind::Error, error));
                        }
                    });
                }
            }
            Event::FileView(loaded) => self.file_view_loaded(*loaded),
            Event::EditorPane(e) => self.editor_pane(*e),
            Event::ClipboardText(request, text) => {
                if self.clipboard_request == Some(request) {
                    self.clipboard_request = None;
                    if let Some(text) = text {
                        self.paste(&text);
                    }
                }
            }
            Event::Clipboard(id, got, key) => match got {
                // focus mode's box shows a picture as itself: no word about paths
                Some(paths) if self.focus_view(id) => self.focus_attach(id, paths.iter().map(|p| std::path::PathBuf::from(p.trim_matches('"'))).collect()),
                Some(paths) if self.far_pane(id) => self.give_files(id, paths.iter().map(|p| std::path::PathBuf::from(p.trim_matches('"'))).collect()),
                Some(paths) => {
                    let text = crate::clip::paste_form(&paths);
                    self.with_pane(id, |p, cx| p.paste(&text, cx));
                    let what = if paths.len() == 1 && paths[0].contains("paste-") { "image".to_string() } else { format!("{} file{}", paths.len(), if paths.len() == 1 { "" } else { "s" }) };
                    self.toast(Kind::Info, format!("pasted {what} as a path · Claude Code and Codex attach it"));
                }
                // nothing image-like: the program gets its own key back (focus mode's box has no use for it)
                None if self.focus_view(id) => {}
                None => {
                    self.with_pane(id, |p, cx| p.key(key, cx));
                }
            },
            Event::OpenProject(dir) => {
                // another `bro` was started in this folder: open it, and ring the bell so this tab shows activity
                if !cfg!(test) {
                    use std::io::Write;
                    let mut out = std::io::stdout();
                    let _ = out.write_all(b"\x07");
                    let _ = out.flush();
                }
                self.add_project(dir);
                self.leave_sidebar();
            }
            Event::ClipboardFolder(Ok(dir)) => {
                self.add_project(dir);
                self.leave_sidebar();
            }
            Event::ClipboardFolder(Err(why)) => self.toast(Kind::Info, why),
            Event::FolderCreated(request, result) => self.project_folder_created(request, result),
            Event::Watchdog(u) => self.watchdog_event(u),
            Event::Voice(m) => self.voice_message(*m),
            Event::Dictation(id, event) => self.dictation_event(id, event),
            Event::CoordinationTaskAction {task_id, revision, action} => self.coordination_task_action(&task_id, revision, &action),
            Event::OrchestratorInbox(update) => self.inbox_update(*update),
            Event::Host(e) => self.host_event(e),
            Event::ThemeEditor(reply) => self.theme_editor_reply(*reply),
            Event::ThemeImported(result) => match result {
                Ok((name, has_css)) => {
                    self.set_theme(&name, true);
                    let label = theme::label(&self.theme);
                    self.toast(Kind::Info, if has_css { format!("Imported {label}. Browser CSS is kept for export; it does not change this window.") } else { format!("Imported {label}") });
                }
                Err(why) => self.toast(Kind::Error, format!("Could not import theme: {why}")),
            },
            Event::ThemeFilesChanged => {
                if self.theme_editor.is_none() && theme::is_custom(&self.theme.name) {
                    let name = self.theme.name.clone();
                    self.set_theme(&name, false);
                    if let Some(p) = theme::problems(&name).into_iter().next() {
                        self.toast(Kind::Error, p);
                    }
                }
            }
        }
    }

    fn paste(&mut self, s: &str) {
        self.clipboard_request = None;
        if let Some(editor)=&mut self.theme_editor {if editor.field!=theme::editor::Field::None && !editor.minimized {editor.paste(s);return;}}
        self.sel = None;
        match &mut self.overlay {
            Overlay::Launcher(l) => return l.paste(s),
            Overlay::Sessions(v) => return v.paste(s),
            Overlay::Watchdog(v) => return v.paste(s),
            Overlay::WatchdogPrompt(e) => return e.paste(s),
            Overlay::Quips(id) => { let id = *id; return self.focus_paste(id, s); }
            Overlay::Palette(p) => {
                p.query.extend(s.chars().filter(|c| !c.is_control()));
                p.sel = 0;
                let theme = p.preview().unwrap_or_else(|| p.theme_before.clone());
                if theme != self.theme.name {
                    self.set_theme(&theme, false);
                }
                return;
            }
            Overlay::None => {}
            _ => return,
        }
        if let Some((_, text)) = &mut self.renaming {
            text.extend(s.chars().filter(|c| !c.is_control()).take(40usize.saturating_sub(text.chars().count())));
            return;
        }
        if self.side_focus && !self.prefix_armed {
            self.side.filter.extend(s.chars().filter(|c| !c.is_control()));
            self.sidebar_filter_changed();
            return;
        }
        if self.side_focus || self.prefix_armed {
            return;
        }
        if let Some(id) = self.focused() {
            if self.focus_view(id) {
                return self.focus_paste(id, s);
            }
            if self.dictation.phase(id).is_some() && self.can_dictate(id) {
                return;
            }
            if self.terminal_quip_paste(id, s) { return; }
            self.with_pane(id, |p, cx| p.paste(s, cx));
        }
    }

    /// Close panes whose program exited.
    fn reap(&mut self) {
        let dead: Vec<PaneId> = self.panes.iter().filter(|(_, p)| !p.alive()).map(|(id, _)| *id).collect();
        for id in dead {
            let name = self.panes.get(&id).map(|p| p.title()).unwrap_or_default();
            let why = self.panes.get_mut(&id).and_then(|p| p.as_term()).and_then(|t| t.early_failure());
            self.close(id);
            match why {
                Some(why) => self.raise(Kind::Error, format!("{name} exited: {why}")),
                None => self.toast(Kind::Info, format!("{name} exited")),
            }
        }
    }
}

/// The services a pane works with: a session's are its own computer's, a view (Settings) is about this one.
pub(crate) fn services_for<'a>(svc: &'a Services, pane: &dyn Pane) -> &'a Services {
    if pane.is_terminal() { svc } else { svc.home() }
}

#[cfg(test)]
mod e2e;
#[cfg(test)]
pub(crate) mod tests;
