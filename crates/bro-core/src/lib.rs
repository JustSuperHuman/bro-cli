//! bro-core — the blocking data layer shared by the TUI, proxy and bridge.
//!
//! Everything here is synchronous (ureq, std::fs). Callers that must not block
//! (the TUI render loop, tokio tasks) run these on a worker thread /
//! `spawn_blocking`. Storage is **v1-compatible**: bro v1 (Node) and v2 read and
//! write the same files, so both can be installed side by side.
//!
//! Contract rule: the public items declared in this file and its modules are the
//! API other crates build against. Add freely; do not rename or remove.

pub mod util;
pub mod file_links;
pub mod audio;
pub mod http;
pub mod paths;
pub mod config;
pub mod providers;
pub mod profiles;
pub mod creds;
pub mod gemini;
pub mod gemini_api;
pub mod jsh;
pub mod justconnect;
pub mod sessions;
pub mod terminal_prompt;
pub mod recap;
pub mod projects;
pub mod project_icon;
pub mod icon_maker;
pub mod usage;
pub mod launch;
pub mod browser;
pub mod skills;
pub mod skill_repos;
pub mod skill_inventory;
pub mod skill_market;
pub mod disabled_skills;
pub mod justtools;
pub mod claude_shared;
pub mod catalogue;
pub mod quips;
pub mod claude_env;
pub mod agent_summaries;
pub mod coauthor;
pub mod claude_mod;
pub mod mcp_apps;
pub mod peers;
pub mod caveman;
pub mod agent_install;
pub mod quick_install;
pub mod justwatch;
pub mod justpaste;
pub mod justimagine;
pub mod justbrowse;
pub mod cua;
pub mod automation;
pub mod browse;
pub mod agent_desktop;
pub mod tool_skills;
pub mod envfile;
pub mod managed_skill;
pub mod self_update;
pub mod sign_in;
pub mod rmm;
pub mod firewall;
pub mod proc_tree;
pub mod slop;
pub mod studio;
pub mod storyboard;
pub mod orchestrator;
pub mod coordination;
pub mod peon;
pub mod agent_teams;

use serde::{Deserialize, Serialize};

/// The agent CLIs bro drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Claude,
    Codex,
    Pi,
    Omp,
    Antigravity,
}

impl Harness {
    pub const ALL: [Harness; 5] = [Harness::Claude, Harness::Codex, Harness::Pi, Harness::Omp, Harness::Antigravity];
    pub fn label(self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            Harness::Pi => "pi",
            Harness::Omp => "omp",
            Harness::Antigravity => "antigravity",
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            Harness::Antigravity => "agy",
            other => other.label(),
        }
    }
}
