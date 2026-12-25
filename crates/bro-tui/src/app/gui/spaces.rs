//! The window's workspaces: this computer's own, and one for each other computer it is working on.
//!
//! One is on screen; the others are parked with everything in them, so going back to one is a matter of swapping it
//! in. Where the window should be is the switcher's to say (`services::visit::At`); [`follow`] makes it so. Parked,
//! this computer's workspace goes on as it would behind another window: its sessions' output is read, its phones are
//! answered, agents that stopped are resumed. Another computer's rests its line, and goes after a while.

use super::{Gui, PaneState, UserEvent, layout};
use crate::app::App;
use crate::layout::PaneId;
use crate::pane::Event;
use crate::services::visit::{At, Place, Way};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use winit::event_loop::EventLoopProxy;

/// A computer left this long ago is let go of: its line closes.
const KEEP: Duration = Duration::from_secs(10 * 60);
/// Each workspace numbers its panes from its own thousands, so nothing kept by pane mixes two of them up.
const PANES: PaneId = 1_000_000;

struct Parked {
    app: App,
    panes: HashMap<PaneId, PaneState>,
    scroll: layout::Scroll,
    ticked: Instant,
}

struct Space {
    id: u64,
    /// None: this computer.
    place: Option<Place>,
    /// None while it's the one on screen.
    parked: Option<Box<Parked>>,
    left: Instant,
    arrived: bool,
}

pub struct Spaces {
    list: Vec<Space>,
    /// The one on screen, by its place in `list`.
    at: usize,
    next: u64,
    proxy: EventLoopProxy<UserEvent>,
}

impl Spaces {
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> Spaces {
        Spaces { list: vec![Space { id: 0, place: None, parked: None, left: Instant::now(), arrived: true }], at: 0, next: 1, proxy }
    }

    /// This computer's workspace, while another one is on screen.
    pub fn home(&self) -> Option<&App> {
        self.list[0].parked.as_ref().map(|p| &p.app)
    }

    fn parked(&mut self, id: u64) -> Option<&mut Parked> {
        self.list.iter_mut().find(|s| s.id == id)?.parked.as_deref_mut()
    }

    fn find(&self, place: &Place) -> Option<usize> {
        self.list.iter().position(|s| s.place.as_ref().is_some_and(|p| p.id == place.id && p.account == place.account))
    }

    /// When a parked workspace next wants the loop.
    pub fn wake(&self) -> Option<Duration> {
        self.list.iter().filter_map(|s| {
            let p = s.parked.as_ref()?;
            Some(p.app.pane_poll_wait().min(Duration::from_secs(30).saturating_sub(p.ticked.elapsed())))
        }).min()
    }
}

/// Something came for workspace `space`.
pub fn event(g: &mut Gui, space: u64, ev: Event) {
    if g.spaces.list[g.spaces.at].id == space {
        return g.app_event(ev);
    }
    // a folder opened from the shell is this computer's: the window comes back for it
    if space == 0 && matches!(ev, Event::OpenProject(_)) {
        g.app.svc.come_back();
        follow(g);
        return g.app_event(ev);
    }
    let settings = matches!(ev, Event::Services);
    let theme = matches!(ev, Event::ThemeFilesChanged);
    let Some(p) = g.spaces.parked(space) else { return };
    p.app.handle(ev);
    // what the services say (the switcher's list, a computer answering, the settings) and the theme on disk are the
    // window's too
    if space == 0 && (settings || theme) {
        if theme {
            g.app.theme = p.app.theme.clone();
        }
        g.app.svc.follow_home();
        g.dirty = true;
    }
}

/// Be where the switcher says.
pub fn follow(g: &mut Gui) {
    if !crate::app::switcher::in_window() {
        return;
    }
    let at = g.app.svc.home().state().visit.at.clone();
    let to = match at.place() {
        None => 0,
        Some(place) => match g.spaces.find(place) {
            Some(i) => i,
            None => open(g, place.clone()),
        },
    };
    if to != g.spaces.at {
        show(g, to);
    }
    if let At::There { way: Way::Window(on), .. } = at
        && !std::mem::replace(&mut g.spaces.list[to].arrived, true)
    {
        g.app.arrive(on);
        layout::new_stage();
        g.dirty = true;
    }
}

/// An empty workspace for a computer the window is on its way to.
fn open(g: &mut Gui, place: Place) -> usize {
    let id = g.spaces.next;
    g.spaces.next += 1;
    let (tx, rx) = std::sync::mpsc::channel();
    let proxy = g.spaces.proxy.clone();
    let _ = std::thread::Builder::new().name("bro-gui-far".into()).spawn(move || {
        crate::util::prioritize_thread(true);
        while let Ok(ev) = rx.recv() {
            if proxy.send_event(UserEvent::Far(id, ev)).is_err() {
                break;
            }
        }
    });
    let app = App::on_computer(g.spaces.home().unwrap_or(&g.app), place.clone(), tx, id * PANES + 1);
    let parked = Parked { app, panes: HashMap::new(), scroll: Default::default(), ticked: Instant::now() };
    g.spaces.list.push(Space { id, place: Some(place), parked: Some(Box::new(parked)), left: Instant::now(), arrived: false });
    g.spaces.list.len() - 1
}

fn rest(app: &App, resting: bool) {
    if let Some(on) = app.svc.computer() {
        on.link.rest(resting);
    }
}

/// Put workspace `to` on screen and park the one that was.
fn show(g: &mut Gui, to: usize) {
    let Some(mut p) = g.spaces.list[to].parked.take() else { return };
    // what was under the pointer or half done stays behind
    g.drag = None;
    g.pressing = false;
    g.link_press = None;
    g.context_menu = None;
    g.hits.clear();
    super::mouse::clear_selections(g, None);
    g.media.expanded = false;
    g.media.focus = false;
    g.media.close_menu();
    g.git.close();
    g.app.dictation.cancel_all();
    g.app.overlay = Default::default();
    g.app.prefix_armed = false;
    g.app.leave_sidebar();

    p.app.look_like(&g.app);
    std::mem::swap(&mut g.app, &mut p.app);
    std::mem::swap(&mut g.panes, &mut p.panes);
    std::mem::swap(&mut g.layout.scroll, &mut p.scroll);
    p.ticked = Instant::now();
    // nobody is looking at a session out of sight, however focused the window is
    p.app.term_focused = false;
    rest(&p.app, true);
    rest(&g.app, false);
    let from = std::mem::replace(&mut g.spaces.at, to);
    let old = &mut g.spaces.list[from];
    old.parked = Some(p);
    old.left = Instant::now();
    g.last_tick = Instant::now();
    g.shown_at = Some(Instant::now());
    layout::new_stage();
    g.dirty = true;
}

/// Once a loop: the parked workspaces' own housekeeping, and the ones that are done with go.
pub fn step(g: &mut Gui) {
    let mut said = vec![];
    let mut quit = false;
    let listing = matches!(g.app.overlay, crate::app::Overlay::Computers(_));
    for s in &mut g.spaces.list {
        let Some(p) = s.parked.as_deref_mut() else { continue };
        if p.ticked.elapsed() >= Duration::from_secs(30) || p.app.pane_poll_wait().is_zero() {
            p.ticked = Instant::now();
            p.app.poll_panes(false);
        }
        p.app.after_events();
        requests(&p.app);
        if s.id == 0 {
            quit = p.app.quit;
            if listing {
                g.app.waiting_at_home = p.app.live_infos().iter().filter(|l| crate::sidebar::needs_you(l)).count();
            }
            // what this computer has to say, said where you are
            said = p.app.toasts.items.drain(..).collect();
        } else {
            p.app.toasts.items.clear();
        }
    }
    for t in said {
        g.app.toasts.push(t.kind, t.text);
        g.dirty = true;
    }
    if quit {
        g.app.svc.come_back();
        follow(g);
    }
    // quitting is this computer's to do: its sessions are the ones that may need asking about
    if g.app.is_away() && g.app.quit {
        g.app.quit = false;
        g.app.svc.come_back();
        follow(g);
        g.app.run_act(crate::keymap::Act::Quit);
    }
    sweep(g);
}

/// Copies a program out of sight asked for still reach the clipboard, as they do from behind another window.
fn requests(app: &App) {
    for p in app.panes.values() {
        if let Some(m) = p.as_term_ref().and_then(|t| t.mirror()).and_then(|m| super::term::mirror::Mirror::of(m.as_ref()))
            && let Some(text) = m.take_requests().clipboard
        {
            super::window::set_clipboard(&text);
        }
    }
}

/// Let go of computers left a while ago, ones that never answered, and ones on an account signed out of here.
fn sweep(g: &mut Gui) {
    if g.spaces.list.len() < 2 {
        return;
    }
    let here = g.spaces.list[g.spaces.at].id;
    let accounts: Option<Vec<String>> = {
        let st = g.app.svc.home().state();
        st.visit.checked.then(|| st.visit.accounts.iter().map(|a| a.id.clone()).collect())
    };
    let gone = |s: &Space| {
        let Some(place) = &s.place else { return false };
        let signed_out = !place.account.is_empty() && accounts.as_ref().is_some_and(|a| !a.contains(&place.account));
        s.id != here && (!s.arrived || signed_out || s.left.elapsed() >= KEEP)
    };
    g.spaces.list.retain(|s| !gone(s));
    g.spaces.at = g.spaces.list.iter().position(|s| s.id == here).unwrap_or(0);
}

/// Back to this computer's workspace for good, the others let go of (their sessions run on).
pub fn close(g: &mut Gui) {
    if g.spaces.at != 0 {
        show(g, 0);
    }
    g.spaces.list.truncate(1);
}

#[cfg(all(test, windows))]
mod tests;
