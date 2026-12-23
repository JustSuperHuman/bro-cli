//! Back/forward through what you looked at, like a browser: the mouse's back/forward buttons (and a keyboard's
//! browser keys) step through recently focused sessions, the grids you tiled (every session, or one project's),
//! the list of every session and the new-session screen. A full-screen (zoomed) view stays full screen while you step; in your own stack
//! of sessions only the stacked ones are stepped through.

use super::App;
use super::overlays::Overlay;
use crate::layout::{Node, PaneId};
use crate::pane::Place;

/// Entries kept; older ones fall off the back.
const MAX: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Seen {
    Pane(PaneId),
    /// a grid (every session, or one project's: the project tabs) with this session focused
    Grid(Option<String>, PaneId),
    /// the new-session screen
    NewSession,
    /// the list of every session
    SessionList,
}

#[derive(Default)]
pub(crate) struct History {
    entries: Vec<Seen>,
    /// where you are in `entries`
    at: usize,
}

impl History {
    /// Note what's on screen now. A new view drops the forward entries, like following a link.
    fn record(&mut self, now: Seen) {
        if self.entries.get(self.at) == Some(&now) {
            return;
        }
        // a new-session screen closed without starting anything isn't somewhere you went
        if self.at > 0 && self.entries.get(self.at) == Some(&Seen::NewSession) && self.entries[self.at - 1] == now {
            self.entries.truncate(self.at);
            self.at -= 1;
            return;
        }
        self.entries.truncate(self.at + 1);
        self.entries.push(now);
        if self.entries.len() > MAX {
            self.entries.drain(..self.entries.len() - MAX);
        }
        self.at = self.entries.len() - 1;
    }

    /// The nearest entry behind (`back`) or ahead of where you are that `ok` accepts.
    fn step(&self, back: bool, ok: impl Fn(&Seen) -> bool) -> Option<usize> {
        if back {
            (0..self.at.min(self.entries.len())).rev().find(|&i| ok(&self.entries[i]))
        } else {
            (self.at + 1..self.entries.len()).find(|&i| ok(&self.entries[i]))
        }
    }
}

impl App {
    /// What's on screen for history: the new-session screen while it's open, a grid you tiled, else the
    /// focused session.
    fn seen_now(&self) -> Option<Seen> {
        if matches!(self.overlay, Overlay::Launcher(_)) {
            return Some(Seen::NewSession);
        }
        if self.overlay.visible_session_list().is_some() {
            return Some(Seen::SessionList);
        }
        let focus = self.focused()?;
        Some(if self.tile_all { Seen::Grid(self.tile_project.clone(), focus) } else { Seen::Pane(focus) })
    }

    /// After each batch of events: remember a view you moved to.
    pub(crate) fn record_view(&mut self) {
        if let Some(now) = self.seen_now() {
            self.history.record(now);
        }
    }

    fn full_screen(&self) -> bool {
        if self.stacked() {
            self.stack_zoom
        } else {
            self.tabs.get(self.cur).is_some_and(|t| t.zoom)
        }
    }

    /// The mouse's back (`true`) or forward button.
    pub(crate) fn navigate(&mut self, back: bool) {
        // other overlays (a file preview, the palette…) close first, like a dialog in a browser
        if self.overlay.is_open() && !self.overlay.fills_body() {
            if self.overlay.visible_session_list().is_some() {
                self.confirm_answer(false);
            } else {
                self.overlay = Overlay::None;
            }
            return;
        }
        self.record_view();
        // your own stack keeps you in it; a grid steps to other grids and sessions freely
        let stacked = self.stacked() && !self.stack_zoom && !self.tile_all;
        let ok = |seen: &Seen| match seen {
            Seen::NewSession => true,
            Seen::SessionList => !stacked && self.panes.values().any(|p| p.is_terminal()),
            Seen::Pane(id) => self.panes.contains_key(id) && (!stacked || self.stack.contains(id)),
            Seen::Grid(_, id) => self.panes.contains_key(id) && !stacked,
        };
        let Some(i) = self.history.step(back, ok) else { return };
        self.history.at = i;
        match self.history.entries[i].clone() {
            Seen::NewSession => self.open_launcher(None, Place::Tab),
            Seen::SessionList => {
                self.overlay = Overlay::None;
                self.open_session_list();
            }
            Seen::Grid(project, id) => {
                if self.overlay.fills_body() {
                    self.overlay = Overlay::None;
                }
                self.leave_sidebar();
                let shown = match project {
                    Some(key) => self.show_project_tiles(&key, Some(id)),
                    None if self.tile_all && self.tile_project.is_none() => true,
                    None => {
                        self.toggle_tiles();
                        self.tile_all
                    }
                };
                if shown && self.stack.contains(&id) {
                    self.focus_pane(id);
                }
            }
            Seen::Pane(id) => {
                let full = self.full_screen();
                if self.overlay.fills_body() {
                    self.overlay = Overlay::None;
                }
                self.leave_sidebar();
                self.focus_pane(id);
                // a zoomed view zooms the session you step to (a lone pane is full screen already)
                if full
                    && !self.stacked()
                    && let Some(t) = self.tabs.get_mut(self.cur)
                    && !matches!(t.root, Node::Leaf(_))
                {
                    t.zoom = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_steps_back_and_forward_and_new_views_drop_the_forward_ones() {
        let mut h = History::default();
        for id in [1, 2, 3] {
            h.record(Seen::Pane(id));
        }
        h.record(Seen::Pane(3));
        assert_eq!(h.entries.len(), 3, "the same view isn't recorded twice");
        let any = |_: &Seen| true;
        h.at = h.step(true, any).unwrap();
        assert_eq!(h.entries[h.at], Seen::Pane(2));
        h.at = h.step(true, |s| *s != Seen::Pane(1)).unwrap_or(h.at);
        assert_eq!(h.entries[h.at], Seen::Pane(2), "nothing acceptable behind: stay");
        h.at = h.step(false, any).unwrap();
        assert_eq!(h.entries[h.at], Seen::Pane(3));
        assert!(h.step(false, any).is_none());
        h.at = h.step(true, any).unwrap();
        h.record(Seen::Pane(4));
        assert_eq!(h.entries, [Seen::Pane(1), Seen::Pane(2), Seen::Pane(4)]);
    }

    #[test]
    fn a_cancelled_new_session_screen_is_forgotten_but_a_used_one_stays() {
        let mut h = History::default();
        h.record(Seen::Pane(1));
        h.record(Seen::NewSession);
        h.record(Seen::Pane(1));
        assert_eq!(h.entries, [Seen::Pane(1)]);
        h.record(Seen::NewSession);
        h.record(Seen::Pane(2));
        assert_eq!(h.entries, [Seen::Pane(1), Seen::NewSession, Seen::Pane(2)]);
    }
}
