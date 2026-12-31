//! The desktop app, `bro gui`: the same workspace as the terminal UI — every session, view, overlay and
//! background service of [`App`] — drawn on the GPU (bro-gfx on wgpu), with each terminal on an
//! alacritty_terminal screen, and a media sidebar that shows the photos and videos agents make instead of
//! handing them to another app. HTML files preview as the page itself, in the system's web view
//! ([`page`]).
//!
//! The workspace model is shared with the terminal UI: keys arrive as the same crossterm events (so every
//! binding works), panes and overlays keep their state machines, and this module adds the window, the layout
//! in pixels, the drawing and the mouse.

pub(crate) mod actions;
mod apps;
pub(crate) mod asks;
mod browser;
mod backdrop;
mod caption;
mod cast;
mod demo_icons;
mod chrome;
mod find;
mod git;
mod focus;
mod hints;
mod icons;
mod input;
mod keeper;
pub(crate) mod kit;
mod layout;
mod material;
pub(crate) mod media;
mod menu;
mod mouse;
mod overlays;
mod page;
pub(super) mod pick;
mod prefs;
mod redraw;
mod script;
mod scroll;
mod side_menu;
mod sidebar;
mod spaces;
pub(crate) use {icons::Look, sidebar::project_icon};
mod startup;
mod strip;
pub(crate) mod surface;
mod term;
mod toasts;
mod theme_editor;
mod tui;
mod views;
pub(crate) mod visit;
mod welcome;
mod window;

use super::{App, Opts};
use crate::pane::{Event, PaneId};
use crate::services::Services;
use bro_gfx::{Point, Rect, Renderer, Scene, Text};
use kit::{Anims, Hit, Tokens, Ui};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Ime, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};

use super::{AMBIENT, redraw_due};
#[cfg(test)]
use super::OFFSCREEN;

/// Another workspace's sessions take this long to come in (seconds).
const ARRIVE: f32 = 0.16;

/// Events from bro's own threads, carried into winit's loop.
pub enum UserEvent {
    App(Event),
    /// something finished in the background (a decoded picture, a video frame): draw
    Wake,
    /// the HTML preview's page said something (never on Linux, which makes no web view)
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    Page(page::Msg),
    /// an MCP app's page, the mod or the disk said something (see [`apps`])
    Apps(apps::Msg),
    /// something for a workspace on another computer (see [`spaces`])
    Far(u64, Event),
}

/// How `bro gui` was asked for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Flag {
    /// the copy started without a console (see [`launch`])
    pub child: bool,
    /// not a window but the keeper of this one (see [`keeper`])
    pub keep: Option<u32>,
}

/// Take `gui` (as the first word) or `--gui` off the command line; `--gui-child` marks the copy [`launch`] starts.
pub fn take_flag(args: &mut Vec<String>) -> Option<Flag> {
    let mut found = None;
    if args.first().map(String::as_str) == Some("gui") {
        args.remove(0);
        found = Some(Flag::default());
    }
    if let Some(i) = args.iter().position(|a| a == "--gui") {
        args.remove(i);
        found = Some(found.unwrap_or_default());
    }
    if let Some(i) = args.iter().position(|a| a == "--gui-child") {
        args.remove(i);
        found = Some(Flag { child: true, keep: None });
    }
    if let Some(pid) = keeper::take_flags(args) {
        found = Some(Flag { child: false, keep: Some(pid) });
    }
    // where the launcher waits to hear the window is up (see [`startup`])
    startup::take_flag(args);
    found
}

/// `bro gui`: started with a console (from a shell, or bro.exe opened from Explorer or Start), hand off to a
/// copy without a console window so closing the console leaves the app open, and wait until that window is on
/// screen ([`startup::watch`]: one a graphics driver crashes starts again without that graphics API) before the
/// shell gets its prompt back; otherwise run here.
pub fn launch(flag: Flag, demo: bool, new: bool, dir: Option<PathBuf>) -> anyhow::Result<()> {
    if let Some(pid) = flag.keep {
        return keeper::keep(pid, dir);
    }
    if !flag.child {
        let mut args = vec!["gui".to_string()];
        if let Some(d) = &dir {
            let d = std::fs::canonicalize(d).map(crate::util::strip_verbatim).unwrap_or_else(|_| d.clone());
            args.push(d.to_string_lossy().to_string());
        } else if let Ok(cwd) = std::env::current_dir() {
            args.push(cwd.to_string_lossy().to_string());
        }
        if demo {
            args.push("--demo".into());
        }
        if new {
            args.push("--new".into());
        }
        if crate::services::host::role() == bro_host::Role::Viewer {
            args.push("--view".into());
        }
        if let Some(exit) = keeper::reopened() {
            args.extend(["--reopened".into(), exit.into()]);
        }
        args.push("--gui-child".into());
        if window::detach_from_console(&args) {
            return Ok(());
        }
    }
    // the launcher hears why (it shows no stderr)
    run(demo, new, dir).inspect_err(|e| startup::failed(&format!("{e:#}")))
}

/// Start the desktop app (mirrors `run_tui`'s startup).
pub fn run(demo: bool, new: bool, dir: Option<PathBuf>) -> anyhow::Result<()> {
    let dir = match dir {
        Some(d) => crate::util::strip_verbatim(std::fs::canonicalize(&d).map_err(|_| anyhow::anyhow!("{} isn't a folder", d.display()))?),
        None => std::env::current_dir()?,
    };
    // `--view`: another window on the bro that's running, watching (and typing into) its sessions
    let viewer = !demo && crate::services::host::role() == bro_host::Role::Viewer;
    // already running? hand the folder over and get out of the way
    if !demo && !new && !viewer && crate::instance::hand_off(&dir).unwrap_or(false) {
        return Ok(());
    }
    crate::services::guard::install_panic_hook();
    // each graphics API the renderer starts is written down for the launcher (see [`startup`])
    startup::install();
    crate::util::probe_local_offset();
    let (settings, problem) = if demo { (crate::services::fallback_settings(), None) } else { crate::services::load_settings() };
    let (tx, rx) = std::sync::mpsc::channel();
    // the font setting is ours to apply (the terminal UI asks its terminal to switch)
    crate::fonts::GUI.store(true, std::sync::atomic::Ordering::Relaxed);
    // copies go to the system clipboard directly (no terminal to send OSC 52 to)
    let _ = crate::clip::NATIVE.set(window::set_clipboard);
    // every terminal pane gets an alacritty screen next to its vt100 model
    let env = term::shared_env();
    crate::panes::mirror::install(move || Arc::new(term::mirror::Mirror::new(env.clone())));
    // `--new` beside a bro that's already running: your real data, with a translating proxy started on demand.
    // The orchestrator, bridge, voice and hand-offs stay with that bro (a second orchestrator would resume the same session twice).
    let guest = !demo && !viewer && new && crate::instance::running();
    if !demo && !guest {
        keeper::install(&dir, viewer);
    }
    // the answers to what sessions ask their terminal (the window refines them once its font is measured)
    crate::services::host::set_profile(term::profile());
    let svc = if demo {
        Services::demo(settings, tx.clone())
    } else if viewer {
        Services::start_viewer(settings, tx.clone())
    } else if guest {
        Services::start_guest(settings, tx.clone())
    } else {
        Services::start(settings, tx.clone())
    };
    if viewer && svc.host().is_none() {
        anyhow::bail!("there's no session server to watch (is bro running, with Keep sessions running on?)");
    }
    if !(demo || guest || viewer) {
        // the rules a phone needs, asked for while someone's at the PC (once)
        svc.firewall_on_open();
    }
    let _instance = if demo || guest || viewer { None } else { crate::instance::serve(tx.clone()) };
    let mut app = App::new(svc, tx.clone(), Opts { demo, fixed_demo: false, load_recents: !demo });
    app.guest = guest || viewer;
    if viewer {
        app.persist = false;
    }
    if !demo {
        app.start_in(dir);
        if viewer {
            app.reattach_sessions();
        } else if guest {
            app.toast(crate::alerts::Kind::Info, "another bro is running: it keeps the orchestrator and phone bridge; this window starts its own proxy when needed");
        } else {
            // sessions the session server kept running while bro was closed
            app.reattach_sessions();
            app.restore_orchestrator();
        }
    }
    if let Some(p) = problem.filter(|p| !crate::services::guard::is_unimplemented(p)) {
        app.toast(crate::alerts::Kind::Error, format!("settings: {p} — using defaults"));
    }
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    {
        let proxy = proxy.clone();
        std::thread::Builder::new().name("bro-gui-events".into()).spawn(move || {
            // every session's output reaches the window through here
            crate::util::prioritize_thread(true);
            while let Ok(ev) = rx.recv() {
                if proxy.send_event(UserEvent::App(ev)).is_err() {
                    break;
                }
            }
        })?;
    }
    let mut gui = Gui::new(app, proxy);
    // the window's thread draws ahead of ordinary work: a busy machine slows it last
    crate::util::prioritize_thread(true);
    event_loop.run_app(&mut gui)?;
    gui.shutdown();
    Ok(())
}

/// GPU state, created once the window exists.
struct Gfx {
    renderer: Renderer,
    text: Text,
    scene: Scene,
}

/// Per-pane state the desktop app keeps beside the workspace's.
#[derive(Default)]
struct PaneState {
    /// where the screen was drawn last frame
    drawn: term::draw::Drawn,
    /// links on screen, recomputed when the screen changes
    links: Vec<term::draw::LinkSpan>,
    links_seq: u64,
    links_expire: Option<Instant>,
    links_offset: usize,
    /// file paths on screen were still being checked: look again once they are
    links_pending: bool,
    /// fractional scroll from a touchpad, in lines
    scroll_acc: scroll::Accumulator,
    program_scroll_acc: scroll::Accumulator,
    /// its conversation's layout and motion in focus mode
    focus: focus::View,
    find: Option<find::Find>,
    /// which face it showed last frame (true: its conversation), and when that last changed (it fades in)
    face: Option<bool>,
    face_at: Option<Instant>,
}

/// A drag in progress.
#[derive(Clone, Debug)]
enum Drag {
    SessionScroll { start_y: f32, offset: f32 },
    Sidebar { start_x: f32, start_w: f32 },
    Media { start_x: f32, start_w: f32 },
    Git { start_x: f32, start_w: f32 },
    Divider { path: Vec<bool>, dir: crate::layout::Dir, area: ratatui::layout::Rect },
    TileEdge { pane: PaneId, ax: usize, far: bool, offset: i32 },
    /// selecting text in a terminal
    Select { pane: PaneId },
    /// selecting a focus view's conversation, or its reply box
    FocusText { pane: PaneId },
    FocusBox { pane: PaneId },
    /// the program in this pane gets the drag (mouse reporting)
    Program { pane: PaneId },
}

pub struct Gui {
    app: App,
    window: Option<Arc<Window>>,
    gfx: Option<Gfx>,
    scale: f32,
    tokens: Tokens,
    theme_key: String,
    prefs: prefs::Prefs,
    mods: ModifiersState,
    pointer: Option<Point>,
    pressing: bool,
    hits: Vec<Hit>,
    top_layer: usize,
    cursor: Option<kit::Cursor>,
    anim: Anims,
    layout: layout::Layout,
    panes: HashMap<PaneId, PaneState>,
    drag: Option<Drag>,
    /// (when, where, how many) of the last left press, for double and triple clicks
    last_press: Option<(Instant, Point, u32)>,
    /// a link pressed: it opens on release at the same cell
    link_press: Option<(PaneId, Arc<str>, (usize, usize))>,
    context_menu: Option<side_menu::Menu>,
    started: Instant,
    /// the workspace's last Tick (its timers: pane polls, toasts, resumes)
    last_tick: Instant,
    /// the minute last drawn (the sidebar's clock)
    minute: u64,
    /// something changed since the last frame: draw now
    dirty: bool,
    redraw: redraw::Redraw,
    /// redraws held back after a frame that blocked the loop (see [`redraw::Stall`])
    stall: redraw::Stall,
    pacing: redraw::Pacing,
    frame_wake: Option<Instant>,
    /// something changed that can wait until then (output from sessions without the keyboard)
    due: Option<Instant>,
    /// a transition is under way (a fade, a card turning over): draw every frame until it settles
    moving: bool,
    /// something on screen moves by the clock (spinners, pulses, a caret): draw every [`AMBIENT`]
    ticking: bool,
    /// when the last frame was drawn
    drawn_at: Instant,
    focused_window: bool,
    tui: tui::TuiCanvas,
    /// where the open overlay was painted by the terminal UI's drawing (its clicks are translated to its cells)
    overlay_grid: Option<tui::Grid>,
    /// the open overlay was drawn natively (its clicks go to its module)
    overlay_native: bool,
    /// where views and card backs were painted
    painted: chrome::Painted,
    sidebar: sidebar::SideState,
    /// alt was pressed with nothing else (key hints)
    alt_alone: bool,
    first_frame_done: bool,
    frames: u64,
    shot_taken: bool,
    title: String,
    script: script::Script,
    /// the mono font id in use
    font_id: Option<String>,
    font_px: f32,
    media: media::Media,
    git: git::Panel,
    /// each project's icon (the sidebar beside the project tabs)
    icons: icons::Icons,
    /// the characters' portraits (the launcher's Create Slop tab)
    cast: cast::Portraits,
    /// when the icons were last told whether missing ones are drawn, and by whom
    icons_drawer_at: Option<Instant>,
    /// the window material and tint last put on the window (see [`material`])
    material: Option<(bro_core::config::Material, u8)>,
    /// the window is see-through right now (asked for, and the system and GPU could)
    see_through: bool,
    /// a swap chain with alpha was asked for once already (it stays, or it couldn't be had)
    see_through_tried: bool,
    /// the material the window last couldn't show (told once)
    material_warned: Option<bro_core::config::Material>,
    /// the window was made see-through (see `window::create`)
    window_see_through: bool,
    /// swap the window for a see-through one when the loop is next idle (see [`material`])
    swap_window: bool,
    /// the window swapped out, until its successor is on screen
    old_window: Option<Arc<Window>>,
    /// the web view an HTML preview shows its page in
    pages: page::Pages,
    /// MCP apps' pages in focus mode's conversations
    apps: apps::Apps,
    browser: Option<browser::Browser>,
    browser_url: Option<String>,
    /// raised by the viewer's Back button
    browser_closed: Arc<std::sync::atomic::AtomicBool>,
    browser_wake: EventLoopProxy<UserEvent>,
    /// this computer's workspace and the other computers' (the one on screen is `app`)
    spaces: spaces::Spaces,
    /// when another workspace came on screen
    shown_at: Option<Instant>,
    occluded: bool,
}

impl Gui {
    fn new(mut app: App, proxy: EventLoopProxy<UserEvent>) -> Gui {
        let tokens = Tokens::from_theme(&app.theme);
        let wake_proxy = proxy.clone();
        let mut media = media::Media::new(Arc::new(move || {
            let _ = wake_proxy.send_event(UserEvent::Wake);
        }));
        // your real pastes stay out of the demo
        if !app.svc.is_demo() {
            media.scan_pastes();
        }
        // ffmpeg plays what Windows can't: look where Quick Install puts it too
        std::thread::spawn(|| bro_media::set_search_dirs(bro_core::quick_install::search_dirs()));
        let git_proxy = proxy.clone();
        let git = git::Panel::new(Arc::new(move || { let _ = git_proxy.send_event(UserEvent::Wake); }));
        let icon_proxy = proxy.clone();
        let icons = icons::Icons::new(Arc::new(move || { let _ = icon_proxy.send_event(UserEvent::Wake); }), app.tx.clone(), app.persist, app.svc.is_demo());
        // the demo fetches no pictures (`BRO_DEMO_STUDIO=live` shows the real roster, for captures)
        let cast_proxy = proxy.clone();
        let fetch = !app.svc.is_demo() || std::env::var("BRO_DEMO_STUDIO").as_deref() == Ok("live");
        let cast = cast::Portraits::new(Arc::new(move || { let _ = cast_proxy.send_event(UserEvent::Wake); }), fetch);
        let prefs = prefs::Prefs::load(app.persist);
        // focus mode as you left it
        app.focus.on = prefs.focus;
        // HTML previews show the page, where there's a web view to show it in
        crate::file_view::set_pages(page::Pages::available());
        Gui {
            theme_key: theme_key(&app.theme),
            tokens,
            app,
            window: None,
            gfx: None,
            scale: 1.0,
            prefs,
            mods: ModifiersState::empty(),
            pointer: None,
            pressing: false,
            hits: vec![],
            top_layer: 0,
            cursor: None,
            anim: Anims::default(),
            layout: layout::Layout::default(),
            panes: HashMap::new(),
            drag: None,
            last_press: None,
            link_press: None,
            context_menu: None,
            started: Instant::now(),
            last_tick: Instant::now(),
            minute: 0,
            dirty: true,
            redraw: redraw::Redraw::default(),
            stall: redraw::Stall::default(),
            pacing: Default::default(),
            frame_wake: None,
            due: None,
            moving: false,
            ticking: false,
            drawn_at: Instant::now(),
            focused_window: true,
            tui: tui::TuiCanvas::default(),
            overlay_grid: None,
            overlay_native: false,
            painted: chrome::Painted::default(),
            sidebar: sidebar::SideState::default(),
            alt_alone: false,
            first_frame_done: false,
            frames: 0,
            shot_taken: false,
            title: String::new(),
            script: script::Script::from_env(),
            font_id: None,
            font_px: 0.0,
            media,
            git,
            icons,
            cast,
            icons_drawer_at: None,
            material: None,
            see_through: false,
            see_through_tried: false,
            material_warned: None,
            window_see_through: false,
            swap_window: false,
            old_window: None,
            apps: apps::Apps::new(proxy.clone()),
            browser: None,
            browser_url: None,
            browser_closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            browser_wake: proxy.clone(),
            spaces: spaces::Spaces::new(proxy.clone()),
            shown_at: None,
            pages: page::Pages::new(proxy),
            occluded: false,
        }
    }

    /// What's set here is remembered (not in the demo, nor in a window that only watches).
    fn persists(&self) -> bool {
        self.spaces.home().unwrap_or(&self.app).persist
    }

    fn shutdown(&mut self) {
        spaces::close(self);
        self.prefs.save(self.persists());
        self.app.shutdown();
    }

    /// What screens answer colour and size queries with: the theme's colours and the cell size, for the mirrors
    /// here and for the session server (it answers for the sessions it holds).
    fn update_term_env(&mut self, cell: (u16, u16)) {
        term::update_env(&self.tokens, cell);
        self.app.svc.home().set_answer_profile(term::profile());
    }

    /// Draw once this batch of events is handled: `about_to_wait` asks for the frame after the workspace's
    /// housekeeping, so it shows what `after_events` did (as the terminal UI draws after it). Asking winit here
    /// would paint in the middle of the batch: Windows delivers the paint before the loop goes idle.
    fn redraw(&mut self) {
        self.dirty = true;
    }

    /// Hand an event to the workspace (with the desktop app's own handling for a few).
    fn app_event(&mut self, ev: Event) {
        if matches!(&ev, Event::Input(crossterm::event::Event::Key(_) | crossterm::event::Event::Paste(_)))
            && !self.app.overlay.is_open() && !self.app.side_focus
        {
            self.layout.scroll.reveal();
        }
        // Linux uses the same paired viewer in the system browser; its winit GUI
        // has no WebKitGTK event loop. Let the ordinary link handler open it.
        #[cfg(any(windows, target_os = "macos"))]
        if let Event::OpenLink(uri) = &ev
            && self.app.svc.browser_page_url().is_some_and(|url| browser::same_viewer(&url, uri))
        {
            self.browser_url = Some(uri.clone());
            self.dirty = true;
            return;
        }
        // what the file preview loaded: pictures and videos show in the media panel instead of another app; a
        // file it can't show stays on its card (with Open), never opening by itself; programs never open
        if let Event::FileView(loaded) = &ev
            && let crate::app::Overlay::File(v) = &self.app.overlay
            && v.request_id() == loaded.req
        {
            // the preview's own tables don't know every picture, video or PDF (tiff, heic, avi…): those it calls
            // binary go to the panel too
            let media_path = match &loaded.result {
                Ok(crate::file_view::Payload::Media(m)) if media::is_media(&m.path) => Some(m.path.clone()),
                Err((_, Some(p))) if media::is_media(p) => Some(p.clone()),
                _ => None,
            };
            if let Some(path) = media_path {
                let owner = v.pane.and_then(|id| media::owner(&self.app, id));
                self.app.overlay = crate::app::Overlay::None;
                self.media.add(path.clone(), media::Source::Opened, owner, None);
                self.show_media(&path);
                return;
            }
            match &loaded.result {
                Ok(crate::file_view::Payload::Media(m)) if media::is_media(&m.path) => {
                    let owner = v.pane.and_then(|id| media::owner(&self.app, id));
                    let path = m.path.clone();
                    self.app.overlay = crate::app::Overlay::None;
                    self.media.add(path.clone(), media::Source::Opened, owner, None);
                    self.show_media(&path);
                    return;
                }
                Ok(crate::file_view::Payload::Media(_)) | Err((_, Some(_))) => {
                    if let Event::FileView(loaded) = ev
                        && let crate::app::Overlay::File(v) = &mut self.app.overlay
                    {
                        let _ = v.apply(*loaded);
                    }
                    self.dirty = true;
                    return;
                }
                _ => {}
            }
        }
        match &ev {
            // alt+v pasted a picture: it's in the gallery too
            Event::Clipboard(id, Some(paths), _) => {
                let owner = media::owner(&self.app, *id);
                for p in paths {
                    let path = PathBuf::from(p.trim_matches('"'));
                    // its thumbnail was made as it was read: up before the paste is drawn
                    self.media.prime(&path);
                    self.media.add(path, media::Source::Pasted, owner.clone(), None);
                }
            }
            // a link to a program is never run from a click
            Event::OpenLink(uri) if uri.starts_with("file:") => {
                if let Some((path, _, _)) = crate::panes::links::parse_file_uri(uri)
                    && bro_media::is_executable(&path)
                {
                    self.app.toast(crate::alerts::Kind::Error, format!("bro doesn't run programs from a link · {}", path.display()));
                    self.dirty = true;
                    return;
                }
            }
            _ => {}
        }
        // another `bro` was started in a folder: open it here and ask for the user's attention (the terminal UI
        // rings the terminal's bell, which a window doesn't have)
        if let Event::OpenProject(dir) = ev {
            if let Some(w) = &self.window {
                w.request_user_attention(Some(winit::window::UserAttentionType::Informational));
            }
            self.app.add_project(dir);
            self.app.leave_sidebar();
            self.dirty = true;
            return;
        }
        // output from a session without the keyboard rides along with the next frame (its pass starts with that frame)
        let later = match &ev {
            Event::Wake(w) => self.output_due(w.id),
            _ => None,
        };
        if later.is_none() {
            self.app.perf.begin();
        }
        let mut perf = std::mem::take(&mut self.app.perf);
        perf.event(ev, |ev| self.app.handle(ev));
        self.app.perf = perf;
        match later {
            Some(at) => self.due = Some(self.due.map_or(at, |d| d.min(at))),
            None => self.dirty = true,
        }
    }

    /// When output from pane `id` has to be on screen: None for at once (the session with the keyboard, or nothing
    /// drawn for a while), else [`AMBIENT`] after the last frame ([`OFFSCREEN`] for a session not on screen).
    fn output_due(&self, id: PaneId) -> Option<Instant> {
        redraw_due(self.app.focused() == Some(id), self.layout.shows_content(id), self.drawn_at, Instant::now())
    }

    /// The session in focus, for the media panel's scope.
    fn focused_owner(&self) -> Option<media::Owner> {
        self.app.focused().and_then(|id| media::owner(&self.app, id))
    }

    /// Open the media panel on `path` (the keyboard stays where it is).
    fn show_media(&mut self, path: &std::path::Path) {
        self.git.close();
        if !self.prefs.media_open {
            self.prefs.media_open = true;
            self.prefs.save(self.persists());
        }
        self.media.select(path);
        self.dirty = true;
    }

    /// Do what the media panel asked.
    fn media_ask(&mut self, ask: media::Ask) {
        match ask {
            media::Ask::None => {}
            media::Ask::Toast(t) => self.app.toast(crate::alerts::Kind::Info, t),
            // a picture is decoded first: off the window's thread, then a word on how it went
            media::Ask::Copy(path) => {
                let tx = self.app.tx.clone();
                std::thread::spawn(move || {
                    let said = match media::copy_out(&path) {
                        Ok(said) => Event::Toast(crate::alerts::Kind::Info, said),
                        Err(why) => Event::Toast(crate::alerts::Kind::Error, why),
                    };
                    let _ = tx.send(said);
                });
            }
            media::Ask::Close => {
                self.prefs.media_open = false;
                self.media.focus = false;
                self.media.expanded = false;
                self.prefs.save(self.persists());
            }
            media::Ask::Open(path) => {
                if bro_media::is_executable(&path) {
                    self.app.toast(crate::alerts::Kind::Error, format!("bro doesn't run programs from here · {}", path.display()));
                } else if let Some(uri) = crate::panes::links::file_uri(&path, None, None) {
                    self.app_event(Event::OpenLink(uri));
                }
            }
            media::Ask::Reveal(path) => crate::panes::links::reveal(&path),
            media::Ask::Mention(path, pane) => {
                let target = match pane {
                    Some(p) if self.app.panes.contains_key(&p) => p,
                    Some(_) => {
                        self.app.toast(crate::alerts::Kind::Info, "that session has closed");
                        self.dirty = true;
                        return;
                    }
                    None => match self.app.focused() {
                        Some(f) => f,
                        None => return,
                    },
                };
                let cwd = self.app.panes.get(&target).and_then(|p| p.as_term_ref()).map(|t| t.meta.cwd.clone());
                let shown = match cwd.as_deref().and_then(|c| path.strip_prefix(c).ok()) {
                    Some(rel) => rel.to_string_lossy().to_string(),
                    None => path.to_string_lossy().to_string(),
                };
                let mention = if shown.contains(char::is_whitespace) { format!("@\"{shown}\" ") } else { format!("@{shown} ") };
                self.app.focus_pane(target);
                self.app.leave_sidebar();
                self.media.focus = false;
                self.app.with_pane(target, |p, cx| p.paste(&mention, cx));
            }
        }
        self.dirty = true;
    }

    /// A key the window doesn't keep for itself: the media panel's while it has the keyboard, else the
    /// workspace's.
    fn key(&mut self, k: crossterm::event::KeyEvent) {
        if visit::key(self, k) {
            self.dirty = true;
            return;
        }
        if git::key(self, k) || find::key(self, k) {
            self.dirty = true;
            return;
        }
        if self.app.theme_editor.is_some() && !self.app.overlay.is_open() {
            self.app_event(Event::Input(crossterm::event::Event::Key(k))); return;
        }
        // the open context menu has the keys
        if side_menu::key(self, k) {
            self.dirty = true;
            return;
        }
        // an HTML preview's page scrolls for the scroll keys, as its source would
        if let crate::app::Overlay::File(v) = &self.app.overlay
            && v.page_shown
            && let Some(js) = page::scroll_script(&k)
        {
            self.app.touched();
            self.pages.run(&js);
            return;
        }
        if self.media.expanded && !self.app.overlay.is_open() {
            let focus = self.focused_owner();
            if let Some(ask) = self.media.key(&k, focus.as_ref()) {
                self.media_ask(ask);
            }
            return;
        }
        // any key ends a text selection and a link press, as in the terminal UI (ctrl+c copies first: `gui_key`)
        self.link_press = None;
        mouse::clear_selections(self, None);
        // a paste chord while the summary screensaver shows: turn it back first, so the paste still lands (a
        // terminal's paste arrives as a paste, which does both)
        use crossterm::event::{KeyCode, KeyModifiers};
        let paste = (matches!(k.code, KeyCode::Char('v' | 'V')) && (k.modifiers == KeyModifiers::CONTROL || k.modifiers == (KeyModifiers::CONTROL | KeyModifiers::SHIFT)))
            || (k.code == KeyCode::Insert && k.modifiers == KeyModifiers::SHIFT);
        if paste {
            self.app.touched();
        }
        if self.prefs.media_open && self.media.focus && !self.app.overlay.is_open() && !self.app.prefix_armed && !self.app.keymap.is_prefix(&k) {
            let focus = self.focused_owner();
            if let Some(ask) = self.media.key(&k, focus.as_ref()) {
                self.media_ask(ask);
                return;
            }
        }
        if !(self.prefs.media_open && self.media.focus) && scroll::key(&mut self.app, &mut self.panes, k) {
            self.dirty = true;
            return;
        }
        self.app_event(Event::Input(crossterm::event::Event::Key(k)));
    }

    /// The workspace's housekeeping after a batch of events, then anything the screens asked for.
    fn after_events(&mut self) {
        let t = Instant::now();
        self.app.after_events();
        self.app.perf.housekeeping(t.elapsed());
        // screens' requests: OSC 52 clipboard copies, bells
        let ids: Vec<PaneId> = self.app.panes.keys().copied().collect();
        for id in ids {
            let Some(m) = self.app.panes.get(&id).and_then(|p| p.as_term_ref()).and_then(|t| t.mirror()).and_then(|m| term::mirror::Mirror::of(m.as_ref())) else { continue };
            let req = m.take_requests();
            if let Some(text) = req.clipboard {
                window::set_clipboard(&text);
            }
            if req.bell && !self.focused_window
                && let Some(w) = &self.window
            {
                w.request_user_attention(Some(winit::window::UserAttentionType::Informational));
            }
        }
        // (Git and the pictures panel are about this computer's sessions)
        if !self.app.is_away() {
            self.dirty |= self.git.update(&mut self.app, !self.occluded && (self.focused_window || self.git.open));
        }
        if self.media.collect(self.spaces.home().unwrap_or(&self.app)) {
            self.dirty = true;
        }
        // focus mode is remembered; what was written to sessions that closed goes with them
        if self.app.focus.on != self.prefs.focus {
            self.prefs.focus = self.app.focus.on;
            self.prefs.save(self.persists());
        }
        let panes = &self.app.panes;
        self.app.focus.retain(|id| panes.contains_key(&id));
        for r in crate::panes::mirror::take_requests() {
            match r {
                _ if self.app.is_away() => {}
                crate::panes::mirror::Request::GitPanel => git::toggle(self, None, actions::GitEntry::Panel),
                crate::panes::mirror::Request::MediaPanel => {
                    if self.git.open {
                        self.git.close();
                        self.prefs.media_open = false;
                    }
                    self.prefs.media_open = !self.prefs.media_open;
                    self.media.focus = false;
                    self.prefs.save(self.persists());
                    self.dirty = true;
                }
            }
        }
        if self.app.quit {
            self.dirty = false;
        }
    }

    fn theme_changed(&mut self) -> bool {
        let key = theme_key(&self.app.theme);
        if key == self.theme_key {
            return false;
        }
        self.theme_key = key;
        self.tokens = self.make_tokens();
        self.update_term_env(self.font_cell());
        if let Some(w) = &self.window {
            let shown = match self.material {
                Some((m, _)) if self.see_through => m,
                _ => bro_core::config::Material::Solid,
            };
            window::style(w, self.tokens.bg, self.tokens.light, shown);
        }
        true
    }

    fn font_cell(&self) -> (u16, u16) {
        self.gfx.as_ref().and_then(|g| g.text.mono_metrics()).map(|m| (m.cell_w as u16, m.cell_h as u16)).unwrap_or((9, 19))
    }

    /// Load the terminal font the settings ask for, at the size the prefs ask for.
    fn sync_font(&mut self) {
        let Some(gfx) = &mut self.gfx else { return };
        let want = self.app.svc.settings().font.unwrap_or_else(|| "jetbrains-mono".to_string());
        if self.font_id.as_deref() != Some(want.as_str()) {
            if let Some(f) = crate::fonts::get(&want) {
                gfx.text.set_mono_font(f.data);
            }
            self.font_id = Some(want);
            self.font_px = 0.0;
        }
        let px = (self.prefs.font_size * self.scale).round();
        if (px - self.font_px).abs() > 0.1 {
            self.font_px = px;
            let m = gfx.text.set_mono(px, self.prefs.line_height);
            self.update_term_env((m.cell_w as u16, m.cell_h as u16));
        }
    }

    // ------------------------------------------------------------------ frame

    fn frame(&mut self) {
        // a frame for output that waited (see `app_event`) or for the clock is a pass of its own
        self.app.perf.begin();
        let started = Instant::now();
        self.drawn_at = started;
        self.due = None;
        let gpu = self.frame_inner();
        let total = started.elapsed();
        let steps = self.gfx.as_ref().map(|g| g.renderer.last_frame).filter(|_| gpu > Duration::ZERO).unwrap_or_default();
        self.app.perf.drawn_gpu_steps(total.saturating_sub(gpu), gpu, steps.acquire, steps.draw, steps.present);
        self.app.perf.finish();
        let now = Instant::now();
        self.pacing.presented(steps.acquire, now);
        self.frame_wake = if self.occluded || self.window.as_ref().is_some_and(|w| w.is_minimized() == Some(true)) {
            None
        } else {
            [self.moving.then_some(self.drawn_at + Duration::from_millis(16)),
             self.ticking.then_some(self.drawn_at + AMBIENT),
             self.prefs.media_open.then(|| self.media.next_wake()).flatten(),
             self.pages.next_wake(), self.apps.next_wake(), self.anim.wake_at,
             self.app.alt_wake().map(|d| now + d),
             super::side_view::bar_wake(self.app.side_nav_at).map(|d| now + d)]
                .into_iter().flatten().min()
        };
        if let Some(rest) = self.stall.frame(gpu, Instant::now()) {
            crate::perf::note(format!("a frame blocked the loop for {:.1} s: no redraws for {:.0} s, or until a key or the pointer", gpu.as_secs_f64(), rest.as_secs_f64()));
        }
    }

    /// Draw the window; returns how long the GPU's part took (getting an image, handing the frame over).
    fn frame_inner(&mut self) -> Duration {
        let Some(window) = self.window.clone() else {
            return Duration::ZERO;
        };
        if self.gfx.is_none() {
            return Duration::ZERO;
        }
        // minimised: no swapchain image comes, and each try would block the loop for wgpu's 1 s acquire timeout.
        // Coming back resizes the window, which rebuilds the swapchain and draws; until then nothing moves.
        // macOS reports an initially hidden window as occluded. Its first frame
        // must still render: that frame is what makes the window visible.
        if window.is_minimized() == Some(true) || self.first_frame_done && self.occluded {
            self.ticking = false;
            self.moving = false;
            return Duration::ZERO;
        }
        self.theme_changed();
        self.sync_material();
        if self.gfx.is_none() {
            return Duration::ZERO;
        }
        self.sync_font();
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Duration::ZERO;
        }
        let (w, h) = (size.width as f32 / self.scale, size.height as f32 / self.scale);
        let now = Instant::now();
        let time = self.started.elapsed().as_secs_f64();
        let theme = self.app.theme.clone();
        let mut gfx = self.gfx.take().expect("gfx");
        self.media.prepare(&mut gfx.renderer);
        if self.icons_drawer_at.is_none_or(|at| now.duration_since(at) >= Duration::from_secs(5)) {
            self.icons_drawer_at = Some(now);
            // the demo and tests draw nothing (their projects aren't yours)
            let on = self.app.persist && self.app.svc.settings().draw_project_icons;
            self.icons.set_drawing(on, if on { icons::artist(&self.app) } else { None });
        }
        self.icons.prepare(&mut gfx.renderer, self.scale);
        if let crate::app::Overlay::Launcher(l) = &mut self.app.overlay {
            self.cast.prepare(&mut gfx.renderer, &mut l.studio);
        }
        if gfx.text.poll_fonts() {
            self.font_px = 0.0;
            self.sync_font_with(&mut gfx);
        }
        let mut attempts = 0;
        let band = caption::on() && window.fullscreen().is_none();
        let arriving = self.shown_at.map_or(1.0, |at| ((now - at).as_secs_f32() / ARRIVE).min(1.0));
        if arriving >= 1.0 {
            self.shown_at = None;
        }
        let arriving = 1.0 - (1.0 - arriving).powi(3);
        find::reconcile(self);
        let (hits, overlay_grid, painted) = loop {
            attempts += 1;
            self.apps.begin_frame();
            gfx.scene.clear();
            // a skin's gradient is the window's fill: nothing under it, so a see-through window stays as see-through
            gfx.scene.background = if theme.skin.fx.gradient.is_some() { self.tokens.window.with_alpha(0.0) } else { self.tokens.window };
            gfx.text.begin_frame();
            self.anim.moving = false;
            self.anim.hover_regions.get_mut().clear();
            self.anim.wake_at = None;
            let mut hits = Vec::with_capacity(self.hits.len().max(64));
            let mut ui = Ui {
                scene: &mut gfx.scene,
                text: &mut gfx.text,
                t: &self.tokens,
                theme: &theme,
                scale: self.scale,
                pointer: self.pointer,
                pressing: self.pressing,
                hits: &mut hits,
                top_layer: self.top_layer,
                anim: &mut self.anim,
                now,
                time,
                ticking: false,
                screen: Rect::new(0.0, 0.0, w, h),
            };
            // no title bar on Windows (see `caption`): everything starts at the top, the window's buttons at the
            // end of the tab row
            let window_rect = Rect::new(0.0, 0.0, w, h);
            let buttons = band.then(|| window.is_maximized());
            let (grid, painted) = draw_all(&mut self.app, &mut ui, window_rect, buttons, &mut self.layout, &mut self.panes, &mut self.tui, &mut self.sidebar, &self.prefs, self.focused_window, self.drag.as_ref(), self.alt_alone, &mut self.git, &mut self.media, &mut self.apps, &mut self.icons, arriving);
            if self.app.overlay.is_open() || self.app.prefix_armed {
                self.context_menu = None;
            }
            if let Some(menu) = &mut self.context_menu {
                side_menu::draw(&self.app, &mut ui, menu, &self.icons);
            }
            self.ticking = ui.ticking;
            // portraits still waiting their turn for the GPU go up on the next frames
            self.moving = ui.anim.moving || self.cast.pending();
            if !ui.text.overflow || attempts > 2 {
                break (hits, grid, painted);
            }
            ui.text.grow_atlases();
        };
        self.hits = hits;
        self.overlay_native = matches!(overlay_grid, Some(overlays::Drawn::Native));
        self.overlay_grid = match overlay_grid {
            Some(overlays::Drawn::Fallback(g)) => Some(g),
            _ => None,
        };
        self.painted = painted;
        // a selection ends when its session leaves the screen (else ctrl+c would copy what you can't see), a
        // focus view's too (or when its session shows its terminal)
        for (id, st) in self.panes.iter_mut() {
            if st.focus.has_selection() && (!self.layout.shows_content(*id) || !self.app.focus_view(*id)) {
                st.focus.clear_selection();
            }
        }
        for (id, p) in &self.app.panes {
            if !self.layout.shows_content(*id)
                && let Some(m) = p.as_term_ref().and_then(|t| t.mirror()).and_then(|m| term::mirror::Mirror::of(m.as_ref()))
                && let Some(mut s) = m.try_lock()
                && s.term.selection.is_some()
            {
                s.term.selection = None;
            }
        }
        self.frames += 1;
        // `BRO_GUI_SCREENSHOT=out.png` saves a frame once things settle (docs, tests); `BRO_GUI_EXIT=1` then quits
        if let Ok(out) = std::env::var("BRO_GUI_SCREENSHOT")
            && !self.shot_taken
            && self.started.elapsed() > Duration::from_millis(std::env::var("BRO_GUI_SHOT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2500))
        {
            self.shot_taken = true;
            if let Some((cw, ch, px)) = gfx.renderer.capture(&gfx.scene, &mut gfx.text) {
                save_png(&out, cw, ch, &px);
            }
            if std::env::var_os("BRO_GUI_EXIT").is_some() {
                self.app.quit = true;
            }
        }
        // the skin's whole-screen effects
        let fx = self.app.theme.skin.fx;
        let rgb = |c: bro_gfx::Color| [c.r, c.g, c.b];
        gfx.renderer.effects = bro_gfx::Effects {
            phosphor: fx.phosphor.then(|| (rgb(self.tokens.bg), rgb(self.tokens.text))),
            vignette: if fx.vignette { 0.4 } else { 0.0 },
            scanlines: if fx.scanlines { 0.12 } else { 0.0 },
            scanline_px: (2.0 * self.scale).round(),
            glow: fx.glow,
            glow_px: 7.0 * self.scale,
        };
        // on Wayland the next redraw now waits for the compositor to want a frame: a window off screen (another
        // workspace, the screen off or locked) draws nothing, instead of waiting out a 1 s acquire every frame and
        // rebuilding the swapchain each time
        let gpu_started = Instant::now();
        let presented = match gfx.renderer.render_with(&gfx.scene, &mut gfx.text, || window.pre_present_notify()) {
            Ok(()) => true,
            Err(bro_gfx::FrameError::Reconfigured) => { self.dirty = true; false }
            Err(bro_gfx::FrameError::Skipped) => false,
        };
        let gpu = gpu_started.elapsed();
        self.gfx = Some(gfx);
        // Some compositors cannot present an initially hidden surface. Reveal
        // the prepared scene so a skipped first present can receive a redraw.
        if !self.first_frame_done {
            self.first_frame_done = true;
            window.set_visible(true);
            // A replacement window takes focus after its predecessor goes away (never a scripted one: a capture that
            // switches the material must leave the keyboard with whatever you're using).
            if self.old_window.take().is_some() && !self.script.active {
                window.focus_window();
            }
        }
        if !presented {
            self.apps.begin_frame();
            return gpu;
        }
        // a frame on screen: the graphics driver started (the launcher waiting for it can go)
        startup::ready();
        // said now that it can be seen: a notification is only up for two seconds
        if keeper::start() && let Some(exit) = keeper::reopened() {
            let sessions = if self.app.svc.host().is_some() { " Your sessions kept running." } else { "" };
            self.app.toast(crate::alerts::Kind::Error, format!("bro crashed ({exit}) and reopened.{sessions}"));
            self.redraw();
        }
        self.update_hover();
        self.sync_page(&window);
        self.sync_apps(&window);
        // input methods open their window at the focused terminal's cursor (in focus mode, the reply box's caret)
        if let Some(c) = self.git.caret().or_else(|| find::caret(self)) {
            window.set_ime_cursor_area(winit::dpi::LogicalPosition::new(c.x as f64, c.y as f64), winit::dpi::LogicalSize::new(c.w as f64, c.h as f64));
        } else if let Some(id) = self.app.focused()
            && let Some(c) = self.panes.get(&id).and_then(|st| st.focus.caret)
            && self.app.focus_view(id)
        {
            window.set_ime_cursor_area(winit::dpi::LogicalPosition::new(c.x as f64, c.y as f64), winit::dpi::LogicalSize::new(c.w as f64, c.h as f64));
        } else if let Some(id) = self.app.focused()
            && let Some(st) = self.panes.get(&id)
            && let Some((row, col)) = st.drawn.cursor
        {
            let d = &st.drawn;
            let (x, y) = (d.origin.x + col as f32 * d.cell_w, d.origin.y + row as f32 * d.cell_h);
            window.set_ime_cursor_area(winit::dpi::LogicalPosition::new(x as f64, y as f64), winit::dpi::LogicalSize::new(d.cell_w as f64, d.cell_h as f64));
        }
        // the window's title follows the session you're in
        let title = match self.app.focused().and_then(|id| self.app.panes.get(&id)) {
            Some(p) => format!("{} — bro", p.title()),
            None => "bro".to_string(),
        };
        if title != self.title {
            window.set_title(&title);
            self.title = title;
        }
        self.anim.sweep(now);
        gpu
    }

    fn sync_font_with(&mut self, gfx: &mut Gfx) {
        let px = (self.prefs.font_size * self.scale).round();
        self.font_px = px;
        let m = gfx.text.set_mono(px, self.prefs.line_height);
        self.update_term_env((m.cell_w as u16, m.cell_h as u16));
    }

    /// Which layer the pointer is over, and the pointer shape for what's under it.
    fn update_hover(&mut self) {
        let Some(p) = self.pointer else {
            self.top_layer = 0;
            return;
        };
        let top = self.hits.iter().rev().find(|h| h.rect.contains(p));
        self.top_layer = top.map(|h| h.layer).unwrap_or(0);
        let cursor = match &self.drag {
            Some(Drag::Sidebar { .. } | Drag::Media { .. } | Drag::Git { .. }) => kit::Cursor::ResizeH,
            Some(Drag::Divider { dir: crate::layout::Dir::Right, .. }) => kit::Cursor::ResizeH,
            Some(Drag::Divider { .. }) => kit::Cursor::ResizeV,
            Some(Drag::TileEdge { ax: 0, .. }) => kit::Cursor::ResizeH,
            Some(Drag::TileEdge { .. }) => kit::Cursor::ResizeV,
            Some(Drag::Select { .. }) => kit::Cursor::Text,
            _ => mouse::cursor_at(self, p).unwrap_or(top.map(|h| h.cursor).unwrap_or_default()),
        };
        if self.cursor != Some(cursor) && let Some(w) = &self.window {
            w.set_cursor(window::cursor_icon(cursor));
            self.cursor = Some(cursor);
        }
    }

    fn redraw_hold(&self, now: Instant) -> Option<Instant> {
        self.stall.until(now).max(self.pacing.until.filter(|at| *at > now))
    }

    /// When to wake next with nothing happening.
    fn next_wake(&self) -> Duration {
        let now = Instant::now();
        let mut d = self.app.pane_poll_wait().min(Duration::from_secs(30).saturating_sub(self.last_tick.elapsed()));
        if let Some(expiry) = self.app.toasts.next_expiry() { d = d.min(expiry); }
        if let Some(wait) = self.spaces.wake().into_iter().chain(self.app.away_wake()).min() { d = d.min(wait); }
        if !self.occluded && (self.focused_window || self.git.open) && let Some(wait) = self.git.wake_in() { d = d.min(wait); }
        if !self.app.overlay.is_open() && let Some(wait) = self.app.screensaver_wake() { d = d.min(wait); }
        d = d.max(Duration::from_millis(1));
        if !(self.occluded && self.first_frame_done) {
            d = match self.redraw_hold(now) {
                Some(until) => d.min(until.saturating_duration_since(now)),
                None => self.redraw.next_wake(now, d, [self.frame_wake, self.due]),
            };
        }
        if let Some(s) = self.script.wake() {
            d = d.min(s.max(Duration::from_millis(1)));
        }
        // the sidebar's clock turns over on the minute
        let into = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_secs() % 60).unwrap_or(0);
        d = d.min(Duration::from_secs(60 - into) + Duration::from_millis(30));
        d
    }

    /// The workspace's clock: pane polls, toasts running out, queued resumes (each keeps its own pace).
    fn tick(&mut self) {
        self.last_tick = Instant::now();
        let mut pass = std::mem::take(&mut self.app.perf);
        let changed = pass.event(Event::Tick, |_| self.app.poll_panes(true));
        self.app.perf = pass;
        self.dirty |= changed;
    }

    /// Save what's on screen as a PNG.
    fn screenshot(&mut self, path: &str) {
        if let Some(gfx) = &mut self.gfx
            && let Some((w, h, px)) = gfx.renderer.capture(&gfx.scene, &mut gfx.text)
        {
            save_png(path, w, h, &px);
        }
    }

    fn shot_pending(&self) -> bool {
        !self.shot_taken && std::env::var_os("BRO_GUI_SCREENSHOT").is_some()
    }

    /// Lay the web view over the HTML preview's card where this frame left room for the page, or hide it. A
    /// system without a working web view shows HTML as source from then on.
    fn sync_page(&mut self, window: &Window) {
        let want = match &self.app.overlay {
            crate::app::Overlay::File(v) => v.page.zip(v.path()).map(|(rect, path)| page::Want { path, roots: &v.roots, rect }),
            _ => None,
        };
        match self.pages.sync(window, want, self.scale, self.tokens.light) {
            Ok(shown) => {
                if let crate::app::Overlay::File(v) = &mut self.app.overlay
                    && v.page_shown != shown
                {
                    v.page_shown = shown;
                    self.dirty = true;
                }
            }
            Err(e) => {
                crate::file_view::set_pages(false);
                if let crate::app::Overlay::File(v) = &mut self.app.overlay {
                    v.pages = false;
                }
                self.app.toast(crate::alerts::Kind::Error, format!("HTML shows as source: the web view didn't start · {e}"));
                self.dirty = true;
            }
        }
    }

    /// Lay MCP apps' pages over the cards this frame drew them in. They hide while something covers the
    /// sessions: an overlay, a picture filling the window, a menu.
    fn sync_apps(&mut self, window: &Window) {
        let hidden = self.app.overlay.is_open() || self.app.theme_editor.is_some() || self.media.expanded || self.git.floating || self.context_menu.is_some() || self.app.renaming.is_some();
        self.apps.sync(window, self.scale, self.tokens.light, hidden, env!("CARGO_PKG_VERSION"));
    }

    /// What an MCP app's page, the mod or the disk said.
    fn apps_msg(&mut self, m: apps::Msg) {
        let svc = self.app.svc.clone();
        for e in self.apps.msg(m, &svc) {
            match e {
                apps::Effect::Redraw => self.dirty = true,
                apps::Effect::Open(url) => self.app_event(Event::OpenLink(url)),
                apps::Effect::Send(id, text) => {
                    self.app.focus_send_text(id, &text);
                    self.dirty = true;
                }
                // the page's wheel is in pixels, down positive; the conversation's in lines, up positive
                apps::Effect::Wheel(id, dy) => focus::wheel(self, id, scroll::Wheel::Pixels(-dy)),
                apps::Effect::Keys => self.apps.focus_window(),
            }
        }
    }

    /// What the HTML preview's page said.
    fn page_msg(&mut self, m: page::Msg) {
        match m {
            page::Msg::Ready(url) => {
                if self.pages.ready(&url) {
                    self.dirty = true;
                }
            }
            page::Msg::Close => {
                if matches!(self.app.overlay, crate::app::Overlay::File(_)) {
                    self.app.file_view_outcome(crate::file_view::Outcome::Close);
                }
                self.dirty = true;
            }
            page::Msg::Open(url) => self.app_event(Event::OpenLink(url)),
            page::Msg::Load(url) => self.pages.load(&url),
        }
    }
}

#[cfg(test)]
mod redraw_tests {
    use super::*;

    #[test]
    fn the_session_with_the_keyboard_draws_at_once() {
        let now = Instant::now();
        assert_eq!(redraw_due(true, true, now, now), None);
        assert_eq!(redraw_due(true, false, now, now), None);
    }

    #[test]
    fn other_sessions_ride_along_with_the_next_frame() {
        let drawn = Instant::now();
        let now = drawn + Duration::from_millis(5);
        assert_eq!(redraw_due(false, true, drawn, now), Some(drawn + AMBIENT), "on screen: at most AMBIENT after the last frame");
        assert_eq!(redraw_due(false, false, drawn, now), Some(drawn + OFFSCREEN), "off screen: only the sidebar can change");
    }

    #[test]
    fn output_after_a_quiet_spell_draws_at_once() {
        let drawn = Instant::now();
        assert_eq!(redraw_due(false, true, drawn, drawn + AMBIENT + Duration::from_millis(1)), None);
        assert_eq!(redraw_due(false, false, drawn, drawn + OFFSCREEN), None);
    }
}

fn save_png(path: &str, w: u32, h: u32, rgba: &[u8]) {
    let Ok(file) = std::fs::File::create(path) else { return };
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    if let Ok(mut wr) = enc.write_header() {
        let _ = wr.write_image_data(rgba);
    }
}

/// Changes when the theme's colours change (a custom theme file edited in place keeps its name).
fn theme_key(t: &crate::theme::Theme) -> String {
    // every colour a theme file can set, so editing any of them restyles the window
    format!(
        "{}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{}{:?}{:?}",
        t.name, t.bg, t.fg, t.accent, t.shine, t.frame, t.muted, t.user, t.inline, t.danger, t.good, t.ansi, t.animated, t.panel, t.cursor
    )
}

/// Draw one frame of everything in `window`, with the window's own buttons when it has no title bar (`buttons`:
/// whether it's maximised).
#[allow(clippy::too_many_arguments)]
fn draw_all(
    app: &mut App,
    ui: &mut Ui,
    window: Rect,
    buttons: Option<bool>,
    layout: &mut layout::Layout,
    panes: &mut HashMap<PaneId, PaneState>,
    tui: &mut tui::TuiCanvas,
    side: &mut sidebar::SideState,
    prefs: &prefs::Prefs,
    focused_window: bool,
    drag: Option<&Drag>,
    alt_alone: bool,
    git: &mut git::Panel,
    media: &mut media::Media,
    apps: &mut apps::Apps,
    icons: &mut icons::Icons,
    arriving: f32,
) -> (Option<overlays::Drawn>, chrome::Painted) {
    theme_editor::begin_frame();
    let away = app.is_away();
    let overlay_open = app.overlay.is_open();
    let launcher = app.overlay.fills_body() || app.overlay.visible_session_list().is_some();
    // a studio (a Create Slop session with its storyboard) takes the whole window: the sidebar steps aside while
    // it is in front, and the tabs across the top still go everywhere
    let sidebar_on = app.sidebar && window.w >= layout::SIDEBAR_MIN_WINDOW && !(app.studio_front() && app.strip_on());
    let tall = window.h >= 320.0;
    app.follow_scope();
    app.follow_within(&app.sidebar_model_at(Some(ui.now)));
    // (none while every session is tiled)
    let strip_on = app.strip_on() && tall;
    // the session tabs hold the sessions, so the sidebar keeps to what needs you, the scopes and the projects (a
    // window too short for the tabs lists the sessions there instead)
    app.side.compact = tall && sidebar_on;
    if !strip_on {
        // no session tabs on screen: they can't have the keys (as the terminal UI's draw pass)
        app.strip_sel = None;
    }
    let git_floating = git.open && (git.covers_sessions() || window.w - if sidebar_on { prefs.sidebar_width } else { 0.0 } < 760.0);
    let media_w = if git.open { if git_floating { 0.0 } else { prefs.git_width.max(380.0) } }
        else if prefs.media_open && !away { prefs.media_width } else { 0.0 };
    let buttons_w = if buttons.is_some() { caption::BUTTONS_W } else { 0.0 };
    let side_w = if sidebar_on { prefs.sidebar_width } else { 0.0 };
    let on_screen = if app.full_width && app.stacked() { app.focused().into_iter().collect() } else { app.visible() };
    let (mut side_r, mut strip_r, mut media_r, mut body, mut caption_r) = layout::frame(window, side_w, media_w, if strip_on { layout::STRIP } else { 0.0 }, buttons_w);
    // Leave the same space for the toggle when measuring wrapped tabs and drawing them.
    let controls = !launcher && app.stacked() && !app.stack_zoom;
    let toggle_w = if controls && app.stack.len() > 1 { layout::TOGGLE_W } else { 0.0 };
    // crowded tabs that stack take a row more each, the sessions starting below them
    if strip_on {
        let rows = strip::rows(app, ui, strip_r.split_right(toggle_w).0, window.h);
        if rows > 1 {
            (side_r, strip_r, media_r, body, caption_r) = layout::frame(window, side_w, media_w, strip::TOP + rows as f32 * strip::ROW, buttons_w);
        }
    }
    // the terminal UI's notion of where the sidebar is (squeezed = asked for but no room)
    app.side_area = if side_r.w > 0.0 { ratatui::layout::Rect { x: 0, y: 0, width: 1, height: 1 } } else { ratatui::layout::Rect::default() };
    app.strip = if strip_r.h > 0.0 { ratatui::layout::Rect { x: 0, y: 0, width: 1, height: 1 } } else { ratatui::layout::Rect::default() };
    app.drawn_tab = app.showing_tab();
    let cell = ui.text.mono_metrics().map(|m| (m.cell_w / ui.scale, m.cell_h / ui.scale)).unwrap_or((8.4, 18.0));
    let handoffs: Vec<_> = app.browser_handoffs.visible.iter().filter(|h| {
        !h.session.as_deref().and_then(|sid| app.term_id(sid)).is_some_and(|pane| {
            on_screen.contains(&pane) && app.focus_view(pane)
                && app.panes[&pane].as_term_ref().is_some_and(|t| t.browser_handoff.as_ref() == Some(*h))
        })
    }).cloned().collect();
    let handoff_area = if !handoffs.is_empty() && body.h > 200.0 {
        let height = if body.w < 760.0 { 156.0 } else { 112.0 };
        let area = Rect::new(body.x, body.y, body.w, height);
        body.y += height;
        body.h -= height;
        Some(area)
    } else { None };
    // Use the caption when there are no tabs. Only reserve a row on platforms
    // where the title bar belongs to the OS, or if the caption is too narrow.
    let live = controls && app.live_all();
    let (bar, viewport) = if controls && !strip_on && (live || toggle_w > 0.0 || !app.minimized.is_empty()) {
        let width = caption_r.x - body.x;
        if caption_r.h > 0.0 && width >= if live { 380.0 } else { toggle_w + 120.0 } {
            (Rect::new(body.x, caption_r.y, width, caption_r.h), body)
        } else {
            body.split_top(layout::CAPTION_ROW)
        }
    } else { (Rect::ZERO, body) };
    *layout = layout::Layout {
        window, sidebar: side_r, strip: strip_r, media: media_r,
        ..layout::panes(app, viewport, cell, overlay_open && !launcher, layout.scroll)
    };
    layout::set_resizing(matches!(drag, Some(Drag::Sidebar { .. } | Drag::Media { .. } | Drag::Git { .. } | Drag::Divider { .. } | Drag::TileEdge { .. })));
    let _ = alt_alone;

    // the theme's backdrop (or the rain setting's) behind everything; a skin's gradient on the window
    let whole = window;
    if let Some((top, bottom)) = app.theme.skin.fx.gradient {
        // as see-through as the window it paints
        let c = |c| kit::color(c, ui.t.bg, &ui.t.ansi).with_alpha(ui.t.window.a);
        let p = ui.px(whole);
        ui.scene.quad(bro_gfx::Quad::new(p, bro_gfx::Fill::Vertical(c(top), c(bottom))));
    }
    let (bd, _) = backdrop::choice(app);
    backdrop::draw(ui, whole, bd, ui.t.bg);
    // everything else above the backdrop (its glyphs would otherwise draw over this layer's panels)
    ui.layer();

    // the content layer the sessions sit on (WinUI's frame): a step up from the window, its top-left corner
    // rounded where it meets the sidebar and the tab row (or the window buttons' row)
    {
        // (follows the sidebar as it slides in or out)
        let x = side_r.x + sidebar::slide_width(ui, side_r.w, side.resizing);
        let y = if strip_r.h > 0.0 {
            strip_r.bottom()
        } else if caption_r.h > 0.0 {
            caption_r.bottom()
        } else {
            window.y
        };
        let lr = Rect::new(x, y, (window.right() - x).max(0.0), (window.bottom() - y).max(0.0));
        let corner = if side_r.w > 0.0 || strip_r.h > 0.0 || caption_r.h > 0.0 { kit::radius::OVERLAY } else { 0.0 };
        let corners = bro_gfx::Corners { tl: corner, tr: 0.0, br: 0.0, bl: 0.0 };
        ui.glass(lr, corners, ui.t.layer);
        if side_r.w > 0.0 {
            ui.vline(lr.x, lr.y + corner, lr.h - corner, ui.t.stroke);
        }
        if strip_r.h <= 0.0 && side_r.w > 0.0 {
            let p = ui.px(lr);
            let w = ui.scale.round().max(1.0);
            ui.scene.quad(bro_gfx::Quad::new(bro_gfx::Rect::new(p.x, p.y, p.w + 2.0 * w, p.h + 2.0 * w), bro_gfx::Color::TRANSPARENT).corners(corners.scale(ui.scale)).border(w, ui.t.stroke));
        }
    }
    // sidebar
    sidebar::draw_sliding(app, ui, side_r, prefs.sidebar_width, side, focused_window, prefs.media_open && !git.open, media.unseen, icons);
    let from = ui.group_start();
    // the session tabs, their line carried on under the window's buttons
    if strip_r.h > 0.0 {
        let (tabs, slot) = strip_r.split_right(toggle_w);
        // Even a long project name and both scroll arrows must leave the icon clickable.
        ui.clip(Rect { w: tabs.w, x: tabs.x, ..window }, 0.0);
        strip::draw(app, ui, tabs, window.h, icons);
        ui.unclip();
        if !slot.is_empty() {
            chrome::layout_toggle(app, ui, Rect { y: slot.y + strip::TOP, h: strip::ROW, ..slot });
        }
        if slot.w + caption_r.w > 0.0 {
            ui.hline(tabs.right(), strip_r.bottom() - ui.hair(), slot.w + caption_r.w, ui.t.stroke);
        }
    }
    // sessions
    if let Some(area) = handoff_area { browser::draw_handoffs(app.browser_handoffs.selected, ui, area, &handoffs); }
    let mut painted = chrome::Painted::default();
    if app.tabs.is_empty() && away {
        visit::body(app, ui, body);
    } else if app.tabs.is_empty() {
        welcome::draw(app, ui, Rect::new(body.x - layout::MARGIN, body.y - layout::MARGIN, body.w + 2.0 * layout::MARGIN, body.h + 2.0 * layout::MARGIN), focused_window);
    } else {
        let active = app.focused().filter(|_| !app.side_focus);
        for st in panes.values_mut() { st.focus.git = None; }
        if let Some(id) = active { panes.entry(id).or_default().focus.git = git.badge(); }
        if !bar.is_empty() { chrome::layout_bar(app, ui, bar); }
        ui.clip(viewport, 0.0);
        painted = chrome::draw_panes(app, ui, layout, panes, tui, focused_window && !git.focused, media, apps, icons);
        chrome::draw_edges(app, ui, layout);
        ui.unclip();
        chrome::scrollbar(ui, layout);
    }
    // another computer's workspace comes in over a moment, in place of a cut
    if arriving < 1.0 {
        ui.transform_since(from, body.center(), 1.0, Point::new(0.0, (1.0 - arriving) * 6.0), arriving);
        ui.anim.moving = true;
    }
    // pictures and videos beside the sessions (video and animations only run while you can see them)
    media.set_active((media_r.w > 0.0 && !git.open || media.expanded) && focused_window);
    // a dialog over the panel takes its menu away
    if app.overlay.is_open() {
        media.close_menu();
    }
    if git.open {
        let r = if git_floating {
            let top = caption_r.bottom().max(strip_r.bottom()).max(window.y);
            let w = if git.covers_sessions() { window.w } else { prefs.git_width.max(380.0).min(window.w) };
            Rect::new(window.right() - w, top, w, (window.bottom() - top).max(0.0))
        } else { media_r };
        git.draw(ui, r, focused_window && !overlay_open, git_floating);
    } else if media_r.w > 0.0 && !media.expanded {
        let focus = app.focused().and_then(|id| media::owner(app, id));
        let key = app.keymap.primary(crate::keymap::Act::Media);
        media.draw(ui, media_r, focus.as_ref(), &key);
    }
    // filling the window: its bar keeps clear of the window's buttons and is where the window drags from
    let mut expanded_bar = None;
    if media.expanded {
        let focus = app.focused().and_then(|id| media::owner(app, id));
        let buttons = if buttons.is_some() { caption_r } else { Rect::ZERO };
        expanded_bar = Some(media.draw_expanded(ui, window, buttons, focus.as_ref()));
    }
    // toasts go under a dialog (as in the terminal UI) but over everything else, the launcher included: `draw`
    // paints them here when a dialog is open, `hints::draw` (via `toasts::draw_late`) otherwise
    toasts::draw(app, ui, window);
    let grid = overlays::draw(app, ui, tui, window, body, focused_window, icons);
    if media.expanded {
        toasts::draw_late(app, ui, window);
    } else {
        hints::draw(app, ui, layout);
    }
    if !app.overlay.is_open() { theme_editor::draw(app, ui, window, &layout.panes); }
    // the window's buttons over everything (they work under a dialog too), and where the window drags from: the
    // sidebar's header and the tab row, wherever nothing clickable is
    if let Some(maximized) = buttons
        && caption_r.w > 0.0
    {
        ui.layer();
        caption::draw(ui, caption_r, focused_window, maximized);
        let row = Rect::new(side_r.right(), window.y, (caption_r.x - side_r.right()).max(0.0), caption_r.h.max(strip_r.h));
        let head = Rect::new(side_r.x, side_r.y, side_r.w, sidebar::HEAD_BOTTOM);
        let areas = match expanded_bar {
            Some(bar) => [Rect::new(bar.x, bar.y, (caption_r.x - bar.x).max(0.0), bar.h), Rect::ZERO],
            None => [row, head],
        };
        let drag = areas.into_iter().filter(|r| r.w > 0.0 && r.h > 0.0).collect();
        caption::zones(caption_r, drag, ui.hits.iter().map(|h| h.rect));
    } else {
        caption::clear();
    }
    (grid, painted)
}

impl ApplicationHandler<UserEvent> for Gui {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // a see-through material asks for a window and a swap chain with alpha up front (the first frame puts the
        // rest on: the backdrop, the fills, the text)
        let see_through = self.app.svc.settings().material.see_through();
        let w = match window::create(el, &self.prefs, see_through) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                startup::failed(&format!("couldn't open a window: {e}"));
                el.exit();
                return;
            }
        };
        self.scale = w.scale_factor() as f32;
        window::style(&w, self.tokens.bg, self.tokens.light, bro_core::config::Material::Solid);
        window::remember_handle(&w);
        self.occluded = false;
        self.redraw = redraw::Redraw::default();
        let size = w.inner_size();
        self.see_through_tried = see_through;
        self.window_see_through = see_through;
        // without the graphics APIs whose driver crashed a window here before
        match Renderer::with_options(w.clone(), size.width, size.height, bro_gfx::Options { vsync: true, transparent: see_through, skip: startup::skip() }) {
            Ok(renderer) => {
                let gpu = &renderer.adapter_info;
                crate::perf::note(format!("window draws on {} ({:?})", gpu.name, gpu.backend));
                let mono =crate::fonts::get(self.app.svc.settings().font.as_deref().unwrap_or("jetbrains-mono")).or_else(|| crate::fonts::get("jetbrains-mono")).map(|f| f.data).unwrap_or(&[]);
                let mut text = Text::new(mono, crate::fonts::SYMBOLS.data, true);
                text.set_antialias(window::text_antialias(renderer.subpixel_text() && !renderer.see_through()));
                self.gfx = Some(Gfx { renderer, text, scene: Scene::new() });
                self.font_id = self.app.svc.settings().font.or(Some("jetbrains-mono".into()));
            }
            Err(e) => {
                startup::failed(&format!("couldn't start the graphics: {e}"));
                el.exit();
                return;
            }
        }
        w.set_ime_allowed(true);
        self.window = Some(w.clone());
        self.cursor = None;
        self.icons_init();
        self.redraw();
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::App(ev) => spaces::event(self, 0, ev),
            UserEvent::Far(space, ev) => spaces::event(self, space, ev),
            UserEvent::Wake => self.dirty = true,
            UserEvent::Page(m) => self.page_msg(m),
            UserEvent::Apps(m) => self.apps_msg(m),
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.browser_closed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.browser = None;
            self.dirty = true;
        }
        if let Some(url) = self.browser_url.take() {
            if let Some(browser) = &mut self.browser {
                browser.open(&url);
            } else if let Some(window) = self.window.clone() {
                let wake = self.browser_wake.clone();
                match browser::Browser::new(&window, &url, self.browser_closed.clone(), move || { let _ = wake.send_event(UserEvent::Wake); }) {
                    Ok(browser) => self.browser = Some(browser),
                    Err(error) => self.app.toast(crate::alerts::Kind::Error, format!("Browser: {error}")),
                }
            }
        }
        if let (Some(browser), Some(window)) = (&mut self.browser, &self.window) {
            browser.fit(window);
        }
        if self.swap_window {
            self.swap_window(el);
        }
        self.pages.idle();
        spaces::follow(self);
        spaces::step(self);
        if self.gfx.is_some() && self.first_frame_done {
            script::step(self);
        }
        // the terminal UI ticks when its wait runs out; here redraws wake the loop first, so tick on the clock
        let before = self.app.display_state();
        if self.last_tick.elapsed() >= Duration::from_secs(30) || self.app.pane_poll_wait().is_zero() {
            self.tick();
        }
        // a new minute: the clock in the sidebar changes
        let minute = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_secs() / 60).unwrap_or(0);
        if minute != self.minute {
            self.minute = minute;
            self.dirty = true;
        }
        self.after_events();
        self.dirty |= before != self.app.display_state();
        if self.app.quit {
            el.exit();
            return;
        }
        // what waited for the clock (spinners, other sessions' output) is due
        let now = Instant::now();
        if self.due.is_some_and(|at| at <= now) || self.frame_wake.is_some_and(|at| at <= now) {
            self.dirty = true;
        }
        if (self.dirty || self.shot_pending())
            && !(self.occluded && self.first_frame_done)
            && self.redraw_hold(now).is_none()
            && let Some(w) = &self.window
            && self.redraw.request()
        {
            w.request_redraw();
        }
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + self.next_wake()));
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // a window swapped out still reports (losing focus, going away): only the current one counts
        if self.window.as_ref().is_some_and(|w| w.id() != id) {
            return;
        }
        // the person is here, so the display is too: a hold on redraws ends
        if matches!(event, WindowEvent::KeyboardInput { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::Focused(true) | WindowEvent::Ime(_) | WindowEvent::Resized(_)) {
            self.stall.clear();
            if !matches!(event, WindowEvent::CursorMoved { .. }) || self.drag.is_some() {
                self.pacing.until = None;
            }
        }
        match event {
            WindowEvent::CloseRequested => {
                // like quit: confirm when sessions are running
                self.app.run_act(crate::keymap::Act::Quit);
                if self.app.quit {
                    el.exit();
                }
                self.redraw();
            }
            WindowEvent::Resized(s) => {
                if let Some(g) = &mut self.gfx {
                    g.renderer.resize(s.width, s.height);
                }
                self.prefs.note_size(self.window.as_deref());
                // draw right away so live resizing doesn't smear
                self.frame();
            }
            WindowEvent::Moved(_) => {
                self.prefs.note_size(self.window.as_deref());
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                if !occluded { self.redraw(); }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = scale_factor as f32;
                self.font_px = 0.0;
                self.redraw();
            }
            WindowEvent::Focused(f) => {
                self.focused_window = f;
                use crossterm::event::Event as CEvent;
                self.app_event(Event::Input(if f { CEvent::FocusGained } else { CEvent::FocusLost }));
                if !f {
                    self.app.dictation.release_shortcut();
                    self.alt_alone = false;
                    // every drag ends with the focus (a held tile edge too, which the terminal UI kept); a panel's
                    // edge keeps the width it was dragged to
                    if matches!(self.drag.take(), Some(Drag::Sidebar { .. } | Drag::Media { .. } | Drag::Git { .. })) {
                        self.prefs.save(self.persists());
                    }
                    self.pressing = false;
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                let held_dictation_chord = self.mods.contains(focus::dictation_modifiers());
                let was_alt = self.mods.alt_key();
                self.mods = m.state();
                if held_dictation_chord && !self.mods.contains(focus::dictation_modifiers()) && self.app.dictation.release_shortcut() {
                    self.redraw();
                }
                let alt_only = m.state() == ModifiersState::ALT;
                if alt_only && !was_alt {
                    self.alt_alone = true;
                    self.app_event(Event::Alt(true));
                } else if !m.state().alt_key() && was_alt {
                    self.alt_alone = false;
                    self.app_event(Event::Alt(false));
                }
            }
            WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                if is_synthetic {
                    return;
                }
                if !git::active(self) && !find::editing(self) && focus::dictation_key(self, &event) {
                    self.redraw();
                    return;
                }
                if input::modifier_key(&event).is_some() {
                    return;
                }
                self.alt_alone = false;
                if event.state == ElementState::Pressed && self.gui_key(&event) {
                    self.redraw();
                    return;
                }
                if let Some(k) = input::key(&event, self.mods) {
                    self.key(k);
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                self.app.touched();
                // typed text ends a selection, like a key or a paste
                mouse::clear_selections(self, None);
                mouse::type_text(self, &text);
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = Point::new(position.x as f32 / self.scale, position.y as f32 / self.scale);
                let previous = self.pointer.replace(p);
                let woke = self.app.touched();
                mouse::moved(self, p);
                if woke || previous.is_none_or(|old| mouse::hover_changed(self, old, p)) {
                    self.redraw();
                }
                self.update_hover();
            }
            WindowEvent::CursorLeft { .. } => {
                self.pointer = None;
                self.redraw();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // a click on the window, not in an HTML preview's page: the keys are bro's again
                if state == ElementState::Pressed {
                    self.pages.focus_window();
                    self.apps.focus_window();
                }
                let Some(p) = self.pointer else { return };
                match state {
                    // a click that wakes the summary screensaver does only that, as in the terminal UI
                    ElementState::Pressed if self.app.touched() => {}
                    ElementState::Pressed => {
                        self.pressing = button == MouseButton::Left;
                        mouse::pressed(self, p, button);
                    }
                    ElementState::Released => {
                        self.pressing = false;
                        mouse::released(self, p, button);
                    }
                }
                self.redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let Some(p) = self.pointer else { return };
                let delta = scroll::Wheel::from_event(delta, self.scale);
                if self.app.touched() {
                    self.redraw();
                    return;
                }
                mouse::wheel(self, p, delta);
                self.redraw();
            }
            WindowEvent::DroppedFile(path) => {
                // a drop pastes its path: a touch, and the end of a selection, like a paste
                self.app.touched();
                mouse::clear_selections(self, None);
                mouse::dropped(self, path);
                self.redraw();
            }
            WindowEvent::RedrawRequested => {
                self.redraw.received();
                self.dirty = false;
                self.frame();
            }
            _ => {}
        }
    }


    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.pages.reset();
        self.apps.reset();
        self.prefs.note_size(self.window.as_deref());
        // sessions and services stop after the loop (the bridge may take a few seconds): out of sight, not frozen
        if let Some(w) = &self.window {
            w.set_visible(false);
        }
    }
}

impl Gui {
    /// Keys the desktop app handles itself before the workspace sees them: font size, copy, fullscreen, and a
    /// keyboard's browser back / forward keys (the mouse's back / forward buttons' history, as the terminal UI has
    /// them on Windows).
    fn gui_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        use winit::keyboard::{Key, NamedKey};
        if git::active(self) {
            #[cfg(target_os = "macos")]
            if self.mods.super_key() && let Key::Character(c) = &ev.logical_key
                && let Some(ch) = c.chars().next().filter(|ch| matches!(ch.to_ascii_lowercase(), 'a' | 'c' | 'x' | 'v'))
            {
                return git::key(self, crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Char(ch), crossterm::event::KeyModifiers::CONTROL));
            }
            if let Some(k) = input::key(ev, self.mods) { return git::key(self, k); }
        }
        #[cfg(target_os = "macos")]
        if self.mods.super_key() && !self.mods.alt_key() && !self.mods.control_key() && !self.mods.shift_key()
            && let Key::Character(c) = &ev.logical_key
            && let Some(ch) = c.chars().next().filter(|ch| matches!(ch.to_ascii_lowercase(), 'f' | 'a' | 'c' | 'x' | 'v'))
            && find::key(self, crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Char(ch), crossterm::event::KeyModifiers::CONTROL))
        { return true; }
        if let Some(k) = input::key(ev, self.mods) && find::key(self, k) { return true; }
        if self.media.expanded && !self.app.overlay.is_open() && ev.logical_key != Key::Named(NamedKey::F11) {
            return false;
        }
        let ctrl = self.mods.control_key();
        let shift = self.mods.shift_key();
        let alt = self.mods.alt_key();
        if self.app.theme_editor.as_ref().is_some_and(|e|!e.minimized && e.field!=crate::theme::editor::Field::None)
            && !alt && (ctrl || (cfg!(target_os="macos") && self.mods.super_key())) {
            if let Key::Character(c)=&ev.logical_key {
                if let Some(ch)=c.chars().next().filter(|c|matches!(c.to_ascii_lowercase(),'a'|'c'|'x'|'v')) {
                    let key=crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Char(ch.to_ascii_lowercase()),crossterm::event::KeyModifiers::CONTROL);
                    self.app_event(Event::Input(crossterm::event::Event::Key(key)));return true;
                }
            }
        }
        // macOS: cmd+c copies the selection and cmd+v pastes, as every Mac app does (the workspace's own paste)
        #[cfg(target_os = "macos")]
        if self.mods.super_key() && !ctrl && !alt {
            match &ev.logical_key {
                Key::Character(c) if c.eq_ignore_ascii_case("c") => return mouse::copy_selection(self),
                Key::Character(c) if c.eq_ignore_ascii_case("x") => return focus::cut(self),
                // select all: the reply box's, as ctrl+a is elsewhere
                Key::Character(c) if c.eq_ignore_ascii_case("a") => {
                    let k = crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Char('a'), crossterm::event::KeyModifiers::CONTROL);
                    self.app_event(Event::Input(crossterm::event::Event::Key(k)));
                    return true;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("v") => {
                    let k = crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Char('v'), crossterm::event::KeyModifiers::CONTROL);
                    self.app_event(Event::Input(crossterm::event::Event::Key(k)));
                    return true;
                }
                _ => {}
            }
        }
        match &ev.logical_key {
            Key::Named(n @ (NamedKey::BrowserBack | NamedKey::BrowserForward)) => {
                self.app_event(Event::Navigate(*n == NamedKey::BrowserBack));
                true
            }
            // terminal font size: ctrl+= / ctrl+- / ctrl+0 (ctrl+shift on terminals would reach programs)
            Key::Character(c) if ctrl && !alt && (c == "=" || c == "+") => {
                self.prefs.font_size = (self.prefs.font_size + 1.0).min(32.0);
                true
            }
            Key::Character(c) if ctrl && !alt && c == "-" => {
                self.prefs.font_size = (self.prefs.font_size - 1.0).max(8.0);
                true
            }
            Key::Character(c) if ctrl && !alt && c == "0" => {
                self.prefs.font_size = prefs::DEFAULT_FONT_SIZE;
                true
            }
            // copy the selection: ctrl+shift+c, or ctrl+c while something is selected
            Key::Character(c) if ctrl && !alt && c.eq_ignore_ascii_case("c") && (shift || mouse::has_selection(self)) => mouse::copy_selection(self),
            // cut what's selected in a focus view's reply box (nothing selected: the key goes on as before)
            Key::Character(c) if ctrl && !alt && !shift && c.eq_ignore_ascii_case("x") => focus::cut(self),
            Key::Named(NamedKey::F11) => {
                self.fullscreen();
                true
            }
            _ => false,
        }
    }

    fn fullscreen(&self) {
        if let Some(w) = &self.window {
            let full = w.fullscreen().is_some();
            w.set_fullscreen(if full { None } else { Some(winit::window::Fullscreen::Borderless(None)) });
        }
    }

    fn icons_init(&mut self) {
        crate::icons::retint(self.app.theme.is_light());
    }
}
