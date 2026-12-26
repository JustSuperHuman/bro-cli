//! All sessions in the app: opening the list (the sidebar's All sessions, the session counter, alt+0), keeping
//! it live from the sessions' own state, opening a session from it and coming back to it.

use super::{App, Overlay, SideHit};
use crate::layout::PaneId;
use crate::pane::{Activity, Place};
use crate::session_list::{Entry, Outcome, SessionList, State};
use crate::sidebar;

impl App {
    /// The list of every running session is on screen.
    pub(crate) fn session_list_open(&self) -> bool {
        matches!(self.overlay, Overlay::Sessions(_))
    }

    /// Show every running session as a list, the keys on the one you're on. Back from a session the list opened:
    /// the list as you left it. With none running, the new-session screen.
    pub(crate) fn open_session_list(&mut self) {
        if let Overlay::Launcher(launcher) = &mut self.overlay
            && let Some(list) = launcher.return_list.take()
        {
            self.return_to_list(list, None);
            return;
        }
        if !self.panes.values().any(|p| p.is_terminal()) {
            if !matches!(self.overlay, Overlay::Launcher(_)) {
                self.open_launcher(None, Place::Tab);
            }
            return;
        }
        self.leave_sidebar();
        if self.session_list_open() {
            return;
        }
        let on = self.focused().filter(|id| self.panes.get(id).is_some_and(|p| p.is_terminal()));
        let mut list = SessionList::new(on);
        list.set_entries(self.session_list_entries());
        if let Some((pane, filter, query)) = self.list_left.take()
            && Some(pane) == on
        {
            list.query = query;
            list.set_filter(filter);
            // (the session you answered no longer needs you: every session rather than an empty list)
            if list.view().is_empty() {
                list.query.clear();
                list.set_filter(Default::default());
            }
            list.sel = on.filter(|id| list.view().iter().any(|e| e.pane == *id)).or(list.sel);
        }
        self.sel = None;
        self.strip_sel = None;
        self.overlay = Overlay::Sessions(Box::new(list));
    }

    /// Before each draw: the list shows the sessions as they are now; with none left it closes.
    pub(crate) fn refresh_session_list(&mut self) {
        if !self.session_list_open() {
            return;
        }
        self.refresh_session_list_from(&self.sidebar_model());
    }

    pub(super) fn refresh_session_list_from(&mut self, model: &super::sessions::SidebarModel) {
        let entries = self.entries_from(model);
        if entries.is_empty() {
            self.overlay = Overlay::None;
            return;
        }
        if let Overlay::Sessions(v) = &mut self.overlay {
            v.set_entries(entries);
        }
    }

    /// Every running session as the list reads it: the ones that need you first, then the ones working, the ones
    /// that finished unseen and the idle ones, each group in sidebar order.
    pub(crate) fn session_list_entries(&self) -> Vec<Entry> {
        self.entries_from(&self.sidebar_model())
    }

    fn entries_from(&self, model: &super::sessions::SidebarModel) -> Vec<Entry> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut out: Vec<_> = model.ordered().filter_map(|l| self.session_entry(l, now_ms)).collect();
        out.sort_by_key(|e| e.state);
        out
    }

    /// The search results and the full-width workspace use the same session summary.
    pub(super) fn session_entry(&self, l: &sidebar::LiveInfo, now_ms: i64) -> Option<Entry> {
        let id = l.pane;
        let current = self.focused();
        let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let t = self.panes.get(&id)?.as_term_ref()?;
        let snap = t.insights();
        let facts = snap.as_ref().and_then(|s| s.facts.as_deref());
        let asks = sidebar::needs_you(l);
        let behind = l.background.0 + l.background.1 > 0;
        let state = if asks {
            State::NeedsYou
        } else if l.activity == Some(Activity::Working) || behind {
            State::Working
        } else if l.done && !l.put_away {
            State::Done
        } else {
            State::Idle
        };
        let view = self.pane_view(id).filter(|_| t.meta.harness.is_some());
        let reason = view.as_ref().and_then(|v| v.reason.as_deref()).map(clean).filter(|r| !r.is_empty());
        let recap = view.as_ref().and_then(|v| v.recap.as_ref()).map(|r| clean(&r.text)).filter(|r| !r.is_empty());
        let prompt = facts.and_then(|f| f.prompt.as_ref()).map(|p| clean(&p.text)).filter(|p| !p.is_empty());
        let summary = match state {
            State::NeedsYou => reason.or(recap).map(|r| ("Waiting for you", r)),
            // its own turn is over: what's still going behind it
            State::Working if l.activity != Some(Activity::Working) => Some(("Still running", sidebar::background_words(l.background.0, l.background.1))),
            State::Working => prompt.clone().map(|p| ("Working on", p)),
            State::Done | State::Idle => recap.map(|r| ("Last reply", r)).or_else(|| prompt.clone().map(|p| ("You asked", p))),
        };
        let open_secs = t.meta.started.elapsed().as_secs();
        let updated_secs = facts
            .and_then(|f| f.last_activity_ms)
            .map(|ms| ((now_ms - ms).max(0) / 1000) as u64)
            .or_else(|| self.state_secs(id))
            .unwrap_or(open_secs)
            .min(open_secs);
        Some(Entry {
            pane: id,
            title: sidebar::session_label(l),
            harness: l.harness,
            orchestrator: l.orchestrator,
            project_key: l.project_key.clone(),
            project_name: l.project_name.clone(),
            who: t.meta.label.clone(),
            state,
            timer: l.timer.filter(|_| asks),
            summary,
            prompt,
            branch: facts.and_then(|f| f.branch.clone()).filter(|b| !b.trim().is_empty()),
            cwd: crate::util::short_path(&t.meta.cwd, 64),
            updated_secs,
            open_secs,
            background: l.background,
            teammates: l.team.as_ref().map_or(0, |team| team.teammates().count()),
            current: current == Some(id),
        })
    }

    /// What the list asked for (a key, a click).
    pub(crate) fn session_list_outcome(&mut self, o: Outcome) {
        match o {
            Outcome::None => {}
            Outcome::Close => self.overlay = Overlay::None,
            Outcome::CloseSession(id) => {
                if let Overlay::Sessions(list) = &self.overlay
                    && list.view().iter().any(|e| e.pane == id)
                    && self.panes.get(&id).is_some_and(|p| p.is_terminal())
                {
                    self.ask_close(id);
                }
            }
            Outcome::Open(id) => self.open_from_list(id),
            Outcome::FullWidth => {
                let selected = self.overlay.visible_session_list().and_then(|v| v.sel);
                if self.overlay.visible_session_list().is_some_and(|v| v.entries.len() == 1) {
                    if let Some(id) = selected { self.open_from_list(id); }
                    return;
                }
                self.overlay = Overlay::None;
                self.show_all_tiles();
                if self.tile_all {
                    self.show_minimized = !self.minimized.is_empty();
                    self.retile(selected);
                    self.set_full_width(true);
                }
            }
            Outcome::Tiles => {
                self.overlay = Overlay::None;
                self.show_all_tiles();
                self.set_full_width(false);
            }
            Outcome::New => self.open_launcher(None, Place::Tab),
        }
    }

    pub(super) fn set_full_width(&mut self, on: bool) {
        self.full_width = on;
        self.stack_zoom = false;
        self.priority = None;
        self.leave_sidebar();
    }

    /// Closing a row returns to the same filter and search after either answer.
    pub(super) fn close_list_session(&mut self, id: PaneId, busy: bool) {
        use super::overlays::{Confirm, ConfirmAction};
        let Overlay::Sessions(list) = std::mem::take(&mut self.overlay) else { unreachable!() };
        let Some(entry) = list.entries.iter().find(|e| e.pane == id) else {
            self.overlay = Overlay::Sessions(list);
            return;
        };
        if busy || matches!(entry.state, State::NeedsYou | State::Working) {
            self.overlay = Overlay::Confirm(Confirm {
                text: format!("Close “{}”?", entry.title),
                detail: format!("Closing this session will stop its work in {}.", entry.project_name),
                action: ConfirmAction::CloseFromList(id, list),
            });
        } else {
            self.return_to_list(list, Some(id));
        }
    }

    pub(super) fn return_to_list(&mut self, mut list: Box<SessionList>, close: Option<PaneId>) {
        if let Some(id) = close.filter(|id| self.panes.get(id).is_some_and(|p| p.is_terminal())) {
            list.removing(id);
            self.end_session(id);
        }
        self.overlay = Overlay::Sessions(list);
        self.refresh_session_list();
    }

    /// Every session tiled (when it isn't already).
    pub(crate) fn show_all_tiles(&mut self) {
        if !(self.tile_all && self.tile_project.is_none()) {
            self.show_tab(super::project_tabs::StripTab::All);
        }
    }

    /// Show `id` on its own, remembering the list it came from: the back arrow before its tabs returns there.
    fn open_from_list(&mut self, id: PaneId) {
        let left = match &self.overlay {
            Overlay::Sessions(v) => Some((v.filter, v.query.clone())),
            _ => None,
        };
        self.overlay = Overlay::None;
        if !self.panes.contains_key(&id) {
            return;
        }
        self.clear_stack();
        self.go_session(id);
        self.list_left = left.map(|(filter, query)| (id, filter, query));
    }

    /// The session on screen was opened from the list: its tabs lead with a way back to it.
    pub(crate) fn list_back(&self) -> bool {
        !self.tile_all && self.list_left.as_ref().is_some_and(|(pane, ..)| self.focused() == Some(*pane))
    }

    /// A click beside the open list (the sidebar, the session tabs): going anywhere else closes it. All sessions
    /// and the sidebar's own switches leave it open.
    pub(crate) fn session_list_side_click(&mut self, hit: &SideHit) {
        if !self.session_list_open() {
            return;
        }
        let stays = matches!(
            hit,
            SideHit::Sessions
                | SideHit::Launcher
                | SideHit::Scope(super::project_tabs::StripTab::All)
                | SideHit::Fable
                | SideHit::UsageToggle
                | SideHit::Recent
                | SideHit::Minimized
                | SideHit::Dismiss(_)
                | SideHit::DismissAll
                | SideHit::Strip(super::project_tabs::StripHit::Minimized | super::project_tabs::StripHit::Scroll(_))
        );
        if !stays {
            self.overlay = Overlay::None;
        }
    }
}
