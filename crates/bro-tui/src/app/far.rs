//! A workspace on another computer. It is an [`App`] like this computer's own, filled from what that computer's Bro
//! says ([`bro_bridge::link`]): its sessions are the tabs, its projects the sidebar's, its logins the launcher's.
//!
//! - Its services are off ([`Services::away`]), so nothing here is read or written for it.
//! - The session list is that computer's. A pane going away here only stops watching; a session ends when you close
//!   it ([`App::end_session`]).
//! - What only works on the computer itself says so ([`App::stays_home`]) and isn't offered.

use super::App;
use crate::alerts::Kind;
use crate::keymap::Act;
use crate::layout::PaneId;
use crate::pane::{Event, Place as Where};
use crate::panes::far::{Computer, upload};
use crate::panes::term::{ORCHESTRATOR_KEY, Term};
use crate::services::visit::{At, Place};
use crate::services::{Avail, Services, UsageEntry};
use bro_bridge::TerminalProfile;
use bro_bridge::insights::NoticeKind;
use bro_bridge::link::{News, Session};
use bro_core::launch::LaunchSpec;
use bro_core::profiles::{Profile, ProfileKind};
use bro_core::usage::{Usage, Window};
use bro_core::Harness;
use bro_core::projects::ProjectKey;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Sessions picked up behind the one on screen, so going to one of them is instant.
const WARM: usize = 6;
/// …once the one on screen has had the line to itself this long.
const WARM_AFTER: Duration = Duration::from_millis(700);
/// How often its logins' usage is read.
const USAGE_EVERY: Duration = Duration::from_secs(60);
/// A line that drops for less than this isn't announced.
const DOWN_AFTER: Duration = Duration::from_secs(2);

/// What the other computer said.
pub enum Word {
    News(News),
    /// A session asked for here started there (its id), or why it didn't.
    Started(Result<String, String>, Where),
    /// Files given to a session are on its computer: their paths there, ready to paste.
    Files(PaneId, Result<Vec<String>, String>),
    Usage(Value),
    /// A model or thinking level wasn't taken.
    Unchanged(PaneId, String),
}

/// What an [`App`] on another computer keeps beside its own state.
pub(crate) struct Side {
    pub place: Place,
    /// Sessions ended here that its list still has.
    ending: HashSet<String>,
    /// Sessions started here, to go to as they arrive.
    coming: Vec<(String, Where)>,
    /// The first list has been laid out.
    filled: bool,
    warm_at: Option<Instant>,
    down: Option<Instant>,
    usage_at: Option<Instant>,
    /// Notices read here, told once.
    seen: HashSet<String>,
}

/// A login the other computer offers, as this one describes its own.
fn login(p: &TerminalProfile) -> Option<Profile> {
    let (family, name) = p.id.split_once(':')?;
    let kind = match (family, name) {
        ("claude", "local") => ProfileKind::ClaudeLocal,
        ("claude", _) => ProfileKind::ClaudeAccount,
        ("codex", "local") => ProfileKind::CodexLocal,
        ("codex", _) => ProfileKind::CodexProfile,
        _ => return None,
    };
    // "max · ana@example.com", either half on its own
    let words: Vec<&str> = p.description.as_deref().unwrap_or_default().split(" · ").filter(|w| !w.is_empty()).collect();
    let email = words.iter().find(|w| w.contains('@')).map(|w| w.to_string());
    let plan = words.iter().find(|w| !w.contains('@')).map(|w| w.to_string());
    Some(Profile { id: p.id.clone(), kind, name: name.into(), dir: PathBuf::new(), authenticated: true, plan, tier: None, identity: None, email })
}

/// The Just Superhuman account it's signed in to ("1,840 credits · Harbor Studio").
fn team(p: &TerminalProfile) -> bro_core::jsh::Account {
    let mut a = bro_core::jsh::Account::default();
    a.claude.available = true;
    if let Some((credits, name)) = p.description.as_deref().and_then(|d| d.split_once(" · ")) {
        a.credits.available = credits.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap_or(1);
        a.organization.name = name.into();
    } else {
        a.credits.available = 1;
    }
    a
}

fn usage(login: &Value) -> UsageEntry {
    let window = |w: &Value| {
        Some(Window { used_pct: w["usedPct"].as_f64()? as f32, resets_at: w["resetsAt"].as_i64(), window_mins: w["windowMins"].as_u64().map(|m| m as u32) })
    };
    let read = login["fetchedAt"].as_i64().map(|fetched_at| Usage {
        five_hour: window(&login["fiveHour"]),
        weekly: window(&login["weekly"]),
        scoped: login["scoped"].as_array().into_iter().flatten().filter_map(|w| Some((w["name"].as_str()?.to_string(), window(w)?))).collect(),
        plan: login["plan"].as_str().map(str::to_string),
        credits: login["credits"].as_f64(),
        fetched_at,
        ..Default::default()
    });
    UsageEntry { usage: read, headroom: None, error: login["error"].as_str().map(str::to_string), fetching: false }
}

/// What Bro there calls the login `spec` runs as.
fn profile_id(spec: &LaunchSpec) -> String {
    if spec.orchestrator {
        return super::sessions::ORCHESTRATOR_PROFILE.into();
    }
    if spec.provider_id.as_deref() == Some(bro_core::jsh::PROVIDER_ID) {
        return bro_core::jsh::BRIDGE_PROFILE_ID.into();
    }
    spec.profile_id.clone().unwrap_or_else(|| spec.harness.label().into())
}

impl App {
    /// A workspace on `place`, empty until it answers. `ids`: where its panes are numbered from, so no two
    /// workspaces of a window share one.
    pub(crate) fn on_computer(home: &App, place: Place, tx: Sender<Event>, ids: PaneId) -> App {
        let svc = Services::away(&home.svc, place.clone(), tx.clone());
        svc.update(|st| {
            // the models a login can be started with are the same list everywhere
            st.models = home.svc.state().models.clone();
            st.profiles = Avail::Ready(vec![]);
        });
        let mut app = App::new(svc, tx, super::Opts { demo: false, fixed_demo: false, load_recents: false });
        app.next_id = ids;
        app.setup_offered = true;
        app.far = Some(Side { place, ending: HashSet::new(), coming: vec![], filled: false, warm_at: None, down: None, usage_at: None, seen: HashSet::new() });
        app.look_like(home);
        app
    }

    /// This workspace is on another computer.
    pub(crate) fn is_away(&self) -> bool {
        self.far.is_some()
    }

    /// The window goes from one workspace to another: what belongs to the window comes along.
    pub(crate) fn look_like(&mut self, from: &App) {
        self.theme = from.theme.clone();
        self.keymap = from.keymap.clone();
        self.sidebar = from.sidebar;
        self.sidebar_width = from.sidebar_width;
        self.usage_expanded = from.usage_expanded;
        self.focus.on = from.focus.on;
        self.term_focused = from.term_focused;
        self.last_input = Instant::now();
        self.svc.follow_home();
    }

    /// Why this workspace has nothing to show: it's on its way, or it couldn't be reached.
    pub(crate) fn away_at(&self) -> Option<At> {
        self.far.as_ref()?;
        Some(self.svc.home().state().visit.at.clone()).filter(|at| matches!(at, At::Opening { .. } | At::Failed { .. }))
    }

    /// The line to the other computer dropped and is being picked up again.
    pub(crate) fn away_down(&self) -> bool {
        self.far.as_ref().is_some_and(|f| f.down.is_some_and(|at| at.elapsed() >= DOWN_AFTER))
    }

    /// When [`Self::away_down`] turns.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub(crate) fn away_wake(&self) -> Option<Duration> {
        let f = self.far.as_ref()?;
        let soon = |at: Option<Instant>, after: Duration| at.map(|at| after.saturating_sub(at.elapsed())).filter(|d| !d.is_zero());
        soon(f.down, DOWN_AFTER).into_iter().chain(soon(f.warm_at, WARM_AFTER)).min()
    }

    /// It answered: from here on its list is this workspace's.
    pub(crate) fn arrive(&mut self, on: Arc<Computer>) {
        let tx = self.tx.clone();
        on.link.listen(move |news| {
            let _ = tx.send(Event::Far(Box::new(Word::News(news))));
        });
        self.svc.set_computer(Some(on));
        self.lay_out();
    }

    pub(super) fn far_word(&mut self, word: Word) {
        match word {
            Word::News(News::Up) => {
                if let Some(f) = &mut self.far {
                    f.down = None;
                }
                self.lay_out();
            }
            Word::News(News::Down(_)) => {
                if let Some(f) = &mut self.far {
                    f.down.get_or_insert_with(Instant::now);
                }
            }
            Word::News(News::World) => self.lay_out(),
            // an agent's own news is told from its state; this is what a program or a hook wanted said
            Word::News(News::Said { session, title, body }) => {
                let agent = session.as_deref().and_then(|s| self.term_id(s)).and_then(|id| self.panes.get(&id)).and_then(|p| p.as_term_ref()).is_some_and(|t| t.meta.harness.is_some());
                let said = [title, body].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join(" · ");
                if !agent && !said.is_empty() {
                    self.raise(Kind::Info, crate::ui::fit(&said, 120));
                }
            }
            Word::News(News::Refused(why)) => self.toast(Kind::Error, why),
            Word::Started(Ok(sid), place) => match self.term_id(&sid) {
                Some(id) => self.go_session(id),
                None => {
                    if let Some(f) = &mut self.far {
                        f.coming.push((sid, place));
                    }
                }
            },
            Word::Started(Err(why), _) => self.toast(Kind::Error, why),
            Word::Files(id, Ok(paths)) => {
                let text = format!("{} ", crate::clip::paste_form(&paths));
                self.with_pane(id, |p, cx| p.paste(&text, cx));
            }
            Word::Files(_, Err(why)) => self.toast(Kind::Error, why),
            Word::Usage(said) => self.far_usage(&said),
            Word::Unchanged(id, why) => {
                self.focus.draft(id).change = None;
                self.toast(Kind::Error, why);
            }
        }
    }

    fn far_usage(&mut self, said: &Value) {
        let logins: BTreeMap<String, UsageEntry> = said["logins"].as_array().into_iter().flatten()
            .filter_map(|l| Some((l["id"].as_str()?.to_string(), usage(l))))
            .collect();
        self.svc.update(|st| {
            st.usage = logins;
            st.usage_at = Some(Instant::now());
        });
    }

    fn far_logins(&mut self, offered: &[TerminalProfile]) {
        let logins: Vec<Profile> = offered.iter().filter_map(login).collect();
        let team = offered.iter().find(|p| p.id == bro_core::jsh::BRIDGE_PROFILE_ID).map(team);
        let same = |st: &crate::services::State| st.profiles.ready().is_some_and(|p| p.iter().map(|p| (&p.id, &p.plan, &p.email)).eq(logins.iter().map(|p| (&p.id, &p.plan, &p.email)))) && st.jsh.account == team;
        if !same(&self.svc.state()) {
            // the account's credits are one more thing to run Claude on
            let account = team.iter().map(|a| bro_core::jsh::provider_for(a, "")).collect();
            self.svc.update(|st| {
                st.providers = Avail::Ready(account);
                st.profiles = Avail::Ready(logins);
                st.jsh.signed_in = team.is_some();
                st.jsh.account = team;
            });
        }
    }

    /// The project a session there is in, as this window groups them.
    fn far_home_of(&self, s: &Session, projects: &[(String, ProjectKey)]) -> ProjectKey {
        if let Some((_, p)) = s.project_id.as_ref().and_then(|id| projects.iter().find(|(p, _)| p == id)) {
            return p.clone();
        }
        let cwd = PathBuf::from(&s.cwd);
        if s.kind.as_deref() == Some("orchestrator") {
            return ProjectKey { root: cwd, key: ORCHESTRATOR_KEY.into(), name: "Orchestrator".into() };
        }
        self.svc.project_for(&cwd)
    }

    /// Make the tabs and projects the ones the other computer has now.
    fn lay_out(&mut self) {
        let Some(on) = self.svc.computer() else { return };
        let world = on.link.world();
        let projects: Vec<(String, ProjectKey)> = world.projects.iter()
            .filter_map(|p| Some((p.id.clone(), self.svc.far_project(&p.id, &p.name, PathBuf::from(&p.cwd))?)))
            .collect();
        self.svc.set_far_projects(projects.iter().map(|(_, p)| p.clone()).collect());
        self.open_projects.roots = projects.iter().map(|(_, p)| p.root.clone()).collect();
        self.far_logins(&world.profiles);

        let running: Vec<&Session> = world.sessions.iter().filter(|s| s.status == "running").collect();
        let has = |sid: &str| running.iter().any(|s| s.id == sid);
        let Some(far) = &mut self.far else { return };
        far.ending.retain(|sid| has(sid));
        let ending = far.ending.clone();
        let gone: Vec<PaneId> = self.panes.iter().filter(|(_, p)| p.as_term_ref().is_some_and(|t| t.away().is_some() && !has(&t.meta.sid))).map(|(id, _)| *id).collect();
        for id in gone {
            let name = self.panes.get(&id).map(|p| p.title()).unwrap_or_default();
            self.close(id);
            self.toast(Kind::Info, format!("{name} ended"));
        }
        for s in running {
            if ending.contains(&s.id) {
                continue;
            }
            let project = self.far_home_of(s, &projects);
            if let Some(t) = self.term_id(&s.id).and_then(|id| self.panes.get_mut(&id)).and_then(|p| p.as_term()) {
                t.meta.project = project;
                t.tell_far(s.clone());
                continue;
            }
            let term = Box::new(Term::far(on.clone(), s.clone(), project, self.svc.clone()));
            let asked = self.far.as_mut().and_then(|f| f.coming.iter().position(|(sid, _)| *sid == s.id).map(|i| f.coming.remove(i).1));
            match asked {
                Some(place) => {
                    self.open(term, place);
                    self.leave_sidebar();
                }
                None => {
                    self.open_quietly(term);
                }
            }
        }
        if !self.far.as_ref().is_none_or(|f| f.filled) {
            self.first_look(&world.sessions);
        }
    }

    /// The first list: go to the session that was busy last, and pick up the others behind it.
    fn first_look(&mut self, sessions: &[Session]) {
        if let Some(far) = &mut self.far {
            far.filled = true;
            far.warm_at = Some(Instant::now());
        }
        let latest = sessions.iter().filter(|s| s.agent.is_some()).max_by(|a, b| a.updated_at.cmp(&b.updated_at)).or(sessions.last());
        if let Some(id) = latest.and_then(|s| self.term_id(&s.id)) {
            self.focus_pane(id);
            self.last_focus = None;
        }
    }

    /// Once a loop: what's on screen is followed closely, what you've read is told, and the rest is picked up.
    pub(super) fn far_step(&mut self) {
        if self.far.is_none() {
            return;
        }
        let visible = self.visible();
        for (id, p) in &self.panes {
            if let Some(t) = p.as_term_ref() {
                t.on_screen(visible.contains(id));
            }
        }
        let reading = self.focused().filter(|_| self.term_focused && !self.side_focus && !self.overlay.is_open());
        if let Some(t) = reading.and_then(|id| self.panes.get(&id)).and_then(|p| p.as_term_ref())
            && let Some(far) = t.away()
        {
            if let Some(n) = far.attention().and_then(|a| a.notice.as_ref()).filter(|n| n.unread)
                && let Some(side) = &mut self.far
                && side.seen.insert(n.event_id.clone())
            {
                far.seen(n.event_id.clone());
            }
            if self.focus.on && super::focus::focusable(t) {
                let waker = crate::pane::Waker::new(reading.unwrap_or_default(), self.tx.clone());
                far.ask_controls(false, move || waker.wake());
            }
        }
        // finished there and not looked at: the mark it has there
        let mut read = vec![];
        for (id, p) in &self.panes {
            let Some(n) = p.as_term_ref().and_then(|t| t.away()).and_then(|f| f.attention()).and_then(|a| a.notice.as_ref()).filter(|n| n.kind == NoticeKind::Finished) else { continue };
            let here = self.far.as_ref().is_some_and(|f| f.seen.contains(&n.event_id));
            read.push((*id, n.unread && !here));
        }
        for (id, unread) in read {
            if unread { self.done.insert(id); } else { self.done.remove(&id); }
        }
        let Some(far) = &mut self.far else { return };
        if far.warm_at.is_some_and(|at| at.elapsed() >= WARM_AFTER) {
            far.warm_at = None;
            let mut rest: Vec<(String, PaneId)> = self.panes.iter()
                .filter_map(|(id, p)| Some((p.as_term_ref()?.away()?.said.updated_at.clone(), *id)))
                .filter(|(_, id)| !visible.contains(id))
                .collect();
            rest.sort_by(|a, b| b.cmp(a));
            for (_, id) in rest.into_iter().take(WARM) {
                self.start_now(id);
            }
        }
        if let Some(on) = self.svc.computer().filter(|on| on.link.up() && !on.link.resting())
            && let Some(far) = &mut self.far
            && far.usage_at.is_none_or(|at| at.elapsed() >= USAGE_EVERY)
        {
            far.usage_at = Some(Instant::now());
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                if let Ok(said) = on.link.call("GET", "/api/usage", None) {
                    let _ = tx.send(Event::Far(Box::new(Word::Usage(said))));
                }
            });
        }
    }

    /// Close a session because you asked to: one on another computer ends there too. (Every other way a pane goes,
    /// leaving that computer and quitting included, leaves its session running.)
    pub(crate) fn end_session(&mut self, id: PaneId) {
        if let Some(t) = self.panes.get(&id).and_then(|p| p.as_term_ref()).filter(|t| t.away().is_some()) {
            t.end_there();
            let sid = t.meta.sid.clone();
            if let Some(far) = &mut self.far {
                far.ending.insert(sid);
            }
        }
        self.close(id);
    }

    /// Start `spec` on the other computer, as its Bro would.
    pub(super) fn launch_there(&mut self, spec: &LaunchSpec, place: Where) {
        let permission = json!(spec.permission);
        self.start_there(json!({ "profileId": profile_id(spec), "cwd": spec.cwd, "model": spec.model, "permission": permission }), place, spec.harness.label());
    }

    /// A shell there.
    pub(super) fn shell_there(&mut self, cwd: Option<PathBuf>, place: Where) {
        let cwd = cwd.or_else(|| self.focused_cwd()).or_else(|| self.current_project());
        self.start_there(json!({ "profileId": "shell", "cwd": cwd }), place, "a shell");
    }

    /// The computer this workspace is for hasn't answered (yet): there is nothing to start a session on. Says so.
    pub(super) fn nobody_there(&mut self) -> bool {
        let Some(name) = self.far.as_ref().filter(|_| self.svc.computer().is_none()).map(|f| f.place.name.clone()) else { return false };
        self.toast(Kind::Info, format!("{name} isn’t connected yet"));
        true
    }

    fn start_there(&mut self, ask: Value, place: Where, what: &str) {
        if self.nobody_there() {
            return;
        }
        let Some(on) = self.svc.computer() else { return };
        self.toast(Kind::Info, format!("Starting {what} on {}…", on.name));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let started = match on.link.call("POST", "/api/sessions", Some(&ask)) {
                Ok(said) => said["id"].as_str().map(str::to_string).ok_or_else(|| "The session started, but Bro there didn’t say which one it is.".to_string()),
                Err(e) => Err(e.message),
            };
            let _ = tx.send(Event::Far(Box::new(Word::Started(started, place))));
        });
    }

    /// Files from this computer for a session on another: they go over first, then their paths there are pasted.
    pub(crate) fn give_files(&mut self, id: PaneId, files: Vec<PathBuf>) {
        let Some(far) = self.panes.get(&id).and_then(|p| p.as_term_ref()).and_then(|t| t.away()) else { return };
        let (on, sid, tx) = (far.on.clone(), far.said.id.clone(), self.tx.clone());
        let what = match files.as_slice() {
            [one] => one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            many => format!("{} files", many.len()),
        };
        self.toast(Kind::Info, format!("Sending {what} to {}…", on.name));
        std::thread::spawn(move || {
            let sent: Result<Vec<String>, String> = files.iter().map(|f| upload(&on.link, &sid, f)).collect();
            let _ = tx.send(Event::Far(Box::new(Word::Files(id, sent))));
        });
    }

    /// `id`'s session is on another computer.
    pub(crate) fn far_pane(&self, id: PaneId) -> bool {
        self.panes.get(&id).and_then(|p| p.as_term_ref()).is_some_and(|t| t.away().is_some())
    }

    /// What this workspace can't do because it takes being on the computer itself. The window's own settings, looks
    /// and keys work anywhere.
    pub(crate) fn stays_home(&self, a: Act) -> bool {
        use Act::*;
        self.is_away()
            && matches!(
                a,
                Usage | Profiles | Proxy | Bridge | Computers | Stats | QuickInstall | Skills | Setup | ToggleTrim | ToggleProxyMode | ToggleAutoResume | ToggleCaveman | Continue
                    | Reload | ForkConversation | Orchestrator | CreateSlop | Tasks | SwitchLogin | CloseProject | OpenClipboardFolder | OpenedFile | AgentFiles | Team | Watchdog
                    | WatchdogPrompt | Git | Media | RestartServer | RefreshUsage
            )
    }

    /// Folders to offer for a new session there.
    pub(super) fn far_folders(&self) -> Vec<PathBuf> {
        let mut dirs = self.open_projects.roots.clone();
        for t in self.panes.values().filter_map(|p| p.as_term_ref()).filter(|t| !t.meta.orchestrator) {
            if !dirs.iter().any(|d| same_folder(d, &t.meta.cwd)) {
                dirs.push(t.meta.cwd.clone());
            }
        }
        dirs
    }

    /// The agents that computer can start.
    pub(super) fn far_agents(&self) -> Option<Vec<(Harness, bool)>> {
        self.far.as_ref()?;
        let offered = self.svc.computer().map(|on| on.link.world().profiles).unwrap_or_default();
        let has = |h: Harness| offered.iter().any(|p| p.id == h.label() || p.id.split_once(':').is_some_and(|(family, _)| family == h.label()) || h == Harness::Claude && p.id == bro_core::jsh::BRIDGE_PROFILE_ID);
        Some(Harness::ALL.iter().map(|h| (*h, has(*h))).collect())
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    plain(a) == plain(b)
}

#[cfg(test)]
pub(crate) mod tests;
