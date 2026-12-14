//! One snapshot of the live rows per terminal. The tabs, sidebar and activity
//! tracker can all ask about the same hidden pane several times in one frame.

use super::{Cb, prompt_question};
use bro_core::sessions::limits::UsageLimit;
use bro_core::terminal_prompt::{self, Choice, QueuedQuestions};
use std::sync::{Arc, OnceLock};

/// All writes and resizes go through here, including resizes from the session
/// server. Scrolling only moves the viewport, so the live rows stay valid.
pub(crate) struct Parser {
    vt: vt100::Parser<Cb>,
    live: Option<Arc<LiveScreen>>,
}

impl Parser {
    pub(super) fn new(scrollback: usize) -> Self {
        Self {
            vt: vt100::Parser::new_with_callbacks(24, 80, scrollback, Cb::default()),
            live: None,
        }
    }

    pub(crate) fn process(&mut self, bytes: &[u8]) {
        self.live = None;
        self.vt.process(bytes);
    }

    pub(super) fn set_size(&mut self, rows: u16, cols: u16) {
        self.live = None;
        self.vt.screen_mut().set_size(rows, cols);
    }

    pub(super) fn set_scrollback(&mut self, offset: usize) {
        self.vt.screen_mut().set_scrollback(offset);
    }

    pub(crate) fn screen(&self) -> &vt100::Screen {
        self.vt.screen()
    }

    pub(super) fn callbacks(&self) -> &Cb {
        self.vt.callbacks()
    }

    pub(crate) fn callbacks_mut(&mut self) -> &mut Cb {
        self.vt.callbacks_mut()
    }

    pub(super) fn at_bottom<T>(&mut self, read: impl FnOnce(&vt100::Screen) -> T) -> T {
        let back = self.screen().scrollback();
        self.set_scrollback(0);
        let result = read(self.screen());
        self.set_scrollback(back);
        result
    }

    pub(super) fn live(&mut self) -> Arc<LiveScreen> {
        if let Some(live) = &self.live {
            return live.clone();
        }
        let rows = self.at_bottom(|s| s.rows(0, s.size().1).collect());
        let live = Arc::new(LiveScreen { rows, ..Default::default() });
        self.live = Some(live.clone());
        live
    }

    pub(super) fn scan(&mut self) -> Scan {
        let live = self.live();
        live.scan.get_or_init(|| {
            // contents() joins soft-wrapped rows, preserving narrow limit banners.
            let contents = self.at_bottom(vt100::Screen::contents);
            Scan::read(&live, &contents)
        }).clone()
    }
}

/// Activity checks only need the queue. They can check it after releasing the
/// parser lock, without paying for a full poll. Cache empty results too.
#[derive(Default)]
pub(super) struct LiveScreen {
    pub rows: Vec<String>,
    queued: OnceLock<Option<QueuedQuestions>>,
    choice: OnceLock<Option<Choice>>,
    scan: OnceLock<Scan>,
}

impl LiveScreen {
    pub(super) fn queued(&self) -> Option<QueuedQuestions> {
        *self.queued.get_or_init(|| terminal_prompt::queued_questions(&self.rows))
    }

    pub(super) fn choice(&self) -> Option<&Choice> {
        self.choice.get_or_init(|| terminal_prompt::choice(&self.rows)).as_ref()
    }
}

/// Only facts about the screen. Timeouts and transcript state can change
/// between polls without a single byte of terminal output.
#[derive(Clone)]
pub(super) struct Scan {
    pub choice: Option<Choice>,
    pub queued: Option<QueuedQuestions>,
    pub blocked: bool,
    pub question: Option<String>,
    pub limit: Option<UsageLimit>,
    pub working: bool,
    pub codex_working: bool,
    pub codex_welcome: bool,
}

impl Scan {
    fn read(live: &LiveScreen, contents: &str) -> Self {
        let tail: Vec<_> = live.rows.iter().rev().filter(|r| !r.trim().is_empty()).take(14).collect();
        let text = tail.iter().rev().map(|r| r.as_str()).collect::<Vec<_>>().join("\n").to_lowercase();
        let choice = live.choice().cloned();
        let question = choice.as_ref().map(|c| c.question.clone()).or_else(|| prompt_question(&tail));
        Self {
            question,
            choice,
            queued: live.queued(),
            blocked: terminal_prompt::waiting(&live.rows),
            limit: UsageLimit::from_screen(contents),
            working: ["esc to interrupt", "esc to cancel", "ctrl+c to interrupt", "ctrl-c to interrupt"].iter().any(|m| text.contains(m)),
            codex_working: text.lines().any(|line| line.trim_start().starts_with("• working (")),
            codex_welcome: text.contains("ask codex to do anything"),
        }
    }
}
