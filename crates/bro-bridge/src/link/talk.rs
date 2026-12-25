//! A session's conversation on another computer, read from its bridge's `/conversation` (what
//! [`crate::conversation`] writes) into the type the window draws. What didn't change between two answers keeps
//! its place in memory, so a long conversation is laid out again only where it moved.

use bro_core::Harness;
use bro_core::sessions::conversation::{Conversation, Item, NoteKind, Step, StepKind, StepState, Thought};
use bro_core::sessions::subagents::{Subagent, SubagentState};
use bro_core::sessions::tasks::{Task, TaskKind};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// How much of a conversation is asked for at first.
const WHOLE: usize = bro_core::sessions::conversation::ITEMS_MAX;
/// How much is asked for while it goes on: a long one is over a megabyte, and only its end moves. (A result that
/// comes in late reaches this far back, `Conversation::find_step`.)
const RECENT: usize = 60;

/// One session's conversation as last heard.
#[derive(Default)]
pub struct Talk {
    /// What to ask with (`since`): the answer is short when nothing moved.
    pub rev: String,
    /// How many items it has there; [`Conversation::items`] holds the newest of them.
    pub total: usize,
    conversation: Option<Arc<Conversation>>,
    /// Its items by key, oldest first.
    items: Vec<(String, Arc<Item>)>,
    behind: bool,
}

impl Talk {
    /// None until the session has written anything.
    pub fn conversation(&self) -> Option<Arc<Conversation>> {
        self.conversation.clone()
    }

    /// The question to ask next.
    pub fn query(&self) -> String {
        format!("conversation?limit={}&since={}", if self.items.is_empty() { WHOLE } else { RECENT }, super::escape(&self.rev))
    }

    /// The last answer didn't reach back to what's held: ask again now, for all of it.
    pub fn behind(&self) -> bool {
        self.behind
    }

    /// Take in an answer. True when the conversation changed.
    pub fn take(&mut self, said: &Value) -> bool {
        if said["unchanged"] == true {
            return false;
        }
        self.behind = false;
        let rev = said["rev"].as_str().unwrap_or_default();
        self.total = said["total"].as_u64().unwrap_or(0) as usize;
        if said["ready"] != true {
            // nothing written yet, or a cleared session that starts over
            self.rev = rev.to_string();
            self.items.clear();
            return self.conversation.take().is_some();
        }
        let part = said["items"].as_array().is_some_and(|i| i.len() < self.total);
        let new: Vec<(String, Item)> = list(&said["items"]).filter_map(|v| Some((text(&v["key"]).unwrap_or_default(), item(v)?))).collect();
        // where a recent part joins what's held; a whole one replaces it
        let joins = if part && !self.items.is_empty() {
            let Some(at) = new.first().and_then(|(first, _)| self.items.iter().position(|(key, _)| key == first)) else {
                // too much was said since, or it's another conversation: ask for all of it
                self.items.clear();
                self.rev.clear();
                self.behind = true;
                return false;
            };
            at
        } else {
            0
        };
        let mut c = Conversation::new(match said["harness"].as_str() {
            Some("codex") => Harness::Codex,
            Some("pi") => Harness::Pi,
            Some("omp") => Harness::Omp,
            Some("antigravity") => Harness::Antigravity,
            _ => Harness::Claude,
        });
        let old = self.items.split_off(joins);
        let old: HashMap<&str, &Arc<Item>> = old.iter().map(|(key, item)| (key.as_str(), item)).collect();
        for (key, item) in new {
            let item = old.get(key.as_str()).filter(|old| ****old == item).map_or_else(|| Arc::new(item), |old| Arc::clone(old));
            self.items.push((key, item));
        }
        let extra = self.items.len().saturating_sub(WHOLE);
        self.items.drain(..extra);
        c.items = self.items.iter().map(|(_, item)| item.clone()).collect();
        c.model = text(&said["model"]);
        c.effort = text(&said["effort"]);
        c.cwd = text(&said["cwd"]);
        c.branch = text(&said["branch"]);
        c.version = text(&said["version"]);
        c.thought = text(&said["thought"]["text"]).map(|text| Thought { text, at_ms: said["thought"]["at"].as_i64() });
        c.subagents = list(&said["subagents"]).map(subagent).collect();
        c.tasks = list(&said["tasks"]).map(task).collect();
        c.first_ms = c.items.first().and_then(|i| at(i));
        c.last_ms = c.items.iter().rev().find_map(|i| at(i));
        c.revision = self.conversation.as_ref().map_or(0, |c| c.revision) + 1;
        self.rev = rev.to_string();
        self.conversation = Some(Arc::new(c));
        true
    }
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

fn at(item: &Item) -> Option<i64> {
    match item {
        Item::You { at_ms, .. } | Item::Said { at_ms, .. } | Item::Note { at_ms, .. } => *at_ms,
        Item::Did { steps } => steps.iter().rev().find_map(|s| s.at_ms),
    }
}

/// None for a kind a newer Bro added.
fn item(v: &Value) -> Option<Item> {
    let words = || text(&v["text"]).unwrap_or_default();
    let at_ms = v["at"].as_i64();
    Some(match v["kind"].as_str()? {
        "you" => Item::You {
            text: words(),
            images: v["images"].as_u64().unwrap_or(0) as usize,
            pictures: list(&v["pictures"]).filter_map(text).collect(),
            command: v["command"] == true,
            at_ms,
        },
        "said" => Item::Said { text: words(), at_ms },
        "did" => Item::Did { steps: list(&v["steps"]).map(step).collect() },
        "note" => Item::Note {
            kind: match v["note"].as_str()? {
                "interrupted" => NoteKind::Interrupted,
                "compacted" => NoteKind::Compacted,
                "error" => NoteKind::Error,
                "worked" => NoteKind::Worked,
                _ => return None,
            },
            text: words(),
            at_ms,
        },
        _ => return None,
    })
}

fn step(v: &Value) -> Step {
    let count = |key: &str| v[key].as_u64().and_then(|n| u32::try_from(n).ok());
    Step {
        id: text(&v["id"]).unwrap_or_default(),
        kind: match (v["kind"].as_str().unwrap_or_default(), v["family"].as_str()) {
            (_, Some("skill")) => StepKind::Skill,
            (_, Some("mcp")) => StepKind::Mcp,
            ("read", _) => StepKind::Read,
            ("edit", _) => StepKind::Edit,
            ("create", _) => StepKind::Create,
            ("delete", _) => StepKind::Delete,
            ("run", _) => StepKind::Run,
            ("search", _) => StepKind::Search,
            ("web", _) => StepKind::Web,
            ("agent", _) => StepKind::Agent,
            ("plan", _) => StepKind::Plan,
            ("ask", _) => StepKind::Ask,
            ("send", _) => StepKind::Send,
            _ => StepKind::Other,
        },
        label: text(&v["label"]).unwrap_or_default(),
        detail: text(&v["detail"]),
        state: match v["state"].as_str() {
            Some("running") => StepState::Running,
            Some("failed") => StepState::Failed,
            _ => StepState::Done,
        },
        added: count("added").unwrap_or(0),
        removed: count("removed").unwrap_or(0),
        line: count("line"),
        at_ms: v["at"].as_i64(),
        // an app's page needs the call's own input and result, which stay where it ran: its step shows instead
        app: None,
    }
}

fn state(v: &Value) -> SubagentState {
    v.as_str().and_then(SubagentState::from_word).unwrap_or_default()
}

fn subagent(v: &Value) -> Subagent {
    let state = state(&v["state"]);
    let activity = text(&v["activity"]).filter(|a| !a.trim().is_empty());
    let started_ms = v["startedAt"].as_i64();
    Subagent {
        call: text(&v["call"]).unwrap_or_default(),
        id: text(&v["id"]),
        parent: text(&v["parent"]),
        depth: v["depth"].as_u64().unwrap_or(1) as u8,
        title: text(&v["title"]).unwrap_or_default(),
        name: text(&v["name"]),
        kind: text(&v["kind"]),
        model: text(&v["model"]),
        effort: text(&v["effort"]),
        state,
        started_ms,
        ended_ms: v["endedAt"].as_i64(),
        // its own transcript stays there: what it's doing now, or how it ended, is all that's said here
        conversation: activity.clone().filter(|_| state.running()).map(|text| {
            let mut c = Conversation::new(Harness::Claude);
            c.thought = Some(Thought { text, at_ms: None });
            Arc::new(c)
        }),
        result: activity.filter(|_| !state.running()),
        ..Subagent::default()
    }
}

fn task(v: &Value) -> Task {
    Task {
        id: text(&v["id"]).unwrap_or_default(),
        call: text(&v["call"]).unwrap_or_default(),
        kind: match v["kind"].as_str() {
            Some("watch") => TaskKind::Watch,
            Some("workflow") => TaskKind::Workflow,
            _ => TaskKind::Command,
        },
        title: text(&v["title"]).unwrap_or_default(),
        detail: text(&v["detail"]),
        state: state(&v["state"]),
        started_ms: v["startedAt"].as_i64(),
        ended_ms: v["endedAt"].as_i64(),
        expires_ms: v["expiresAt"].as_i64(),
        output: None,
        news: text(&v["news"]),
    }
}
