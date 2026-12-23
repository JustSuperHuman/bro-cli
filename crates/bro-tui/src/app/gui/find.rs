//! Find in the active pane. The terminal walks the grid in small batches; the conversation
//! matches its text without laying out off-screen messages.

use super::{
    Gui, Ui,
    actions::Action,
    kit::{Cursor, Style, radius, size, weight, widgets},
    term::{
        draw::Drawn,
        mirror::{Mirror, Size},
    },
};
use crate::{pane::PaneId, textarea::TextArea};
use alacritty_terminal::{
    event::VoidListener,
    grid::Dimensions,
    index::{Column, Direction, Line, Point as Cell},
    term::{
        Config, Term, TermMode,
        search::{Match, RegexIter, RegexSearch},
    },
};
use bro_gfx::{Point, Rect, text::Align};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as Mods};
use regex::{Regex, RegexBuilder};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub(super) const BAR_HEIGHT: f32 = 40.0;
const MAX_QUERY: usize = 512;
const SCAN_ROWS: i32 = 256;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Target {
    Bar,
    Field,
    Previous,
    Next,
    Close,
}

pub(crate) struct Matches<T> {
    pub hits: Vec<T>,
    pub selected: Option<usize>,
    pub reveal: bool,
    movement: isize,
}

impl<T> Default for Matches<T> {
    fn default() -> Self {
        Self {
            hits: Vec::new(),
            selected: None,
            reveal: false,
            movement: 0,
        }
    }
}

impl<T> Matches<T> {
    pub fn navigate(&mut self, delta: isize) {
        self.movement = self.movement.saturating_add(delta);
    }

    pub fn apply_navigation(&mut self) {
        if self.movement == 0 || self.hits.is_empty() {
            return;
        }
        let len = self.hits.len() as isize;
        let from = self.selected.map_or(len - 1, |i| i as isize);
        self.selected = Some((from + self.movement.rem_euclid(len)).rem_euclid(len) as usize);
        self.movement = 0;
        self.reveal = true;
    }

    pub fn select_last(&mut self) {
        self.selected = self.hits.len().checked_sub(1);
        self.reveal = self.selected.is_some();
    }
}

pub(super) struct Find {
    pane: PaneId,
    pub focus: bool,
    pub editing: bool,
    input: TextArea,
    pub matcher: Option<Regex>,
    pub conversation: super::focus::Search,
    pub terminal: Terminal,
    field: Option<(Rect, super::kit::TextBox, Point, f32)>,
}

impl Find {
    fn new(pane: PaneId, focus: bool) -> Self {
        let mut input = TextArea::default();
        input.selectable = true;
        Self {
            pane,
            focus,
            editing: true,
            input,
            matcher: None,
            conversation: Default::default(),
            terminal: Default::default(),
            field: None,
        }
    }

    fn changed(&mut self) {
        let query = self.input.text();
        self.matcher = (self.focus && !query.is_empty())
            .then(|| literal(query).ok())
            .flatten();
        self.conversation.clear_matches();
        self.terminal = Terminal::default();
        if !self.focus && !query.is_empty() {
            self.terminal.query = Some(pattern(query));
            self.terminal.refresh = Some(Instant::now() + Duration::from_millis(40));
        }
    }

    pub fn draw(&mut self, ui: &mut Ui, bar: Rect, focused: bool) {
        let focused = focused && self.editing;
        let t = ui.t;
        ui.fill(bar, t.raised);
        ui.hline(bar.x, bar.bottom() - ui.hair(), bar.w, t.hairline);
        ui.hit_with(bar, Action::Find(self.pane, Target::Bar), Cursor::Default);
        let close = Rect::new(bar.right() - 29.0, bar.y + 6.0, 24.0, 28.0);
        let button = |ui: &mut Ui, r, glyph, label, target| {
            if widgets::icon_button(ui, r, glyph, t.muted, Action::Find(self.pane, target)) {
                widgets::tooltip(ui, r, label);
            }
        };
        button(ui, close, "\u{F0156}", "Close search (Esc)", Target::Close);
        let (count, selected, working) = if self.focus {
            let m = &self.conversation.matches;
            (m.hits.len(), m.selected, false)
        } else {
            let m = &self.terminal.matches;
            (m.hits.len(), m.selected, self.terminal.pending())
        };
        let mut end = close.x - 4.0;
        if bar.w >= 154.0 {
            for (glyph, label, target) in [
                ("\u{F0140}", "Next match (Enter)", Target::Next),
                (
                    "\u{F0143}",
                    "Previous match (Shift+Enter)",
                    Target::Previous,
                ),
            ] {
                end -= 23.0;
                button(
                    ui,
                    Rect::new(end, close.y, 23.0, close.h),
                    glyph,
                    label,
                    target,
                );
            }
        }
        if bar.w >= 245.0 && !self.input.text().is_empty() {
            let words = if working {
                "Searching…".into()
            } else if count == 0 {
                "No matches".into()
            } else {
                format!("{} of {count}", selected.map_or(1, |i| i + 1))
            };
            let style = Style::new(size::CAPTION, weight::REGULAR, t.muted);
            let w = ui.measure(&words, style) + 12.0;
            end -= w;
            ui.label_in(
                Rect::new(end, close.y, w, close.h),
                &words,
                style,
                Align::Center,
            );
        }
        let field = Rect::new(bar.x + 6.0, close.y, (end - bar.x - 10.0).max(1.0), close.h);
        let style = Style::new(size::BODY, weight::REGULAR, t.text);
        let text = ui.line(self.input.text(), style, None);
        let caret_x = text.layout.caret_x(self.input.cursor()) / ui.scale;
        let inner = Rect::new(field.x + 10.0, field.y, (field.w - 20.0).max(1.0), field.h);
        let origin = Point::new(
            inner.x - (caret_x - inner.w + 4.0).max(0.0),
            field.y + (field.h - text.h) / 2.0,
        );
        ui.panel(
            field,
            radius::CONTROL,
            t.control,
            if focused { t.accent } else { t.stroke },
        );
        ui.clip(inner, 0.0);
        if self.input.text().is_empty() {
            ui.label_in(inner, "Find text", style.color(t.faint), Align::Left);
        } else {
            if let Some(selection) = self.input.selection() {
                let left = text.layout.caret_x(selection.start) / ui.scale;
                let right = text.layout.caret_x(selection.end) / ui.scale;
                ui.fill(
                    Rect::new(origin.x + left, origin.y, (right - left).max(1.0), text.h),
                    t.selection,
                );
            }
            ui.draw(&text, origin);
        }
        if focused {
            widgets::caret(
                ui,
                (self.pane, "find"),
                Point::new(origin.x + caret_x, field.y + 6.0),
                16.0,
            );
        }
        ui.unclip();
        ui.hit_with(field, Action::Find(self.pane, Target::Field), Cursor::Text);
        self.field = Some((inner, text, origin, ui.scale));
    }

    pub fn caret(&self) -> Option<Rect> {
        let (inner, text, origin, scale) = self.field.as_ref()?;
        let caret = origin.x + text.layout.caret_x(self.input.cursor()) / scale;
        Some(Rect::new(
            caret.clamp(inner.x, inner.right()),
            inner.y,
            1.0,
            inner.h,
        ))
    }

    fn insert(&mut self, text: &str) {
        let available = MAX_QUERY.saturating_sub(
            self.input.text().chars().count()
                - self.input.selected().map_or(0, |s| s.chars().count()),
        );
        let text: String = text
            .chars()
            .map(|c| {
                if c.is_whitespace() && c.is_control() {
                    ' '
                } else {
                    c
                }
            })
            .filter(|c| !c.is_control())
            .take(available)
            .collect();
        if !text.is_empty() {
            self.input.insert(&text);
            self.changed();
        }
    }

    fn navigate(&mut self, direction: isize) {
        if self.focus {
            self.conversation.matches.navigate(direction);
        } else {
            self.terminal.matches.navigate(direction);
        }
    }
}

fn pattern(query: &str) -> String {
    format!("(?i:{})", regex::escape(query))
}

pub(super) fn literal(query: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .build()
}

fn available(g: &Gui) -> Option<(PaneId, bool)> {
    if g.app.overlay.is_open()
        || g.app.renaming.is_some()
        || g.app.prefix_armed
        || g.app.side_focus
        || g.media.expanded
        || g.media.focus
        || g.context_menu.is_some()
        || g.app.theme_editor.is_some()
    {
        return None;
    }
    let id = g.app.focused()?;
    if g.layout.pane(id).is_none_or(|pane| pane.folded)
        || g.app.flips.get(&id).is_some_and(|flip| flip.back)
    {
        return None;
    }
    let term = g.app.panes.get(&id)?.as_term_ref()?;
    (term.queued.is_none() && term.spawn_error().is_none()).then(|| (id, g.app.focus_view(id)))
}

fn active(g: &Gui) -> Option<PaneId> {
    let (id, focus) = available(g)?;
    g.panes
        .get(&id)?
        .find
        .as_ref()
        .filter(|find| find.focus == focus)
        .map(|_| id)
}

pub(super) fn reconcile(g: &mut Gui) {
    let active = active(g);
    for (id, pane) in &mut g.panes {
        if Some(*id) != active {
            pane.find = None;
        }
    }
}

pub(super) fn caret(g: &Gui) -> Option<Rect> {
    g.panes
        .get(&active(g)?)?
        .find
        .as_ref()
        .filter(|f| f.editing)?
        .caret()
}

pub(super) fn editing(g: &Gui) -> bool {
    active(g)
        .and_then(|id| g.panes.get(&id)?.find.as_ref())
        .is_some_and(|f| f.editing)
}

pub(super) fn blur(g: &mut Gui) {
    if let Some(id) = active(g) {
        let find = g.panes.get_mut(&id).unwrap().find.as_mut().unwrap();
        find.editing = false;
        find.input.clear_selection();
    }
}

pub(super) fn close(g: &mut Gui) {
    if let Some(id) = active(g) {
        g.panes.get_mut(&id).unwrap().find = None;
    }
}

pub(super) fn click(g: &mut Gui, id: PaneId, target: Target, point: Point) {
    if active(g) != Some(id) {
        return;
    }
    if matches!(target, Target::Close) {
        close(g);
        return;
    }
    let find = g.panes.get_mut(&id).unwrap().find.as_mut().unwrap();
    match target {
        Target::Previous => find.navigate(-1),
        Target::Next => find.navigate(1),
        Target::Field => {
            find.editing = true;
            if let Some((_, text, origin, scale)) = &find.field {
                let x = (point.x - origin.x) * scale;
                let byte = text
                    .layout
                    .glyphs
                    .iter()
                    .find(|glyph| x < glyph.x + glyph.w / 2.0)
                    .map_or(find.input.text().len(), |glyph| glyph.start);
                find.input.select(byte, byte);
            }
        }
        Target::Bar | Target::Close => {}
    }
}

pub(super) fn paste(g: &mut Gui, text: &str) -> bool {
    let Some(id) = active(g) else { return false };
    let find = g.panes.get_mut(&id).unwrap().find.as_mut().unwrap();
    if !find.editing {
        return false;
    }
    find.insert(text);
    true
}

pub(super) fn key(g: &mut Gui, mut key: KeyEvent) -> bool {
    if let KeyCode::Char(c) = key.code
        && key.modifiers.contains(Mods::CONTROL)
    {
        key.code = KeyCode::Char(c.to_ascii_lowercase());
    }
    if key.code == KeyCode::Char('f') && key.modifiers == Mods::CONTROL {
        return open(g);
    }
    let Some(id) = active(g) else { return false };
    let find = g.panes.get_mut(&id).unwrap().find.as_mut().unwrap();
    if !find.editing && !matches!(key.code, KeyCode::Esc | KeyCode::F(3)) {
        return false;
    }
    let shift = key.modifiers.contains(Mods::SHIFT);
    match key.code {
        KeyCode::Esc => close(g),
        KeyCode::Enter | KeyCode::F(3) => find.navigate(if shift { -1 } else { 1 }),
        KeyCode::Up | KeyCode::Down if key.modifiers.is_empty() => {
            find.navigate(if key.code == KeyCode::Up { -1 } else { 1 })
        }
        KeyCode::Char('a') if key.modifiers == Mods::CONTROL => find.input.select_all(),
        KeyCode::Char('c' | 'x') if key.modifiers == Mods::CONTROL => {
            if let Some(text) = find.input.selected() {
                super::window::set_clipboard(text);
            }
            if key.code == KeyCode::Char('x') && find.input.delete_selection() {
                find.changed();
            }
        }
        KeyCode::Char('v') if key.modifiers.contains(Mods::CONTROL) => {
            if let Some(text) = super::window::clipboard_text() {
                find.insert(&text);
            }
        }
        KeyCode::Insert if key.modifiers == Mods::SHIFT => {
            if let Some(text) = super::window::clipboard_text() {
                find.insert(&text);
            }
        }
        KeyCode::Char(c) if key.modifiers.difference(Mods::SHIFT).is_empty() => {
            let mut bytes = [0; 4];
            find.insert(c.encode_utf8(&mut bytes));
        }
        _ => {
            let old = find.input.text().to_owned();
            find.input.key(key, MAX_QUERY);
            if old != find.input.text() {
                find.changed();
            }
        }
    }
    true
}

pub(super) fn open(g: &mut Gui) -> bool {
    let Some((id, focus)) = available(g) else {
        return false;
    };
    let st = g.panes.entry(id).or_default();
    let find = st.find.get_or_insert_with(|| Find::new(id, focus));
    if find.focus != focus {
        *find = Find::new(id, focus);
    }
    find.editing = true;
    find.input.select_all();
    g.layout.scroll.reveal();
    g.app.touched();
    g.dirty = true;
    true
}

#[derive(Default)]
pub(super) struct Terminal {
    query: Option<String>,
    matches: Matches<Match>,
    job: Option<Job>,
    refresh: Option<Instant>,
    sample: Option<Sample>,
}

#[derive(Clone, Copy)]
struct Sample {
    revision: u64,
    history: usize,
    rows: usize,
    columns: usize,
    alternate: bool,
}

impl Sample {
    fn read(m: &Mirror, screen: &super::term::mirror::Screen) -> Self {
        let grid = screen.term.grid();
        Self {
            revision: m.content_seq(),
            history: grid.history_size(),
            rows: grid.screen_lines(),
            columns: grid.columns(),
            alternate: screen.term.mode().contains(TermMode::ALT_SCREEN),
        }
    }

    fn same_grid(self, other: Self) -> bool {
        (self.rows, self.columns, self.alternate) == (other.rows, other.columns, other.alternate)
    }
}

struct Job {
    results: mpsc::Receiver<(Sample, Vec<Match>)>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn scan<T>(terminal: &Term<T>, regex: &mut RegexSearch, canceled: &AtomicBool) -> Vec<Match> {
    let grid = terminal.grid();
    let last = grid.screen_lines() as i32 - 1;
    let column = Column(grid.columns() - 1);
    let mut matches = Vec::new();
    let mut row = -(grid.history_size() as i32);
    while row <= last && !canceled.load(Ordering::Relaxed) {
        let first = Cell::new(Line(row), Column(0));
        // End at a real line break so a literal can cross any soft wrap.
        let end =
            terminal.line_search_right(Cell::new(Line((row + SCAN_ROWS - 1).min(last)), column));
        matches.extend(RegexIter::new(
            first,
            end,
            Direction::Right,
            terminal,
            regex,
        ));
        row = end.line.0 + 1;
    }
    matches
}

fn spawn_search(
    mirror: Arc<dyn crate::panes::mirror::ScreenMirror>,
    pattern: String,
    waker: crate::pane::Waker,
) -> Job {
    let (tx, results) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let canceled = cancel.clone();
    std::thread::spawn(move || {
        let Some(mirror) = Mirror::of(mirror.as_ref()) else {
            return;
        };
        if canceled.load(Ordering::Relaxed) {
            return;
        }
        let (sample, grid) = {
            let mut screen = mirror.lock();
            mirror.flush_sync(&mut screen);
            (Sample::read(mirror, &screen), screen.term.grid().clone())
        };
        // Search a read-only copy. The PTY reader and viewport can keep using the live grid.
        let hits = if let Ok(mut regex) = RegexSearch::new(&pattern) {
            let mut terminal = Term::new(
                Config::default(),
                &Size {
                    rows: sample.rows,
                    cols: sample.columns,
                },
                VoidListener,
            );
            *terminal.grid_mut() = grid;
            scan(&terminal, &mut regex, &canceled)
        } else {
            vec![]
        };
        if !canceled.load(Ordering::Relaxed) {
            let _ = tx.send((sample, hits));
            waker.wake();
        }
    });
    Job { results, cancel }
}

impl Terminal {
    fn pending(&self) -> bool {
        self.query.is_some() && self.sample.is_none()
    }

    pub fn update(
        &mut self,
        mirror: &Arc<dyn crate::panes::mirror::ScreenMirror>,
        waker: &crate::pane::Waker,
        ui: &mut Ui,
        term: &mut crate::panes::term::Term,
        visible_rows: usize,
    ) -> Option<usize> {
        let query = self.query.as_ref()?;
        let model = Mirror::of(mirror.as_ref())?;
        let Some(screen) = model.try_lock() else {
            ui.wake_after(Duration::from_millis(16));
            return None;
        };
        let now = Sample::read(model, &screen);
        drop(screen);
        if self.sample.is_some_and(|sample| !sample.same_grid(now)) {
            self.sample = None;
            self.matches.hits.clear();
            self.matches.selected = None;
        }
        if let Some(job) = &self.job {
            match job.results.try_recv() {
                Ok((sample, hits)) => {
                    self.job = None;
                    if sample.same_grid(now) {
                        let previous = self
                            .matches
                            .selected
                            .and_then(|i| self.matches.hits.get(i))
                            .map(|hit| *hit.start());
                        self.matches.hits = hits;
                        if let Some(mut point) = previous {
                            point.line.0 -= sample
                                .history
                                .saturating_sub(self.sample.map_or(0, |s| s.history))
                                as i32;
                            self.matches.selected =
                                self.matches.hits.len().checked_sub(1).map(|last| {
                                    self.matches
                                        .hits
                                        .partition_point(|hit| *hit.start() < point)
                                        .min(last)
                                });
                        } else {
                            self.matches.select_last();
                        }
                        self.sample = Some(sample);
                        self.refresh = Some(ui.now + Duration::from_millis(180));
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.job = None,
                Err(mpsc::TryRecvError::Empty) => ui.wake_after(Duration::from_millis(16)),
            }
        }
        if self.job.is_none()
            && self
                .sample
                .is_none_or(|sample| sample.revision != now.revision)
        {
            if let Some(at) = self.refresh.filter(|at| *at > ui.now) {
                ui.wake_after(at - ui.now);
            } else {
                self.job = Some(spawn_search(mirror.clone(), query.clone(), waker.clone()));
                ui.wake_after(Duration::from_millis(16));
            }
        }
        self.matches.apply_navigation();
        let Some(hit) = self.matches.selected.and_then(|i| self.matches.hits.get(i)) else {
            return None;
        };
        let drift = now.history.saturating_sub(self.sample?.history) as i32;
        let line = hit.start().line.0 - drift;
        let center = visible_rows.saturating_sub(1) as i32 / 2;
        if std::mem::take(&mut self.matches.reveal) {
            term.set_scroll_offset((center - line).clamp(0, now.history as i32) as usize);
        }
        (term.scroll_offset() == 0)
            .then(|| (line - center).max(0) as usize)
            .map(|row| row.min(now.rows.saturating_sub(visible_rows)))
    }

    pub fn highlight(&self, ui: &mut Ui, grid: &Drawn, view_top: usize) {
        let Some(sample) = self.sample else { return };
        if grid.rows == 0 || grid.cols == 0 {
            return;
        }
        let drift = grid.history.saturating_sub(sample.history) as i32;
        let top = view_top as i32 - grid.display_offset as i32 + drift;
        let bottom = top + grid.rows as i32 - 1;
        let hits = &self.matches.hits;
        let first = hits.partition_point(|hit| hit.end().line.0 < top);
        for (index, hit) in hits
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, hit)| hit.start().line.0 <= bottom)
        {
            let ink = colors(ui, Some(index) == self.matches.selected);
            for line in hit.start().line.0.max(top)..=hit.end().line.0.min(bottom) {
                let start = if line == hit.start().line.0 {
                    hit.start().column.0
                } else {
                    0
                };
                let end = if line == hit.end().line.0 {
                    hit.end().column.0 + 1
                } else {
                    grid.cols
                };
                if start < end {
                    ui.top_fill(
                        Rect::new(
                            grid.origin.x + start as f32 * grid.cell_w,
                            grid.origin.y + (line - top) as f32 * grid.cell_h,
                            (end - start) as f32 * grid.cell_w,
                            grid.cell_h,
                        ),
                        2.0,
                        ink,
                    );
                }
            }
        }
    }
}

pub(super) fn colors(ui: &Ui, selected: bool) -> bro_gfx::Color {
    if selected {
        ui.t.accent.with_alpha(0.48)
    } else {
        ui.t.warn.with_alpha(0.24)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panes::mirror::ScreenMirror;

    #[test]
    fn terminal_find_reaches_old_scrollback_and_skips_soft_wraps() {
        let mirror = Mirror::new(Arc::new(parking_lot::Mutex::new(Default::default())));
        mirror.resize(4, 16);
        let text = format!(
            "xxxxxxxxxxxxxxx[needle]\r\n{}[Needle]\r\n",
            "intervening\r\n".repeat(9_990)
        );
        mirror.feed(text.as_bytes());
        let screen = mirror.lock();
        let mut matcher = RegexSearch::new(&pattern("[NEEDLE]")).unwrap();
        let hits = scan(&screen.term, &mut matcher, &AtomicBool::new(false));
        assert_eq!(hits.len(), 2, "search is literal across the whole grid");
        assert!(hits[0].start().line.0 < -9_900);
        assert_eq!(hits[0].start().column, Column(15));
        assert_eq!(hits[0].end().line.0, hits[0].start().line.0 + 1);
        assert!(hits[1].start().line.0 >= 0);
    }

    #[test]
    fn navigation_wraps_and_keeps_its_direction_while_waiting_for_results() {
        let mut matches = Matches::<usize>::default();
        matches.navigate(-1);
        matches.apply_navigation();
        matches.hits.extend([10, 11, 12]);
        matches.select_last();
        matches.apply_navigation();
        assert_eq!(matches.selected, Some(1));
        matches.navigate(2);
        matches.apply_navigation();
        assert_eq!(matches.selected, Some(0));
        assert!(matches.reveal);
    }
}
