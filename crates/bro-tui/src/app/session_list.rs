//! All sessions in the app: a list, or the sessions themselves (tiled, or in one column), whichever you last picked;
//! both look as far back as its time filter says. Opening it (the sidebar's All sessions, the session counter,
//! alt+0), keeping it live from the sessions' own state, opening a session from the list and coming back to it.

use super::{App, Overlay, SideHit};
use bro_core::config::{Recency, SessionsView};
use std::time::Instant;
use crate::layout::PaneId;
use crate::pane::{Activity, Place};
use crate::session_list::{Entry, Outcome, SessionList, State};
use crate::sidebar;
use crate::ui;
use ratatui::{Frame, layout::Rect, text::Span};

impl App {
    /// The list of every running session is on screen.
    pub(crate) fn session_list_open(&self) -> bool {
        matches!(self.overlay, Overlay::Sessions(_))
    }

    /// All sessions, the way you last looked at them. Already looking at the live ones: the list.
    pub(crate) fn open_sessions(&mut self) {
        let returning = matches!(&self.overlay, Overlay::Launcher(l) if l.return_list.is_some());
        let view = self.svc.state().settings.sessions_view;
        let running = self.panes.values().filter(|p| p.is_terminal()).count();
        if returning || self.session_list_open() || view == SessionsView::List || running < 2 {
            self.open_session_list();
        } else if self.live_all() && !self.overlay.is_open() {
            self.show_sessions_as(SessionsView::List);
        } else {
            self.show_live(view, None);
        }
    }

    /// Switch All sessions between the list and the sessions themselves, and open it that way from now on.
    pub(crate) fn show_sessions_as(&mut self, view: SessionsView) {
        let mut settings = self.svc.settings();
        if settings.sessions_view != view {
            settings.sessions_view = view;
            self.svc.save_settings(settings);
        }
        if view == SessionsView::List {
            self.open_session_list();
        } else {
            let on = self.overlay.visible_session_list().and_then(|v| v.sel);
            self.show_live(view, on);
        }
    }

    /// How All sessions shows them now.
    pub(crate) fn sessions_view(&self) -> SessionsView {
        if self.overlay.visible_session_list().is_some() {
            SessionsView::List
        } else if self.full_width {
            SessionsView::Full
        } else {
            SessionsView::Grid
        }
    }

    /// The sessions the time filter leaves, tiled or in one column, with the keyboard on `on` (else where it was).
    fn show_live(&mut self, view: SessionsView, on: Option<PaneId>) {
        self.overlay = Overlay::None;
        self.show_all_tiles();
        if self.live_all() {
            let full = view == SessionsView::Full;
            if full {
                self.show_minimized = !self.minimized.is_empty();
            }
            self.retile(on);
            self.set_full_width(full);
        }
    }

    /// Every session's grid (or column) is what's under any overlay, rather than a project's or your own stack.
    pub(crate) fn live_all(&self) -> bool {
        self.tile_all && self.tile_project.is_none()
    }

    /// How far back All sessions looks.
    pub(crate) fn within(&self) -> Recency {
        self.svc.state().settings.sessions_within
    }

    /// Look this far back, listed and live, and from now on.
    pub(crate) fn set_within(&mut self, within: Recency) {
        let mut settings = self.svc.settings();
        if settings.sessions_within != within {
            settings.sessions_within = within;
            self.svc.save_settings(settings);
        }
        if let Some(list) = self.overlay.visible_session_list_mut() {
            list.set_within(within);
        }
        if self.live_all() {
            self.retile(None);
        }
    }

    /// Seconds since a session was last used: 0 while it (or something behind it) works; else since its last
    /// message, or its last output when it's a shell; and no longer than since you opened it here. (Not since it
    /// started: every session starts again with the server that holds them.)
    pub(super) fn used_secs(&self, l: &sidebar::LiveInfo, now_ms: i64) -> u64 {
        if l.working() { 0 } else { self.updated_secs(l.pane, now_ms) }
    }

    pub(super) fn updated_secs(&self, id: PaneId, now_ms: i64) -> u64 {
        let Some(t) = self.panes.get(&id).and_then(|p| p.as_term_ref()) else { return 0 };
        let open = t.meta.started.elapsed().as_secs();
        let said = t.last_activity_ms().map(|ms| ((now_ms - ms).max(0) / 1000) as u64);
        let quiet = || {
            let quiet = if t.meta.harness.is_none() {
                t.quiet().map(|d| d.as_secs())
            } else {
                // (the state it was in when this bro picked it up isn't a change)
                self.state_secs(id).filter(|s| s + 10 < t.here().as_secs())
            };
            quiet.map_or(open, |q| q.min(open))
        };
        let used = said.unwrap_or_else(quiet);
        self.touched.get(&id).map_or(used, |at| used.min(at.elapsed().as_secs()))
    }

    /// Running sessions the time filter leaves out (the minimized ones aside, while they're hidden).
    pub(crate) fn older_sessions(&self) -> Vec<PaneId> {
        self.older_in(&self.sidebar_model())
    }

    pub(crate) fn older_in(&self, model: &super::sessions::SidebarModel) -> Vec<PaneId> {
        let within = self.within();
        if within == Recency::All {
            return vec![];
        }
        let now_ms = crate::util::now_ms();
        model.live.iter()
            .filter(|l| self.show_minimized || !self.minimized.contains(&l.pane))
            .filter(|l| !within.admits(self.used_secs(l, now_ms)))
            .map(|l| l.pane)
            .collect()
    }

    /// Before each draw of the live view: a session that has gone quiet for long enough leaves it, one that's used
    /// again comes back. The one you're in stays.
    pub(super) fn follow_within(&mut self, model: &super::sessions::SidebarModel) {
        if !self.live_all() || self.within() == Recency::All {
            return;
        }
        let mut ids = self.tile_ids_in(model, None);
        if let Some(on) = self.focused().filter(|id| self.stack.contains(id) && !ids.contains(id) && self.panes.contains_key(id)) {
            self.touched.insert(on, Instant::now());
            ids = self.tile_ids_in(model, None);
        }
        // (the same ones in another order stay where they are)
        if ids.len() != self.stack.len() || ids.iter().any(|id| !self.stack.contains(id)) {
            self.stack_focus = self.focused().filter(|id| ids.contains(id)).or_else(|| ids.first().copied());
            self.stack = ids;
        }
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
        list.within = self.within();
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
            updated_secs: self.updated_secs(id, now_ms),
            used_secs: self.used_secs(l, now_ms),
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
                self.show_sessions_as(SessionsView::Full);
            }
            Outcome::Tiles => self.show_sessions_as(SessionsView::Grid),
            Outcome::Within(within) => self.set_within(within),
            Outcome::New => self.open_launcher(None, Place::Tab),
        }
    }

    /// The grid, or one column. For every session that's how All sessions opens from now on.
    pub(crate) fn toggle_full_width(&mut self) {
        let full = !self.full_width;
        if self.live_all() {
            self.show_sessions_as(if full { SessionsView::Full } else { SessionsView::Grid });
        } else {
            self.set_full_width(full);
        }
    }

    pub(super) fn set_full_width(&mut self, on: bool) {
        self.full_width = on;
        self.stack_zoom = false;
        self.priority = None;
        self.leave_sidebar();
    }

    /// How many sessions are live on screen, and of how many: "12 sessions", "5 of 12 sessions".
    pub(crate) fn live_words(&self, model: &super::sessions::SidebarModel) -> String {
        let (shown, older) = (self.stack.len(), self.older_in(model).len());
        let all = shown + older;
        let noun = if all == 1 { "session" } else { "sessions" };
        if older > 0 { format!("{shown} of {all} {noun}") } else { format!("{all} {noun}") }
    }

    /// The terminal's bar has room for the view switch (else the one beside All sessions is there).
    pub(super) fn live_bar_switches(&self) -> bool {
        self.live_bar.height > 0 && self.live_bar.width >= crate::session_list::TIME_W + 20
    }

    /// Over the live sessions in the terminal: how far back they go, how many that is, and the ways to see them.
    pub(super) fn draw_live_bar(&mut self, f: &mut Frame) {
        let (t, bar) = (self.theme.clone(), self.live_bar);
        let time = Rect { width: crate::session_list::TIME_W.min(bar.width), ..bar };
        for (r, within) in crate::session_list::time_strip(f, time, self.within(), Some(self.hover), &t) {
            self.side_hits.push((r, SideHit::Within(within)));
        }
        let mut end = bar.right();
        if self.live_bar_switches() {
            let now = self.sessions_view();
            let short = bar.width < crate::session_list::TIME_W + 26;
            for view in SessionsView::EVERY.into_iter().rev() {
                let text = format!(" {} ", if short { view.label().split(' ').next().unwrap_or_default() } else { view.label() });
                let w = ui::width(&text) as u16;
                let r = Rect { x: end - w, width: w, ..bar };
                let style = if view == now { ui::band_style(t.accent, true, &t) } else if r.contains(self.hover) { ui::bold_accent(&t) } else { ui::muted(&t) };
                ui::line(f, r, vec![Span::styled(text, style)]);
                self.side_hits.push((r, SideHit::SessionsAs(view)));
                end = r.x;
            }
        }
        let words = self.live_words(&self.sidebar_model());
        let w = ui::width(&words) as u16;
        if time.right() + w + 4 <= end {
            ui::line(f, Rect { x: time.right() + 2, width: w, ..bar }, vec![Span::styled(words, ui::muted(&t))]);
        }
    }

    /// The time filter leaves no session: say so where they'd be, with a way to the older ones.
    pub(super) fn draw_quiet(&mut self, f: &mut Frame, body: Rect, older: usize) {
        use crate::session_list::{older_since, older_words};
        let (t, within) = (self.theme.clone(), self.within());
        let lines = [
            (format!("No sessions used in {}", within.window()), ui::bold()),
            (format!("{} · {}", older_words(older), older_since(within)), ui::muted(&t)),
            (" Show all ".to_owned(), ui::band_style(t.accent, true, &t)),
        ];
        let mut y = body.y + body.height.saturating_sub(4) / 2;
        for (i, (text, style)) in lines.into_iter().enumerate() {
            let w = (ui::width(&text) as u16).min(body.width);
            let r = Rect { x: body.x + (body.width - w) / 2, y, width: w, height: 1 };
            if y < body.bottom() {
                ui::line(f, r, vec![Span::styled(text, style)]);
                if i == 2 {
                    self.side_hits.push((r, SideHit::Within(Recency::All)));
                }
            }
            y += if i == 1 { 2 } else { 1 };
        }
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
