//! One snapshot of the live rows per terminal. The tabs, sidebar and activity
//! tracker can all ask about the same hidden pane several times in one frame.

use super::{Cb, prompt_question};
use bro_core::sessions::limits::UsageLimit;
use bro_core::terminal_prompt::{self, Choice, Countdown, QueuedQuestions};
use std::sync::{Arc, OnceLock};

/// All writes and resizes go through here, including resizes from the session
/// server. Scrolling only moves the viewport, so the live rows stay valid.
pub(crate) struct Parser {
    vt: vt100::Parser<Cb>,
    live: Option<Arc<LiveScreen>>,
    /// Includes cursor, style and hyperlink changes that leave the plain text untouched.
    pub(super) revision: u64,
}

impl Parser {
    pub(super) fn new(scrollback: usize) -> Self {
        Self {
            vt: vt100::Parser::new_with_callbacks(24, 80, scrollback, Cb::default()),
            live: None,
            revision: 0,
        }
    }

    pub(crate) fn process(&mut self, bytes: &[u8]) {
        self.revision = self.revision.wrapping_add(1);
        self.live = None;
        self.vt.process(bytes);
    }

    pub(super) fn set_size(&mut self, rows: u16, cols: u16) {
        self.revision = self.revision.wrapping_add(1);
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
        let rows = self.vt.screen_mut().live_rows().map(str::to_owned).collect();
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
    /// the clock on the question, with Claude's question timer on
    pub countdown: Option<Countdown>,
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
        let queued = live.queued();
        let blocked = choice.is_some() || queued.is_some() || terminal_prompt::native_waiting(&live.rows);
        let question = choice.as_ref().map(|c| c.question.clone()).or_else(|| prompt_question(&tail));
        Self {
            question,
            countdown: blocked.then(|| terminal_prompt::countdown(&live.rows)).flatten(),
            choice,
            queued,
            blocked,
            limit: UsageLimit::from_screen(contents),
            working: ["esc to interrupt", "esc to cancel", "ctrl+c to interrupt", "ctrl-c to interrupt"].iter().any(|m| text.contains(m)),
            codex_working: text.lines().any(|line| line.trim_start().starts_with("• working (")),
            codex_welcome: text.contains("ask codex to do anything"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read the cells directly so a stale row or a short bound can't mask itself.
    fn cells(s: &vt100::Screen, start: u16, width: u16) -> Vec<String> {
        (0..s.size().0).map(|row| {
            let mut text = String::new();
            let mut next = start;
            for col in start..start + width {
                if col < next { continue; }
                let cell = s.cell(row, col).unwrap();
                if cell.has_contents() {
                    text.push_str(&" ".repeat(usize::from(col - next)));
                    text.push_str(cell.contents());
                    next = col + if cell.is_wide() { 2 } else { 1 };
                }
            }
            text
        }).collect()
    }

    #[test]
    fn shrinking_through_a_wide_character_leaves_an_editable_margin() {
        let mut p = Parser::new(0);
        p.set_size(4, 12);
        p.process("1234567890末".as_bytes());
        assert_eq!(p.live().rows[0], "1234567890末");
        p.set_size(4, 11);
        assert_eq!(p.live().rows[0], "1234567890");
        p.process(b"\x1b[1;11H\x1b[K!");
        assert_eq!(p.live().rows[0], "1234567890!");
    }

    #[test]
    fn live_rows_match_cells_after_edits_scrolling_and_resize() {
        let mut p = Parser::new(20);
        p.set_size(4, 15);
        for bytes in [
            "first\r\nsecond\r\nthird\r\nfourth\r\nfifth",
            "\x1b[H漢字", "\x1b[1;2HX", "\x1b[2;6He", "\u{301}",
            "\x1b[3;2H\x1b[2@", "\x1b[2P", "\x1b[2X", "\x1b[1K",
            "\x1b[2;15HZ", "\x1b[2;7H\x1b[K", "\x1b[2K",
            "\x1b[2;1H\x1b[L", "\x1b[M", "\x1b[4;1H0123456789abcde!", "\r\n",
            "\x1b[?1049hAlternate", "\x1b[?1049l", "\x1b[2J", "\x1b[1;14H末",
        ] {
            p.process(bytes.as_bytes());
            p.set_scrollback(1);
            let back = p.screen().scrollback();
            let rows = p.live();
            assert_eq!(p.screen().scrollback(), back);
            p.at_bottom(|s| {
                assert_eq!(rows.rows, cells(s, 0, 15), "{bytes:?}");
                assert_eq!(s.rows(2, 11).collect::<Vec<_>>(), cells(s, 2, 11), "{bytes:?}");
            });
        }
        p.set_scrollback(0);
        for width in [8, 25] {
            p.set_size(4, width);
            assert_eq!(p.live().rows, cells(p.screen(), 0, width));
        }
    }
}
