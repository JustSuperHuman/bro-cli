//! What waits on you, and putting it away. A session needs you while it has something to ask (a permission, a
//! question, a limit) or its turn ended on a question. Dismissing one answers nothing: it takes the ask off the
//! sidebar, the tabs and the session's card until that session asks something else. What you put away is kept in
//! `~/.bro/v2-dismissed.json`, so a window opened later leaves it away too.

use super::App;
use super::insights::View;
use crate::layout::PaneId;
use crate::pane::Activity;
use crate::panes::term::Term;
use bro_bridge::AttentionState;
use bro_core::sessions::live::AgentFacts;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// What tells one ask from the next, when something does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mark {
    /// when the agent asked, from its transcript (epoch ms)
    At(i64),
    /// another computer's name for it
    Event(String),
}

/// One thing a session asked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Ask {
    mark: Option<Mark>,
    words: String,
    /// what you had typed into the session by then
    #[serde(skip)]
    input: u64,
}

impl Ask {
    /// What `term` asks now, as `view` tells it; `None` when it asks nothing.
    pub(super) fn of(term: &Term, view: &View, facts: Option<&AgentFacts>) -> Option<Ask> {
        let blocked = view.state == AttentionState::Blocked;
        let reason = view.reason.as_deref().filter(|r| view.state != AttentionState::Working && !r.trim().is_empty());
        if !blocked && reason.is_none() {
            return None;
        }
        let mark = if let Some(far) = term.away() {
            far.attention().and_then(|a| a.notice.as_ref()).map(|n| Mark::Event(n.event_id.clone()))
        } else if view.limit.is_some() {
            // it tries again and again, each time a new line in the transcript: the one wait
            None
        } else {
            let pending = facts.and_then(|f| f.pending.as_ref()).and_then(|p| p.at_ms);
            let ended = || facts.and_then(|f| f.last_assistant.as_ref()).and_then(|a| a.at_ms);
            pending.or_else(|| if blocked { None } else { ended() }).map(Mark::At)
        };
        let words = view.limit.as_ref().map(|l| l.title.as_str()).or(reason).unwrap_or_default();
        Some(Ask { mark, words: words.split_whitespace().collect::<Vec<_>>().join(" "), input: term.input_revision() })
    }

    /// A session bro knows only by its screen (an agent started in a shell).
    fn on_screen(term: &Term) -> Ask {
        Ask { mark: None, words: term.prompt_title().unwrap_or_default().to_string(), input: term.input_revision() }
    }
}

/// An ask you put away.
#[derive(Clone, Debug)]
pub(crate) struct PutAway {
    ask: Ask,
    /// the session went on to something else since
    left: bool,
    /// when you did (epoch ms)
    at: i64,
}

impl PutAway {
    /// Whether what it asks now is still what you put away. A screen redrawn, or a transcript that catches up with
    /// it, changes how an ask reads, not which one it is.
    fn covers(&self, now: &Ask) -> bool {
        let same_words = self.ask.words == now.words;
        let quiet = self.ask.input == now.input;
        let known = match (&self.ask.mark, &now.mark) {
            (Some(Mark::At(then)), Some(Mark::At(at))) => Some(at <= then),
            (Some(Mark::Event(then)), Some(Mark::Event(event))) if then == event => Some(true),
            // its Bro names an ask a moment after the screen shows it
            (Some(Mark::Event(_)), Some(Mark::Event(_))) if self.left || !same_words => Some(false),
            // asked after you put the last one away (the transcript's clock is this computer's)
            (None, Some(Mark::At(at))) if *at > self.at.saturating_add(2_000) => Some(false),
            _ => None,
        };
        match known {
            Some(false) => false,
            Some(true) => same_words || !self.left && quiet,
            None if self.left => same_words && quiet,
            None => same_words || quiet,
        }
    }
}

/// The asks put away: the open sessions', and an earlier window's whose sessions haven't asked anything yet.
#[derive(Default)]
pub(crate) struct Dismissed {
    now: HashMap<PaneId, PutAway>,
    before: HashMap<String, Ask>,
}

fn path() -> PathBuf {
    crate::util::bro_dir().join("v2-dismissed.json")
}

impl Dismissed {
    /// Load an earlier window's (a missing or broken file: none).
    pub fn load() -> Dismissed {
        let before = std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Dismissed { now: HashMap::new(), before }
    }

    /// Follow what session `id` asks now (`busy`: its agent is at work). True when what was put away changed.
    pub(super) fn follow(&mut self, id: PaneId, sid: &str, ask: Option<Ask>, busy: bool) -> bool {
        let Some(ask) = ask else {
            if let Some(p) = self.now.get_mut(&id) {
                p.left |= busy;
            }
            return false;
        };
        if let Some(p) = self.now.get_mut(&id) {
            if p.covers(&ask) {
                // (its words as the transcript has them, from here on)
                p.ask = Ask { mark: ask.mark.or(p.ask.mark.take()), words: ask.words, input: p.ask.input };
                return false;
            }
            self.now.remove(&id);
            return true;
        }
        let Some(kept) = self.before.get(sid) else { return false };
        let earlier = PutAway { ask: Ask { input: ask.input, ..kept.clone() }, left: true, at: i64::MAX };
        if earlier.covers(&ask) {
            self.before.remove(sid);
            self.now.insert(id, earlier);
        } else if ask.mark.is_some() {
            // (without one, its transcript may still be on its way)
            self.before.remove(sid);
            return true;
        }
        false
    }

    pub(super) fn holds(&self, id: PaneId) -> bool {
        self.now.contains_key(&id)
    }

    fn save(&self, sids: HashMap<PaneId, String>) {
        static WRITES: Mutex<(u64, u64)> = Mutex::new((0, 0));
        let mut kept = self.before.clone();
        kept.extend(self.now.iter().filter_map(|(id, p)| Some((sids.get(id)?.clone(), p.ask.clone()))));
        let turn = {
            let mut w = WRITES.lock().unwrap_or_else(|e| e.into_inner());
            w.0 += 1;
            w.0
        };
        std::thread::spawn(move || {
            // the latest one stands, whichever thread gets here first
            let mut w = WRITES.lock().unwrap_or_else(|e| e.into_inner());
            if turn > w.1
                && let Ok(s) = serde_json::to_vec_pretty(&kept)
                && crate::util::atomic_write(&path(), &s).is_ok()
            {
                w.1 = turn;
            }
        });
    }
}

impl App {
    /// What session `id` asks was put away.
    pub(crate) fn put_away(&self, id: PaneId) -> bool {
        self.dismissed.now.contains_key(&id) && self.asks(id)
    }

    /// Session `id` waits on you, put away or not.
    fn asks(&self, id: PaneId) -> bool {
        self.panes.get(&id).is_some_and(|p| p.activity() == Some(Activity::Blocked)) || self.notes.get(&id).is_some_and(|n| n.starts_with('⏸'))
    }

    /// Session `id` waits on you and you haven't put that away: what [`crate::sidebar::needs_you`] says of its row.
    pub(crate) fn needs_you(&self, id: PaneId) -> bool {
        self.asks(id) && !self.dismissed.now.contains_key(&id)
    }

    /// Session `id`'s card and tab are washed in the colour of needing you (Settings → Session status indicators).
    pub(crate) fn asks_aloud(&self, id: PaneId) -> bool {
        let enabled = self.svc.state().settings.insights.attention_indicators;
        enabled && self.needs_you(id)
    }

    /// The clock on what session `id` asks, while it needs you.
    pub(crate) fn question_timer(&self, id: PaneId) -> Option<bro_bridge::QuestionTimer> {
        self.panes.get(&id)?.as_term_ref()?.question_timer().filter(|_| self.needs_you(id))
    }

    /// Put away what session `id` asks, until it asks something else.
    pub(crate) fn dismiss(&mut self, id: PaneId) {
        if self.dismiss_one(id) {
            self.keep_dismissed();
        }
    }

    /// Put away everything that needs you.
    pub(crate) fn dismiss_all(&mut self) {
        let ids: Vec<PaneId> = self.panes.keys().copied().filter(|id| self.needs_you(*id)).collect();
        if ids.into_iter().filter(|id| self.dismiss_one(*id)).count() > 0 {
            self.keep_dismissed();
        }
    }

    /// The ask the keys mean: the one picked in the sidebar, else the focused session's.
    pub(crate) fn dismiss_target(&self) -> Option<PaneId> {
        let picked = self.side_focus.then(|| self.rows().get(self.side_sel).cloned()).flatten();
        let id = match picked {
            Some(crate::sidebar::Row::Live { info, .. }) => Some(info.pane),
            _ => self.focused(),
        };
        id.filter(|id| self.needs_you(*id))
    }

    fn dismiss_one(&mut self, id: PaneId) -> bool {
        if !self.needs_you(id) {
            return false;
        }
        let Some(term) = self.panes.get(&id).and_then(|p| p.as_term_ref()) else { return false };
        if let Some(h) = term.browser_waiting().filter(|_| term.limit_warning().is_none()) {
            self.browser_action(super::browser_handoff::HandoffAction::Dismiss(h.tab_id, h.id.clone()));
            return true;
        }
        let snap = term.insights();
        let view = self.pane_view(id).filter(|_| term.meta.harness.is_some());
        let ask = view.and_then(|v| Ask::of(term, &v, snap.as_ref().and_then(|s| s.facts.as_deref()))).unwrap_or_else(|| Ask::on_screen(term));
        if let Some(far) = term.away() {
            far.dismiss();
            // (all a Bro from before it could dismiss understands)
            if let Some(n) = far.attention().and_then(|a| a.notice.as_ref()).filter(|n| n.unread) {
                far.seen(n.event_id.clone());
            }
        }
        self.dismissed.now.insert(id, PutAway { ask, left: false, at: crate::util::now_ms() });
        // you've seen it, too: its mark goes with it, here and on the phone
        if let Some(event) = self.notice_event(id) {
            self.acknowledge_session(id, &event);
        }
        self.done.remove(&id);
        true
    }

    /// Write down what's put away, for the next window.
    pub(super) fn keep_dismissed(&self) {
        if !self.persist {
            return;
        }
        let sids = self.dismissed.now.keys().filter_map(|id| Some((*id, self.panes.get(id)?.as_term_ref()?.meta.sid.clone()))).collect();
        self.dismissed.save(sids);
    }

    /// Follow a session bro knows only by its screen.
    pub(super) fn follow_screen(dismissed: &mut Dismissed, id: PaneId, term: &Term, activity: Option<Activity>) -> bool {
        let ask = (activity == Some(Activity::Blocked)).then(|| Ask::on_screen(term));
        dismissed.follow(id, &term.meta.sid, ask, activity == Some(Activity::Working))
    }

    pub(super) fn forget_dismissed(&mut self) {
        self.dismissed.now.retain(|id, _| self.panes.contains_key(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(at: Option<i64>, words: &str, input: u64) -> Option<Ask> {
        Some(Ask { mark: at.map(Mark::At), words: words.into(), input })
    }

    fn event(name: &str, words: &str) -> Option<Ask> {
        Some(Ask { mark: Some(Mark::Event(name.into())), words: words.into(), input: 0 })
    }

    fn put_away(ask: Option<Ask>) -> Dismissed {
        let mut d = Dismissed::default();
        d.now.insert(1, PutAway { ask: ask.unwrap(), left: false, at: 1_000 });
        d
    }

    #[test]
    fn an_ask_put_away_stays_away_through_redraws_and_a_transcript_that_catches_up() {
        // the screen showed it first; then its transcript told when, and called it something fuller
        let mut d = put_away(ask(None, "Do you want to proceed?", 4));
        assert!(!d.follow(1, "s", ask(Some(100), "Bash: run the tests", 4), false));
        assert!(!d.follow(1, "s", None, true), "a redraw that looks like work");
        assert!(!d.follow(1, "s", ask(Some(100), "Bash: run the tests", 4), false));
        assert!(d.holds(1));
    }

    #[test]
    fn the_next_ask_comes_back() {
        let mut d = put_away(ask(Some(100), "Bash: run the tests", 4));
        assert!(d.follow(1, "s", ask(Some(200), "Bash: run the tests", 5), false), "the same words, asked again");
        assert!(!d.holds(1));

        // dismissed from its screen before its transcript told of it; this one was asked long after
        let mut d = put_away(ask(None, "Do you want to proceed?", 4));
        assert!(d.follow(1, "s", ask(Some(60_000), "Bash: run the tests", 4), false));

        // known only by its screen: other words, after you typed or it worked on
        let mut d = put_away(ask(None, "Edit a.rs?", 4));
        d.follow(1, "s", None, true);
        assert!(d.follow(1, "s", ask(None, "Edit b.rs?", 5), false));
    }

    #[test]
    fn a_limit_it_keeps_running_into_is_one_ask() {
        let mut d = put_away(ask(None, "Session limit", 4));
        for _ in 0..3 {
            d.follow(1, "s", None, true);
            assert!(!d.follow(1, "s", ask(None, "Session limit", 4), false));
        }
        assert!(d.holds(1));
    }

    #[test]
    fn another_computers_ask_is_told_by_its_event() {
        let mut d = put_away(event("a", "Which colour?"));
        assert!(!d.follow(1, "s", event("a", "Which colour?"), false));
        d.follow(1, "s", None, true);
        assert!(d.follow(1, "s", event("b", "Which colour?"), false));
    }

    #[test]
    fn an_earlier_windows_ask_stays_away_until_that_session_asks_another() {
        let kept = || Dismissed { now: HashMap::new(), before: HashMap::from([("s".to_string(), ask(Some(100), "Which colour?", 0).unwrap())]) };
        let mut d = kept();
        assert!(!d.follow(1, "s", ask(Some(100), "Which colour?", 9), false));
        assert!(d.holds(1) && d.before.is_empty());

        let mut d = kept();
        assert!(d.follow(1, "s", ask(Some(200), "Which size?", 9), false), "what's kept changed");
        assert!(!d.holds(1) && d.before.is_empty());

        // someone else's session never takes it
        let mut d = kept();
        d.follow(2, "other", ask(Some(100), "Which colour?", 0), false);
        assert!(!d.holds(2) && d.before.len() == 1);
    }

    fn app() -> App {
        crate::testkit::isolate();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = crate::services::Services::offline(crate::services::fallback_settings(), tx.clone());
        let mut app = App::new(svc, tx, crate::app::Opts { demo: true, fixed_demo: true, load_recents: false });
        app.term_focused = false;
        app.update_insights();
        app
    }

    fn asking(app: &App) -> Vec<PaneId> {
        let mut ids: Vec<PaneId> = app.panes.keys().copied().filter(|id| app.needs_you(*id)).collect();
        ids.sort();
        ids
    }

    #[test]
    fn dismissing_takes_a_session_off_everything_that_says_it_needs_you() {
        let mut app = app();
        let ids = asking(&app);
        assert!(!ids.is_empty(), "the demo has a session asking");
        let id = ids[0];
        app.dismiss(id);
        app.update_insights();
        assert!(!app.needs_you(id) && app.put_away(id));
        assert!(!asking(&app).contains(&id));
        assert_ne!(app.attention_target(), Some(id));
        assert!(app.question_timer(id).is_none());
        let model = app.sidebar_model_at(None);
        let info = model.live.iter().find(|l| l.pane == id).unwrap();
        assert!(info.put_away && !crate::sidebar::needs_you(info));
        // it's still the session's own ask: nothing was answered or typed
        assert_eq!(app.panes[&id].activity(), Some(Activity::Blocked));

        app.dismiss_all();
        assert!(asking(&app).is_empty());
        app.dismiss_all();
    }

    #[test]
    fn a_dismissed_session_that_asks_something_else_needs_you_again() {
        let mut app = app();
        let id = asking(&app)[0];
        app.dismiss(id);
        let term = app.panes.get_mut(&id).unwrap().as_term().unwrap();
        let next = serde_json::json!({"type":"assistant","timestamp":"2099-10-02T10:00:01Z","message":{"id":"m9","content":[{"type":"tool_use","id":"t9","name":"Bash","input":{"command":"npm publish","description":"Publish the package"}}]}});
        term.set_insights(crate::panes::insights::Insights::fixed_transcript(bro_core::Harness::Claude, &next.to_string()));
        app.update_insights();
        assert!(app.needs_you(id) && !app.put_away(id));
    }
}
