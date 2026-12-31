//! All sessions: every running session in one list (the sidebar's All sessions, alt+0), filling the body beside
//! the sidebar the way the new-session screen does. Each row says what the session is, where it runs, what it's
//! doing (needs you, working, done, idle) and what that's about; the ones that need you come first. Type to
//! search, Tab switches status filters, ← and → pick how far back it looks (4 hours to a week, or all of them, as
//! the phone's chat list does), Delete closes the selected session. Enter (or a second
//! click) opens a session on its own; the back arrow before its tabs, the mouse's back button or All sessions
//! again comes back here, on the row you left. The same sessions show live, tiled or in one column, from its
//! Grid and Full width (see `app/session_list.rs`).

/// Drawn by the desktop app (`bro gui`).
#[cfg(feature = "gui")]
pub(crate) mod gui;

use crate::layout::PaneId;
use crate::theme::Theme;
use crate::ui::{self, fg, muted};
use bro_core::Harness;
use bro_core::config::Recency;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

/// What a session is doing, in the order the list shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum State {
    /// a permission to give, a question its turn ended on
    NeedsYou,
    /// its agent (or its subagents, its background tasks) at work
    Working,
    /// finished while you weren't looking
    Done,
    Idle,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::NeedsYou => "Needs you",
            State::Working => "Working",
            State::Done => "Done",
            State::Idle => "Idle",
        }
    }
}

/// One running session, as the list reads it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub pane: PaneId,
    /// your name for it, its agent's title, else its login · model
    pub title: String,
    pub harness: Option<Harness>,
    pub orchestrator: bool,
    pub project_key: String,
    pub project_name: String,
    /// its agent, login and model: "claude · work · opus"
    pub who: String,
    pub state: State,
    /// how long its question waits before Claude goes on by itself
    pub timer: Option<bro_bridge::QuestionTimer>,
    /// What its state is about, and what to call that: why it waits on you, what it works on, its last reply
    pub summary: Option<(&'static str, String)>,
    /// the latest prompt you sent it
    pub prompt: Option<String>,
    pub branch: Option<String>,
    /// the folder it runs in
    pub cwd: String,
    /// seconds since it last did anything
    pub updated_secs: u64,
    /// seconds since it was last used, as the time filter counts it: 0 while it works
    pub used_secs: u64,
    /// seconds since it opened
    pub open_secs: u64,
    /// its subagents and background tasks still at work
    pub background: (usize, usize),
    /// teammates in the agent team it leads
    pub teammates: usize,
    /// the session you were on when the list opened
    pub current: bool,
}

impl Entry {
    fn matches(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let summary = self.summary.as_ref().map(|(_, s)| s.as_str()).unwrap_or_default();
        let hay = format!("{} {} {} {} {} {} {} {}", self.title, self.project_name, self.who, self.state.label(), summary, self.prompt.as_deref().unwrap_or_default(), self.cwd, self.branch.as_deref().unwrap_or_default()).to_lowercase();
        query.split_whitespace().all(|word| hay.contains(word))
    }
}

/// Which sessions the list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Filter {
    #[default]
    All,
    NeedsYou,
    Working,
    Done,
    Idle,
}

impl Filter {
    pub const EVERY: [Filter; 5] = [Filter::All, Filter::NeedsYou, Filter::Working, Filter::Done, Filter::Idle];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::NeedsYou => "Needs you",
            Filter::Working => "Working",
            Filter::Done => "Done",
            Filter::Idle => "Idle",
        }
    }

    fn takes(self, state: State) -> bool {
        match self {
            Filter::All => true,
            Filter::NeedsYou => state == State::NeedsYou,
            Filter::Working => state == State::Working,
            Filter::Done => state == State::Done,
            Filter::Idle => state == State::Idle,
        }
    }
}

/// What a key or click asks of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    None,
    Close,
    /// show this session on its own
    Open(PaneId),
    /// Close the named session, leaving the list open.
    CloseSession(PaneId),
    /// the sessions the time filter leaves, tiled
    Tiles,
    /// One column with the selected session open inline.
    FullWidth,
    /// look this far back
    Within(Recency),
    /// the new-session screen
    New,
}

/// Something to click in the terminal UI's drawing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Row(PaneId),
    CloseSession(PaneId),
    Filter(Filter),
    Within(Recency),
    Close,
    Tiles,
    FullWidth,
    Open(PaneId),
    New,
}

pub(crate) struct SessionList {
    /// every running session, the ones that need you first
    pub entries: Vec<Entry>,
    /// the row the keys are on
    pub sel: Option<PaneId>,
    pub filter: Filter,
    /// how far back it looks
    pub within: Recency,
    /// what you typed to search
    pub query: String,
    /// rows a page holds, as last drawn
    rows: usize,
    /// the terminal UI's first row shown
    top: usize,
    hits: Vec<(Rect, Hit)>,
    /// Bind desktop hit targets to the panes we actually painted. Live status
    /// updates can reorder the list between a frame and a mouse event.
    #[cfg(feature = "gui")]
    painted: Vec<PaneId>,
}

fn filtered<'a>(entries: &'a [Entry], filter: Filter, within: Recency, query: &str) -> Vec<&'a Entry> {
    let query = query.trim().to_lowercase();
    entries.iter().filter(|e| within.admits(e.used_secs) && filter.takes(e.state) && e.matches(&query)).collect()
}

impl SessionList {
    /// The list with the keys on `sel` (the session you're on).
    pub fn new(sel: Option<PaneId>) -> SessionList {
        SessionList {
            entries: vec![], sel, filter: Filter::All, within: Recency::All, query: String::new(), rows: 1, top: 0, hits: vec![],
            #[cfg(feature = "gui")]
            painted: vec![],
        }
    }

    /// The sessions as they are now (before each draw); the keys stay on their session as rows move.
    pub fn set_entries(&mut self, entries: Vec<Entry>) {
        self.entries = entries;
        self.settle();
    }

    /// The sessions the filters and the search leave.
    pub fn view(&self) -> Vec<&Entry> {
        filtered(&self.entries, self.filter, self.within, &self.query)
    }

    /// How many sessions `filter` holds in the time it looks back (whatever the search says).
    pub fn count(&self, filter: Filter) -> usize {
        self.entries.iter().filter(|e| self.within.admits(e.used_secs) && filter.takes(e.state)).count()
    }

    /// How many more there would be with no time filter.
    pub fn older(&self) -> usize {
        filtered(&self.entries, self.filter, Recency::All, &self.query).len() - self.view().len()
    }

    pub fn selected(&self) -> Option<&Entry> {
        let sel = self.sel?;
        self.view().into_iter().find(|e| e.pane == sel)
    }

    /// Where the keys are in [`Self::view`].
    pub fn index(&self) -> Option<usize> {
        let sel = self.sel?;
        self.view().iter().position(|e| e.pane == sel)
    }

    /// Keep the keys on a row that's shown: the first, when theirs is gone or filtered out.
    fn settle(&mut self) {
        if self.index().is_none() {
            self.sel = self.view().first().map(|e| e.pane);
        }
    }

    pub fn set_filter(&mut self, filter: Filter) {
        self.filter = filter;
        self.settle();
    }

    pub fn set_within(&mut self, within: Recency) {
        self.within = within;
        self.settle();
    }

    /// The next time filter along, stopping at the ends.
    fn step_within(&self, d: i32) -> Outcome {
        let at = Recency::EVERY.iter().position(|r| *r == self.within).unwrap_or(0) as i32;
        let to = Recency::EVERY[(at + d).clamp(0, Recency::EVERY.len() as i32 - 1) as usize];
        if to == self.within { Outcome::None } else { Outcome::Within(to) }
    }

    fn cycle_filter(&mut self, d: i32) {
        let at = Filter::EVERY.iter().position(|f| *f == self.filter).unwrap_or(0) as i32;
        self.set_filter(Filter::EVERY[(at + d).rem_euclid(Filter::EVERY.len() as i32) as usize]);
    }

    /// Move the keys `d` rows, stopping at the ends.
    pub fn move_by(&mut self, d: i32) {
        let view = self.view();
        if view.is_empty() {
            return;
        }
        let at = view.iter().position(|e| self.sel == Some(e.pane)).unwrap_or(0) as i32;
        let to = (at + d).clamp(0, view.len() as i32 - 1) as usize;
        self.sel = Some(view[to].pane);
    }

    fn edge(&mut self, last: bool) {
        let view = self.view();
        self.sel = if last { view.last() } else { view.first() }.map(|e| e.pane);
    }

    /// A click on a row: the keys go there; on the row they're on already, it opens.
    pub fn pick(&mut self, pane: PaneId) -> Outcome {
        if self.sel == Some(pane) {
            return Outcome::Open(pane);
        }
        if self.view().iter().any(|e| e.pane == pane) {
            self.sel = Some(pane);
        }
        Outcome::None
    }

    /// What Enter does: open the row the keys are on.
    pub fn open(&self) -> Outcome {
        self.selected().map_or(Outcome::None, |e| Outcome::Open(e.pane))
    }

    pub fn close_selected(&self) -> Outcome {
        self.selected().map_or(Outcome::None, |e| Outcome::CloseSession(e.pane))
    }

    /// Keep your place when closing several rows, even in a filtered view.
    pub fn removing(&mut self, pane: PaneId) {
        if self.sel == Some(pane) {
            let rows = self.view();
            if let Some(i) = rows.iter().position(|e| e.pane == pane) {
                self.sel = rows.get(i + 1).or_else(|| rows[..i].last()).map(|e| e.pane);
            }
        }
    }

    /// How many rows a page holds (PgUp / PgDn move by that many).
    pub(crate) fn set_rows(&mut self, rows: usize) {
        self.rows = rows.max(1);
    }

    pub fn paste(&mut self, s: &str) {
        self.query.extend(s.chars().filter(|c| !c.is_control()));
        self.settle();
    }

    pub fn key(&mut self, k: KeyEvent) -> Outcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.rows.max(1) as i32;
        match k.code {
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                self.settle();
            }
            KeyCode::Esc => return Outcome::Close,
            KeyCode::Enter => return self.open(),
            KeyCode::Delete => return self.close_selected(),
            KeyCode::Down => self.move_by(1),
            KeyCode::Up => self.move_by(-1),
            KeyCode::Char('n') if ctrl => self.move_by(1),
            KeyCode::Char('p') if ctrl => self.move_by(-1),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::Home => self.edge(false),
            KeyCode::End => self.edge(true),
            KeyCode::Tab => self.cycle_filter(1),
            KeyCode::BackTab => self.cycle_filter(-1),
            KeyCode::Right => return self.step_within(1),
            KeyCode::Left => return self.step_within(-1),
            KeyCode::Char('t') if ctrl => return Outcome::Tiles,
            KeyCode::Char('f') if ctrl => return Outcome::FullWidth,
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.settle();
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.settle();
            }
            KeyCode::Char(c) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => {
                self.query.push(c);
                self.settle();
            }
            _ => {}
        }
        Outcome::None
    }

    /// The terminal UI's mouse: the wheel moves the keys, a click picks a row (again: opens it), a filter or a
    /// button.
    pub fn mouse(&mut self, m: MouseEvent) -> Outcome {
        let pos = Position { x: m.column, y: m.row };
        match m.kind {
            MouseEventKind::ScrollDown => self.move_by(2),
            MouseEventKind::ScrollUp => self.move_by(-2),
            MouseEventKind::Down(button @ (MouseButton::Left | MouseButton::Middle)) => match self.hits.iter().find(|(r, _)| r.contains(pos)).map(|(_, h)| *h) {
                Some(Hit::CloseSession(pane)) => return Outcome::CloseSession(pane),
                Some(Hit::Row(pane)) if button == MouseButton::Middle => return Outcome::CloseSession(pane),
                _ if button == MouseButton::Middle => {}
                Some(Hit::Row(pane)) => return self.pick(pane),
                Some(Hit::Filter(f)) => self.set_filter(f),
                Some(Hit::Within(r)) => return Outcome::Within(r),
                Some(Hit::Close) => return Outcome::Close,
                Some(Hit::Tiles) => return Outcome::Tiles,
                Some(Hit::FullWidth) => return Outcome::FullWidth,
                Some(Hit::Open(id)) if self.sel == Some(id) => return self.open(),
                Some(Hit::New) => return Outcome::New,
                Some(Hit::Open(_)) | None => {}
            },
            _ => {}
        }
        Outcome::None
    }
}

/// How long ago, as a word: "now", "4m ago".
pub(crate) fn ago(secs: u64) -> String {
    match crate::util::short_dur(secs) {
        now if now == "now" => now,
        other => format!("{other} ago"),
    }
}

/// "3 older sessions": how many the time filter leaves out.
pub(crate) fn older_words(older: usize) -> String {
    format!("{older} older {}", if older == 1 { "session" } else { "sessions" })
}

/// What the ones it leaves out have in common: "last used more than 4 hours ago".
pub(crate) fn older_since(within: Recency) -> String {
    format!("last used more than {} ago", within.span())
}

/// What to say when no row shows.
pub(crate) fn empty_words(v: &SessionList) -> String {
    if v.older() > 0 {
        let window = v.within.window();
        return match v.filter {
            _ if !v.query.trim().is_empty() => format!("No match in {window}"),
            Filter::All => format!("No sessions used in {window}"),
            Filter::NeedsYou => format!("Nothing from {window} needs you"),
            Filter::Working => format!("Nothing from {window} is working"),
            Filter::Done => format!("Nothing finished in {window}"),
            Filter::Idle => format!("No idle sessions from {window}"),
        };
    }
    let words = if v.entries.is_empty() {
        "No sessions are running"
    } else if !v.query.trim().is_empty() {
        "No session matches that search"
    } else {
        match v.filter {
            Filter::NeedsYou => "Nothing needs you right now",
            Filter::Working => "Nothing is working right now",
            Filter::Done => "No finished sessions to review",
            Filter::Idle => "No idle sessions",
            Filter::All => "No sessions are running",
        }
    };
    words.into()
}

/// The time filter as one row of choices ending at `right` (or starting at `left` when that's all the room there
/// is), and where each one is: shared by the list and the live view.
pub(crate) fn time_strip(f: &mut Frame, row: Rect, within: Recency, hover: Option<Position>, t: &Theme) -> Vec<(Rect, Recency)> {
    let mut x = row.right().saturating_sub(TIME_W).max(row.x);
    let mut hits = vec![];
    for r in Recency::EVERY {
        let text = format!(" {} ", r.label());
        let at = Rect { x, width: ui::width(&text) as u16, height: 1, ..row };
        if at.right() > row.right() { break; }
        let style = if r == within {
            ui::band_style(t.accent, true, t).add_modifier(Modifier::BOLD)
        } else if hover.is_some_and(|p| at.contains(p)) {
            ui::bold_accent(t)
        } else {
            muted(t)
        };
        ui::line(f, at, vec![Span::styled(text, style)]);
        hits.push((at, r));
        x += at.width;
    }
    hits
}

/// How wide [`time_strip`] is: every label and a space either side.
pub(crate) const TIME_W: u16 = 27;

/// A state's mark and colour in the terminal: each its own shape, so they read without colour too.
fn state_mark(state: State, time: f64, t: &Theme) -> (&'static str, Color) {
    match state {
        State::NeedsYou => ("●", t.warning()),
        State::Working => (["◐", "◓", "◑", "◒"][(time * 6.0) as usize % 4], t.accent),
        State::Done => ("✓", t.good),
        State::Idle => ("○", t.muted),
    }
}

fn status(e: &Entry, time: f64, t: &Theme, width: usize) -> Vec<Span<'static>> {
    let (mark, mut color) = state_mark(e.state, time, t);
    if e.state == State::NeedsYou { color = ui::ask_color(e.timer, t); }
    let mut spans = vec![Span::styled(format!("{mark} "), fg(color).add_modifier(Modifier::BOLD))];
    if width >= 34 {
        let label = e.timer.map_or_else(|| e.state.label().to_owned(), |v| format!("Asks {}", v.clock(crate::util::now_ms())));
        spans.push(Span::styled(ui::pad(&label, 10), fg(color)));
    }
    spans
}

/// A wide list shows the selected session without taking input away from search.
fn preview(f: &mut Frame, r: Rect, e: &Entry, time: f64, t: &Theme) -> Rect {
    use ratatui::widgets::{Paragraph, Wrap};
    let row = |i| Rect { y: r.y + i, height: 1, ..r };
    ui::line(f, row(0), vec![Span::styled(ui::fit(&e.title, r.width as usize), ui::bold())]);
    ui::line_lr(f, row(1), status(e, time, t, 40), vec![Span::styled(ago(e.updated_secs), muted(t))]);
    let project = crate::theme::project_color(&e.project_key, t);
    ui::line(f, row(3), vec![Span::styled(e.project_name.clone(), fg(project).add_modifier(Modifier::BOLD))]);
    ui::line(f, row(4), vec![Span::styled(ui::fit(&e.who, r.width as usize), fg(t.fg))]);
    ui::line(f, row(5), vec![Span::styled(ui::fit(&e.cwd, r.width as usize), muted(t))]);
    let mut y = r.y + 6;
    let open = Rect { y: r.bottom() - 1, height: 1, ..r };
    let mut line = |text: String| {
        if y + 1 < open.y {
            ui::line(f, Rect { y, height: 1, ..r }, vec![Span::styled(ui::fit(&text, r.width as usize), muted(t))]);
            y += 1;
        }
    };
    if let Some(branch) = &e.branch { line(format!("Branch  {branch}")); }
    line(format!("Opened {}", ago(e.open_secs)));
    if e.background != (0, 0) { line(crate::sidebar::background_words(e.background.0, e.background.1)); }
    if e.teammates > 0 { line(format!("Teammates  {}", e.teammates)); }
    let summary = e.summary.as_ref().map(|(heading, text)| (*heading, text)).or_else(|| e.prompt.as_ref().map(|text| ("You asked", text)));
    if let Some((heading, body)) = summary && y + 2 < open.y
    {
        let ink = if e.state == State::NeedsYou { ui::ask_color(e.timer, t) } else { t.fg };
        ui::line(f, Rect { y: y + 1, height: 1, ..r }, vec![Span::styled(heading, fg(ink).add_modifier(Modifier::BOLD))]);
        let text = Rect { y: y + 2, height: open.y - y - 2, ..r };
        f.render_widget(Paragraph::new(body.as_str()).style(fg(ink)).wrap(Wrap { trim: true }), text);
    }
    let style = ui::band_style(t.accent, true, t).add_modifier(Modifier::BOLD);
    f.buffer_mut().set_style(open, style);
    ui::line_lr(f, open, vec![Span::styled(" Open session", style)], vec![Span::styled("Enter ", style)]);
    open
}

/// A collapsed row in Full width. Only its expanded neighbour owns a live terminal viewport.
pub(crate) fn summary(f: &mut Frame, r: Rect, e: &Entry, time: f64, t: &Theme, hot: bool) {
    let project = crate::theme::project_color(&e.project_key, t);
    if hot { f.buffer_mut().set_style(r, Style::default().bg(crate::theme::project_tint(project, t))); }
    let mut left = vec![Span::styled(" › ", ui::accent(t)), Span::styled(e.project_name.clone(), fg(project)),
        Span::styled(format!("  {}", e.title), ui::bold())];
    if let Some((_, text)) = &e.summary { left.push(Span::styled(format!("  {text}"), muted(t))); }
    ui::line_lr(f, r, left, status(e, time, t, r.width as usize));
}

/// Rows a session takes: its name and state, then where it runs and what it's about.
const ROW_H: u16 = 2;

/// Draw the list over `area` (the body, beside the sidebar).
pub fn draw(f: &mut Frame, area: Rect, v: &mut SessionList, t: &Theme, time: f64) {
    v.hits.clear();
    ui::clear(f, area, t);
    let title = Line::from(vec![Span::raw(" "), Span::styled("All sessions", ui::bold_accent(t)), Span::raw(" ")]);
    let inner = ui::frame_ex(f, area, title, None, None, true, t);
    let close = Rect { x: area.right().saturating_sub(5), y: area.y, width: 3, height: 1 };
    if area.width >= 24 {
        ui::line(f, close, vec![Span::styled(" × ", fg(t.danger).add_modifier(Modifier::BOLD))]);
        v.hits.push((close, Hit::Close));
    }
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
    if inner.height < 5 || inner.width < 20 {
        return;
    }
    let inner = ui::hint_line(f, inner, &[("⏎", "open"), ("↑↓", "move"), ("tab", "status"), ("←→", "time"), ("^f", "full width"), ("^t", "grid"), ("del", "close session"), ("esc", "back")], t);
    let row = |y: u16| Rect { y, height: 1, ..inner };

    // Reserve a toolbar so a long filter label never hides New session or the layout controls.
    let many = v.entries.len() > 1;
    let tight = inner.width < 44;
    let actions = [
        (Hit::New, if tight { "+ New" } else { "+ New session" }),
        (Hit::Tiles, "Grid"),
        (Hit::FullWidth, if tight { "Full" } else { "Full width" }),
    ];
    let mut end = inner.right();
    for (hit, label) in actions.into_iter().take(if many { 3 } else { 1 }) {
        let w = ui::width(label) as u16 + 2;
        if end < inner.x + w { break; }
        let r = Rect { x: end - w, width: w, ..row(inner.y) };
        let style = if hit == Hit::New { ui::band_style(t.accent, true, t) } else { ui::bold_accent(t) };
        ui::line(f, r, vec![Span::styled(format!(" {label} "), style)]);
        v.hits.push((r, hit));
        end = r.x.saturating_sub(1);
    }
    let inline = end.saturating_sub(inner.x) >= 24;
    let mut x = inner.x;
    let counts = Filter::EVERY.map(|filter| v.count(filter).to_string());
    let digits: usize = counts.iter().map(String::len).sum();
    let names: usize = Filter::EVERY.iter().map(|filter| ui::width(filter.label())).sum();
    let compact = (inner.width as usize) < names + digits + 10;
    let padded = inner.width as usize >= (if compact { 7 } else { names }) + digits + 15;
    for ((filter, short), count) in Filter::EVERY.into_iter().zip(["All", "●", "◐", "✓", "○"]).zip(counts) {
        let on = v.filter == filter;
        let label = if compact { short } else { filter.label() };
        let text = if padded { format!(" {label} {count} ") } else if compact { format!("{label}{count} ") } else { format!("{label} {count} ") };
        let w = ui::width(&text) as u16;
        if x + w > inner.right() { break; }
        let style = if on {
            ui::band_style(t.accent, true, t).add_modifier(Modifier::BOLD)
        } else if filter == Filter::NeedsYou && count != "0" {
            fg(t.warning())
        } else {
            muted(t)
        };
        let r = Rect { x, y: inner.y + 1, width: w, ..row(inner.y) };
        ui::line(f, r, vec![Span::styled(text, style)]);
        v.hits.push((r, Hit::Filter(filter)));
        x += w;
    }
    // how far back it looks: at the end of the status row, else on the one below (a row of its own under a search
    // that already has that one)
    let beside = x + 2 + TIME_W <= inner.right();
    let own = !beside && !inline;
    let line = row(inner.y + if beside { 1 } else if own { 3 } else { 2 });
    for (r, within) in time_strip(f, if beside { line } else { Rect { width: TIME_W.min(line.width), ..line } }, v.within, None, t) {
        v.hits.push((r, Hit::Within(within)));
    }
    // the search
    let search = if v.query.is_empty() {
        vec![Span::styled(format!("{}type to search", ui::lead("search")), muted(t))]
    } else {
        vec![Span::styled(ui::lead("search"), ui::accent(t)), Span::styled(v.query.clone(), ui::bold()), Span::styled("▏", ui::accent(t))]
    };
    let search_area = if inline {
        Rect { width: end - inner.x, ..row(inner.y) }
    } else { row(inner.y + 2) };
    ui::line(f, search_area, search);

    let above = 3 + u16::from(own);
    let mut list = Rect { y: inner.y + above, height: inner.height.saturating_sub(above), ..inner };
    if list.is_empty() { return; }
    // the ones the time filter leaves out, under the rows
    let older = v.older();
    let foot = (older > 0 && list.height > 2 * ROW_H).then(|| Rect { y: list.bottom() - 1, height: 1, ..list });
    if let Some(r) = foot {
        list.height -= 1;
        let mut left = vec![Span::styled(format!("  {}", older_words(older)), muted(t))];
        if r.width >= 60 { left.push(Span::styled(format!(" · {}", older_since(v.within)), muted(t))); }
        ui::line_lr(f, r, left, vec![Span::styled("Show all ", ui::bold_accent(t))]);
        v.hits.push((r, Hit::Within(Recency::All)));
    }
    let fits = (list.height / ROW_H).max(1) as usize;
    v.set_rows(fits);
    // Keep only references to the entries we display, including the selected one in the preview.
    let view = filtered(&v.entries, v.filter, v.within, &v.query);
    if view.is_empty() {
        ui::line(f, row(list.y), vec![Span::styled(format!("  {}", empty_words(v)), muted(t))]);
        return;
    }
    // keep the keys' row in view
    let at = view.iter().position(|e| v.sel == Some(e.pane)).unwrap_or(0);
    if list.width >= 90 && list.height >= 10 {
        let width = (list.width * 2 / 5).min(58);
        let panel = Rect { x: list.right() - width, width, ..list };
        list.width -= width + 3;
        for y in list.y..list.bottom() {
            ui::line(f, Rect::new(panel.x - 2, y, 1, 1), vec![Span::styled("│", fg(t.frame))]);
        }
        let open = preview(f, panel, view[at], time, t);
        v.hits.push((open, Hit::Open(view[at].pane)));
    }
    if at < v.top {
        v.top = at;
    } else if at >= v.top + fits {
        v.top = at + 1 - fits;
    }
    v.top = v.top.min(view.len().saturating_sub(fits));
    let width = list.width as usize;
    for (k, e) in view.iter().enumerate().skip(v.top).take(fits) {
        let y = list.y + ((k - v.top) as u16) * ROW_H;
        let r = Rect { y, height: ROW_H.min(list.bottom().saturating_sub(y)), ..list };
        let on = v.sel == Some(e.pane);
        if on {
            f.buffer_mut().set_style(r, Style::default().bg(crate::theme::project_tint(t.accent, t)));
        }
        // The close target takes priority over the row, including on narrow terminals.
        let end = Rect { x: r.right() - 3, width: 3, height: 1, ..r };
        v.hits.push((end, Hit::CloseSession(e.pane)));
        v.hits.push((r, Hit::Row(e.pane)));
        // its state and when it last did anything, at the right
        let mut right = status(e, time, t, width);
        if width >= 48 {
            right.push(Span::styled(format!("{:>8} ", ago(e.updated_secs)), muted(t)));
        }
        let right_w: usize = right.iter().map(|s| ui::width(&s.content)).sum();
        let brand = if e.orchestrator { crate::theme::gold(t) } else { ui::harness_color(e.harness, t) };
        let glyph = if e.orchestrator { "★" } else { ui::harness_glyph(e.harness) };
        let name_w = width.saturating_sub(right_w + 7);
        let mut name = if on { ui::bold() } else { fg(t.fg) };
        if e.current {
            name = name.add_modifier(Modifier::UNDERLINED);
        }
        let left = vec![
            Span::styled(if on { "▌ " } else { "  " }, ui::accent(t)),
            Span::styled(format!("{glyph} "), fg(brand)),
            Span::styled(ui::fit(&e.title, name_w), name),
        ];
        ui::line_lr(f, Rect { width: r.width - 3, height: 1, ..r }, left, right);
        ui::line(f, end, vec![Span::styled(" × ", if on { fg(t.danger) } else { muted(t) })]);
        if r.height < 2 {
            continue;
        }
        // where it runs, then what its state is about
        let project = if e.orchestrator { crate::theme::gold(t) } else { crate::theme::project_color(&e.project_key, t) };
        let mut under = vec![Span::raw("    "), Span::styled(e.project_name.clone(), fg(project))];
        // On a split page the preview already names the provider. Give the row to the pending question.
        if e.summary.is_none() || width >= 72 {
            under.push(Span::styled(format!(" · {}", e.who), muted(t)));
        }
        if let Some((_, text)) = &e.summary {
            let used: usize = under.iter().map(|s| ui::width(&s.content)).sum();
            let room = width.saturating_sub(used + 4);
            if room >= 12 {
                under.push(Span::styled(" · ", muted(t)));
                let style = if e.state == State::NeedsYou { fg(ui::ask_color(e.timer, t)) } else { muted(t) };
                under.push(Span::styled(ui::fit(text, room), style));
            }
        }
        ui::line(f, Rect { y: y + 1, height: 1, ..r }, under);
    }
    // more above or below
    if v.top + fits < view.len() {
        let more = format!(" {} more ▾ ", view.len() - v.top - fits);
        let w = ui::width(&more) as u16;
        if area.width > w + 8 {
            ui::line(f, Rect { x: area.right() - w - 2, y: area.bottom() - 1, width: w, height: 1 }, vec![Span::styled(more, muted(t))]);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn entry(pane: PaneId, title: &str, project: &str, state: State) -> Entry {
        Entry {
            pane,
            title: title.into(),
            harness: Some(Harness::Claude),
            orchestrator: false,
            project_key: project.into(),
            project_name: project.into(),
            who: "claude · work · opus".into(),
            state,
            timer: None,
            summary: (state == State::NeedsYou).then(|| ("Waiting for you", "Allow the installer to run?".to_string())),
            prompt: Some("fix the installer".into()),
            branch: Some("main".into()),
            cwd: "~/code".into(),
            updated_secs: 60 * pane as u64,
            used_secs: if state == State::Working { 0 } else { 60 * pane as u64 },
            open_secs: 600,
            background: (0, 0),
            teammates: 0,
            current: false,
        }
    }

    pub(crate) fn list() -> SessionList {
        let mut v = SessionList::new(Some(3));
        v.set_entries(vec![
            entry(1, "Review installer changes", "bro", State::NeedsYou),
            entry(2, "Fix the focus view", "bro", State::Working),
            entry(3, "Workout timer", "gains", State::Working),
            entry(4, "Update launcher copy", "bro", State::Done),
            entry(5, "Inspect service logs", "watch", State::Idle),
        ]);
        v
    }

    fn key(v: &mut SessionList, code: KeyCode) -> Outcome {
        v.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn the_keys_start_on_your_session_move_and_open() {
        let mut v = list();
        assert_eq!(v.sel, Some(3), "the session you were on");
        assert_eq!(key(&mut v, KeyCode::Down), Outcome::None);
        assert_eq!(v.sel, Some(4));
        key(&mut v, KeyCode::End);
        key(&mut v, KeyCode::Down);
        assert_eq!(v.sel, Some(5), "stops on the last row");
        key(&mut v, KeyCode::Home);
        assert_eq!(key(&mut v, KeyCode::Enter), Outcome::Open(1));
        assert_eq!(key(&mut v, KeyCode::Esc), Outcome::Close);
    }

    #[test]
    fn filters_and_the_search_narrow_the_list_and_keep_the_keys_on_a_row() {
        let mut v = list();
        assert_eq!((v.count(Filter::All), v.count(Filter::NeedsYou), v.count(Filter::Working)), (5, 1, 2));
        key(&mut v, KeyCode::Tab);
        assert_eq!(v.filter, Filter::NeedsYou);
        assert_eq!(v.sel, Some(1), "the keys' row was filtered out: the first one left");
        key(&mut v, KeyCode::Tab);
        assert_eq!(v.view().iter().map(|e| e.pane).collect::<Vec<_>>(), [2, 3]);
        key(&mut v, KeyCode::BackTab);
        key(&mut v, KeyCode::BackTab);
        assert_eq!(v.filter, Filter::All);
        for c in "gains".chars() {
            key(&mut v, KeyCode::Char(c));
        }
        assert_eq!(v.view().iter().map(|e| e.pane).collect::<Vec<_>>(), [3], "by project");
        assert_eq!(key(&mut v, KeyCode::Esc), Outcome::None, "esc clears the search first");
        assert_eq!(v.view().len(), 5);
        v.set_filter(Filter::Done);
        v.paste("main ~/code");
        assert_eq!(v.open(), Outcome::Open(4), "search includes branch and folder");
        v.set_filter(Filter::Idle);
        assert_eq!(v.open(), Outcome::Open(5));
        key(&mut v, KeyCode::Esc);
        v.paste("no such session");
        assert!(v.view().is_empty());
        assert_eq!(v.open(), Outcome::None);
        assert_eq!(empty_words(&v), "No session matches that search");
    }

    #[test]
    fn the_time_filter_leaves_the_sessions_used_since_and_counts_the_rest() {
        let mut v = list();
        for (i, hours) in [1, 100, 0, 30, 6].into_iter().enumerate() {
            v.entries[i].used_secs = hours * 3600;
        }
        let shown = |v: &SessionList| v.view().iter().map(|e| e.pane).collect::<Vec<_>>();
        assert_eq!((shown(&v).len(), v.older()), (5, 0), "all of them until you pick a time");
        assert_eq!(key(&mut v, KeyCode::Right), Outcome::None, "All is the last choice");
        assert_eq!(key(&mut v, KeyCode::Left), Outcome::Within(Recency::Week));
        v.sel = Some(5);
        v.set_within(Recency::H4);
        assert_eq!((shown(&v), v.older()), (vec![1, 3], 3));
        assert_eq!(v.sel, Some(1), "the keys' row was too old: the first one left");
        assert_eq!((v.count(Filter::All), v.count(Filter::Working), v.count(Filter::Idle)), (2, 1, 0), "the tabs count what's in it");
        assert_eq!(key(&mut v, KeyCode::Left), Outcome::None, "4 hours is the first choice");
        assert_eq!(key(&mut v, KeyCode::Right), Outcome::Within(Recency::H8));
        v.set_within(Recency::H8);
        assert_eq!(shown(&v), [1, 3, 5]);
        v.set_within(Recency::H48);
        assert_eq!((shown(&v), v.older()), (vec![1, 3, 4, 5], 1));
        // with nothing left it says how long it's been, by what you filtered for
        v.set_within(Recency::H4);
        v.set_filter(Filter::Idle);
        assert!(shown(&v).is_empty());
        assert_eq!((empty_words(&v).as_str(), v.older()), ("No idle sessions from the last 4 hours", 1));
        v.paste("no such session");
        assert_eq!((empty_words(&v).as_str(), v.older()), ("No session matches that search", 0), "older ones don't match either");
        assert_eq!((older_words(1).as_str(), older_since(Recency::Week).as_str()), ("1 older session", "last used more than a week ago"));
    }

    #[test]
    fn the_terminal_drawing_offers_every_time_and_the_older_sessions() {
        let mut v = list();
        v.entries[4].used_secs = 9 * 3600;
        v.set_within(Recency::H8);
        let t = crate::theme::get("paper");
        let click = |r: Rect| MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE };
        for width in [34, 46, 50, 80, 110] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
            term.draw(|f| draw(f, f.area(), &mut v, &t, 0.0)).unwrap();
            let s = crate::testkit::dump(term.backend().buffer());
            let at = |want: Recency| v.hits.iter().find(|(_, h)| *h == Hit::Within(want)).map(|(r, _)| *r);
            for r in Recency::EVERY {
                assert!(at(r).is_some_and(|r| r.right() < width), "{r:?} at {width}\n{s}");
            }
            assert!(s.contains("1 older session") && s.contains("Show all"), "{width}\n{s}");
            assert!(!s.contains("Inspect service logs"), "{s}");
            let times: Vec<Rect> = Recency::EVERY.iter().filter_map(|r| at(*r)).collect();
            assert!(v.hits.iter().filter(|(_, h)| matches!(h, Hit::Filter(_) | Hit::New | Hit::Tiles | Hit::FullWidth)).all(|(r, _)| times.iter().all(|t| !t.intersects(*r))), "{width}\n{s}");
            assert_eq!(v.mouse(click(times[1])), Outcome::Within(Recency::H8));
            let older = v.hits.iter().rev().find(|(r, h)| *h == Hit::Within(Recency::All) && r.width > 10).unwrap().0;
            assert_eq!(v.mouse(click(older)), Outcome::Within(Recency::All));
        }
    }

    #[test]
    fn deleting_a_session_keeps_the_nearest_row_in_the_filtered_list() {
        let mut v = list();
        v.set_filter(Filter::Working);
        assert_eq!(key(&mut v, KeyCode::Delete), Outcome::CloseSession(3));
        v.removing(3);
        assert_eq!(v.sel, Some(2), "last row goes back one");
        v.removing(2);
        assert_eq!(v.sel, Some(3), "otherwise select the next row");
        v.paste("no match");
        assert_eq!(key(&mut v, KeyCode::Delete), Outcome::None);
    }

    #[test]
    fn a_click_picks_a_row_and_again_opens_it() {
        let mut v = list();
        assert_eq!(v.pick(2), Outcome::None);
        assert_eq!(v.sel, Some(2));
        assert_eq!(v.pick(2), Outcome::Open(2));
        assert_eq!(v.pick(99), Outcome::None, "a session that's gone");
        assert_eq!(v.sel, Some(2));
    }

    #[test]
    fn the_keys_follow_their_session_as_the_list_changes() {
        let mut v = list();
        v.sel = Some(4);
        // it starts working: it moves up, the keys with it
        let mut next: Vec<Entry> = v.entries.clone();
        next.retain(|e| e.pane != 5);
        v.set_entries(next);
        assert_eq!(v.sel, Some(4));
        // it closes: the first row
        let rest: Vec<Entry> = v.entries.iter().filter(|e| e.pane != 4).cloned().collect();
        v.set_entries(rest);
        assert_eq!(v.sel, Some(1));
    }

    #[test]
    fn terminal_toolbar_and_preview_open_only_the_session_that_was_painted() {
        let mut v = list();
        let t = crate::theme::get("paper");
        let click = |r: Rect| MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE };
        for width in [32, 46, 50, 80, 110] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
            term.draw(|f| draw(f, f.area(), &mut v, &t, 0.0)).unwrap();
            for (target, outcome) in [(Hit::New, Outcome::New), (Hit::Tiles, Outcome::Tiles), (Hit::FullWidth, Outcome::FullWidth)] {
                let r = v.hits.iter().find_map(|(r, hit)| (*hit == target).then_some(*r)).unwrap();
                assert!(r.right() <= width);
                assert_eq!(v.mouse(click(r)), outcome);
            }
            assert_eq!(v.hits.iter().filter(|(_, hit)| matches!(hit, Hit::Filter(_))).count(), Filter::EVERY.len());
            if width == 110 {
                let s = crate::testkit::dump(term.backend().buffer());
                assert!(s.contains("Open session") && s.contains("~/code") && s.contains("main") && s.contains("fix the installer"));
                let r = v.hits.iter().find_map(|(r, hit)| matches!(hit, Hit::Open(3)).then_some(*r)).unwrap();
                assert_eq!(v.mouse(click(r)), Outcome::Open(3));
                v.move_by(1);
                assert_eq!(v.mouse(click(r)), Outcome::None);
            }
        }
    }

    #[test]
    fn the_terminal_drawing_lists_every_session_with_its_state() {
        let mut v = list();
        let t = crate::theme::get("tokyo-night");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        term.draw(|f| draw(f, f.area(), &mut v, &t, 0.0)).unwrap();
        let s = crate::testkit::dump(term.backend().buffer());
        assert!(s.contains("All sessions") && s.contains("All 5") && s.contains("Needs you 1") && s.contains("Working 2"), "{s}");
        assert!(s.contains("Review installer changes") && s.contains("Allow the installer to run?"), "{s}");
        assert!(s.contains("Inspect service logs") && s.contains("Idle") && s.contains("5m ago"), "{s}");
        // a click on a row picks it; on a filter, filters
        let row = v.hits.iter().find_map(|(r, h)| (*h == Hit::Row(1)).then_some(*r)).unwrap();
        let click = |r: Rect| MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE };
        assert_eq!(v.mouse(click(row)), Outcome::None);
        assert_eq!(v.mouse(click(row)), Outcome::Open(1));
        let end = v.hits.iter().find_map(|(r, h)| (*h == Hit::CloseSession(4)).then_some(*r)).unwrap();
        assert_eq!(v.mouse(click(end)), Outcome::CloseSession(4));
        assert_eq!(v.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Middle), ..click(row) }), Outcome::CloseSession(1));
        let working = v.hits.iter().find_map(|(r, h)| (*h == Hit::Filter(Filter::Working)).then_some(*r)).unwrap();
        v.mouse(click(working));
        assert_eq!(v.filter, Filter::Working);
        let close = v.hits.iter().find_map(|(r, h)| (*h == Hit::Close).then_some(*r)).unwrap();
        assert_eq!(v.mouse(click(close)), Outcome::Close);
    }
}
