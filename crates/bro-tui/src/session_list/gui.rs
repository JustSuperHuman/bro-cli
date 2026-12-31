//! All sessions on desktop. Project tiles match the sidebar, agent marks match
//! the session tabs. A wide window also shows details for the selected row.

use super::{Entry, Filter, Outcome, SessionList, State, ago, empty_words, older_since, older_words};
use crate::app::gui::{Look, project_icon};
use crate::app::gui::actions::Action;
use crate::app::gui::asks;
use crate::app::gui::kit::brand::{self, Mark};
use crate::app::gui::kit::{Cursor, Style, Ui, radius, size, weight, widgets};
use crate::app::gui::kit::motion::Spring;
use crate::launcher::gui as page;
use crate::layout::PaneId;
use bro_core::config::{Recency, SessionsView};
use bro_gfx::text::Align;
use bro_gfx::{Color, Point, Rect};
use crossterm::event::KeyModifiers;

// click targets
pub(crate) const CLOSE: usize = 1;
pub(crate) const TILES: usize = 2;
pub(crate) const NEW: usize = 3;
pub(crate) const OPEN: usize = 4;
const FIELD: usize = 5;
const AREA: usize = 6;
const CLEAR: usize = 7;
const FULL_WIDTH: usize = 8;
/// the list, picked in the view switch while it shows already
const LIST: usize = 9;
/// + the filter's place in [`Filter::EVERY`]
pub(crate) const FILTER: usize = 10;
/// + the time's place in [`Recency::EVERY`]
pub(crate) const WITHIN: usize = 20;
/// + the row's place in the list
pub(crate) const ROW: usize = 1000;

const END_ROW: usize = usize::MAX / 2;
const PAD: f32 = 24.0;
const HEAD_H: f32 = 36.0;
const ROW_H: f32 = 66.0;
const COLUMNS_H: f32 = 36.0;
const STATE_W: f32 = 122.0;
const UPDATED_W: f32 = 72.0;
const PREVIEW_MIN: f32 = 968.0;
/// the ones the time filter leaves out, after the last row
const OLDER_H: f32 = 52.0;

const I_ALERT: &str = "\u{F0026}";
const I_DONE: &str = "\u{F012C}";
pub(crate) const I_GRID: &str = "\u{F0570}";
pub(crate) const I_LIST: &str = "\u{F0572}";
/// a list of rows, against [`I_LIST`]'s one column of sessions
const I_ROWS: &str = "\u{F0279}";
const I_FOLDER: &str = "\u{F0256}";
const I_BRANCH: &str = "\u{F062C}";
const I_CLOCK: &str = "\u{F0954}";
const I_TEAM: &str = "\u{F0849}";
const I_TASKS: &str = "\u{F0E4E}";

fn painted_row(v: &SessionList, k: usize) -> Option<PaneId> {
    let id = *v.painted.get(k)?;
    v.view().iter().any(|e| e.pane == id).then_some(id)
}

/// A second click at the same spot must never close the row that moved into it.
pub(crate) fn middle(v: &SessionList, n: usize, count: u32) -> Outcome {
    if n < ROW || count > 1 {
        return Outcome::None;
    }
    let k = n - if n >= END_ROW { END_ROW } else { ROW };
    painted_row(v, k).map_or(Outcome::None, Outcome::CloseSession)
}

pub(crate) fn click(v: &mut SessionList, n: usize, _p: Point, _mods: KeyModifiers, count: u32) -> Outcome {
    match n {
        CLOSE => Outcome::Close,
        TILES => Outcome::Tiles,
        FULL_WIDTH => Outcome::FullWidth,
        NEW => Outcome::New,
        OPEN => v.open(),
        CLEAR => {
            v.query.clear();
            v.settle();
            Outcome::None
        }
        n if (FILTER..FILTER + Filter::EVERY.len()).contains(&n) => {
            v.set_filter(Filter::EVERY[n - FILTER]);
            Outcome::None
        }
        n if (WITHIN..WITHIN + Recency::EVERY.len()).contains(&n) => Outcome::Within(Recency::EVERY[n - WITHIN]),
        n if n >= END_ROW => middle(v, n, count),
        n if n >= ROW => {
            let Some(pane) = painted_row(v, n - ROW) else { return Outcome::None };
            if count >= 2 {
                v.sel = Some(pane);
            }
            v.pick(pane)
        }
        _ => Outcome::None,
    }
}

/// The wheel moves the keys a row.
pub(crate) fn wheel(v: &mut SessionList, _n: Option<usize>, down: bool) {
    v.move_by(if down { 1 } else { -1 });
}

fn state_color(ui: &Ui, state: State) -> Color {
    let t = ui.t;
    match state {
        State::NeedsYou => t.warn,
        State::Working => t.accent,
        State::Done => t.good,
        State::Idle => t.muted,
    }
}

/// A state's mark, centred on `c`: each its own shape, so they read without colour too.
fn state_mark(ui: &mut Ui, c: Point, state: State) {
    let color = state_color(ui, state);
    let r = Rect::new(c.x - 8.0, c.y - 8.0, 16.0, 16.0);
    match state {
        State::NeedsYou => ui.icon(r, I_ALERT, 15.0, color),
        State::Working => ui.spinner(c, 5.0, 1.6, color),
        State::Done => ui.icon(r, I_DONE, 15.0, color),
        State::Idle => ui.ring(c, 4.5, 1.4, color.with_alpha(0.8)),
    }
}

type Marks = (PaneId, Mark, Look);

fn marks_for(marks: &[Marks], e: &Entry) -> (Mark, Look) {
    if let Some((_, agent, project)) = marks.iter().find(|(id, ..)| *id == e.pane) {
        return (*agent, *project);
    }
    (e.harness.map_or(Mark::Glyph("\u{F018D}", None), brand::harness), Look::Letter)
}

fn project_tile(ui: &mut Ui, r: Rect, e: &Entry, look: Look) {
    if e.project_key == crate::panes::term::ORCHESTRATOR_KEY {
        ui.round(r, r.w * 0.27, ui.t.gold.with_alpha(0.12));
        ui.icon(r, "\u{F04CE}", r.w * 0.65, ui.t.gold);
    } else {
        project_icon(ui, r, &e.project_name, ui.t.project(&e.project_key, ui.theme), look);
    }
}

/// A row of choices in `r`, the chosen one raised on a thumb that slides to it (the phone's time filter does the
/// same). `widths`: each choice's; they fill `r`.
fn choices(ui: &mut Ui, r: Rect, key: &'static str, picks: &[(&str, Option<&str>, f32)], chosen: usize, act: impl Fn(usize) -> Action) -> Option<(usize, Rect)> {
    let t = ui.t;
    widgets::control(ui, r, t.control);
    let mut x = r.x + 2.0;
    let cells: Vec<Rect> = picks.iter().map(|(.., w)| {
        let c = Rect::new(x, r.y + 2.0, *w, r.h - 4.0);
        x += w;
        c
    }).collect();
    if let Some(at) = cells.get(chosen) {
        let thumb = ui.glide(key, chosen, *at, Spring::GLIDE);
        ui.panel(thumb, radius::CONTROL - 1.0, if t.light { Color::WHITE } else { t.text.with_alpha(0.09) }, t.stroke);
    }
    let mut over = None;
    for (i, ((label, icon, _), c)) in picks.iter().zip(&cells).enumerate() {
        let on = i == chosen;
        let hot = ui.hover_amount((key, i), *c);
        if !on && hot > 0.0 {
            ui.round(*c, radius::CONTROL - 1.0, t.text.with_alpha(0.045 * hot));
        }
        let ink = if on { t.text } else { t.muted.mix(t.text, 0.45 * hot) };
        let style = Style::new(size::SMALL, if on { weight::SEMIBOLD } else { weight::MEDIUM }, ink);
        match icon {
            Some(icon) if label.is_empty() => ui.icon(*c, icon, size::BODY, ink),
            Some(icon) => {
                ui.icon(Rect::new(c.x + 10.0, c.y, 15.0, c.h), icon, size::BODY, ink);
                ui.label_in(Rect::new(c.x + 31.0, c.y, c.w - 33.0, c.h), label, style, Align::Left);
            }
            None => { ui.label_in(*c, label, style, Align::Center); }
        }
        ui.hit(*c, act(i));
        if hot > 0.5 { over = Some((i, *c)); }
    }
    over
}

/// How wide the time filter is by itself (it stretches when it has a line of its own).
pub(crate) const TIME_W: f32 = 6.0 * 40.0 + 4.0;

/// How far back All sessions looks: 4 hours to a week, or everything running.
pub(crate) fn time_filter(ui: &mut Ui, r: Rect, within: Recency, act: impl Fn(usize) -> Action) {
    let each = (r.w - 4.0) / Recency::EVERY.len() as f32;
    let picks = Recency::EVERY.map(|w| (w.label(), None, each));
    let chosen = Recency::EVERY.iter().position(|w| *w == within).unwrap_or(0);
    if let Some((i, c)) = choices(ui, r, "sessions-within", &picks, chosen, act) {
        let tip = match Recency::EVERY[i] {
            Recency::All => "Every running session".to_owned(),
            w => format!("Used in {}", w.window()),
        };
        widgets::tooltip_under(ui, c, &tip, 280.0);
    }
}

fn switch_picks(ui: &mut Ui, labels: bool) -> [(&'static str, Option<&'static str>, f32); 3] {
    [(SessionsView::List, I_ROWS), (SessionsView::Grid, I_GRID), (SessionsView::Full, I_LIST)].map(|(view, icon)| {
        let label = if labels { view.label() } else { "" };
        let w = if labels { ui.measure(label, Style::new(size::SMALL, weight::SEMIBOLD, ui.t.text)).ceil() + 42.0 } else { 34.0 };
        (label, Some(icon), w)
    })
}

/// How wide the view switch is, with its names or as icons alone.
pub(crate) fn switch_width(ui: &mut Ui, labels: bool) -> f32 {
    switch_picks(ui, labels).iter().map(|(.., w)| w).sum::<f32>() + 4.0
}

/// All sessions as a list, or the sessions themselves: side by side, or in one column.
pub(crate) fn view_switch(ui: &mut Ui, r: Rect, labels: bool, view: SessionsView, act: impl Fn(SessionsView) -> Action) {
    let picks = switch_picks(ui, labels);
    let chosen = SessionsView::EVERY.iter().position(|v| *v == view).unwrap_or(0);
    if let Some((i, c)) = choices(ui, r, "sessions-view", &picks, chosen, |i| act(SessionsView::EVERY[i])) {
        let tip = ["Search and details", "Sessions side by side · Ctrl+T in the list", "One open session, the rest as rows"][i];
        let tip = if labels { tip.to_owned() } else { format!("{} · {tip}", SessionsView::EVERY[i].label()) };
        widgets::tooltip_under(ui, c, &tip, 300.0);
    }
}

/// The title, how far back the list looks, and the ways to see the sessions. Returns its bottom: a page too narrow
/// for the time filter up here gives it a line of its own.
fn heading(v: &SessionList, ui: &mut Ui, head: Rect) -> f32 {
    let t = ui.t;
    let many = v.entries.len() > 1;
    let close = Rect::new(head.right() - 32.0, head.y + 2.0, 32.0, 32.0);
    if widgets::icon_button(ui, close, page::I_CLOSE, t.muted, Action::Overlay(CLOSE)) {
        widgets::tooltip(ui, close, "Back to workspace · Esc");
    }
    const NEW_LABEL: &str = "New session";
    let title = Style::new(20.0, weight::SEMIBOLD, t.text);
    let title_w = ui.measure("All sessions", title).ceil();
    let new_w = widgets::button_width(ui, NEW_LABEL);
    let (wide, tight) = (switch_width(ui, true), switch_width(ui, false));
    let room = close.x - 8.0 - head.x;
    // names go first, then New session's, then the time filter takes its own line
    let mut fits = None;
    for time in [true, false] {
        for (labels, new) in [(true, true), (false, true), (false, false)] {
            let need = title_w + 16.0
                + if time { TIME_W + 16.0 } else { 0.0 }
                + if many { (if labels { wide } else { tight }) + 8.0 } else { 0.0 }
                + if new { new_w } else { 32.0 };
            if need <= room && fits.is_none() {
                fits = Some((time, labels, new));
            }
        }
    }
    let (time, labels, new) = fits.unwrap_or((false, false, false));
    let w = if new { new_w } else { 32.0 };
    let b = Rect::new(close.x - 8.0 - w, head.y + 2.0, w, 32.0);
    if new {
        widgets::button(ui, b, NEW_LABEL, widgets::Kind::Secondary, Action::Overlay(NEW));
    } else if widgets::icon_button(ui, b, "\u{F0415}", t.text, Action::Overlay(NEW)) {
        widgets::tooltip(ui, b, NEW_LABEL);
    }
    let mut right = b.x - 8.0;
    if many {
        let w = if labels { wide } else { tight };
        let r = Rect::new(right - w, head.y + 2.0, w, 32.0);
        view_switch(ui, r, labels, SessionsView::List, |view| Action::Overlay(match view {
            SessionsView::List => LIST,
            SessionsView::Grid => TILES,
            SessionsView::Full => FULL_WIDTH,
        }));
        right = r.x - 8.0;
    }
    ui.label_in(Rect { w: (right - head.x).max(1.0), ..head }, "All sessions", title, Align::Left);
    let act = |i| Action::Overlay(WITHIN + i);
    if time {
        time_filter(ui, Rect::new(head.x + title_w + 16.0, head.y + 2.0, TIME_W, 32.0), v.within, act);
        head.bottom()
    } else {
        let r = Rect::new(head.x, head.bottom() + 8.0, head.w, 32.0);
        time_filter(ui, r, v.within, act);
        r.bottom()
    }
}

/// Keep search available even when it needs a line of its own.
fn toolbar(v: &SessionList, ui: &mut Ui, bar: Rect, focused: bool) -> f32 {
    let t = ui.t;
    let style = Style::new(size::BODY, weight::SEMIBOLD, t.text);
    let small = Style::new(size::SMALL, weight::MEDIUM, t.muted);
    let tabs = Filter::EVERY.map(|f| {
        let count = v.count(f).to_string();
        let width = ui.measure(f.label(), style).ceil();
        let number = ui.measure(&count, small).ceil().max(9.0);
        (f, width, count, number)
    });
    let words = tabs.iter().map(|(_, w, ..)| w).sum::<f32>();
    let counts = tabs.iter().map(|(.., w)| w + 6.0).sum::<f32>();
    let full = words + counts + 4.0 * 24.0;
    let stacked = bar.w < full + 208.0;
    let field_w = if stacked { bar.w } else { (bar.w - full - 32.0).min(300.0) };
    let field = Rect::new(bar.right() - field_w, bar.y, field_w, page::FIELD_H);
    let clear = !v.query.is_empty();
    let input = Rect { w: field.w - if clear { 34.0 } else { 0.0 }, ..field };
    page::input(ui, input, page::I_SEARCH, &v.query, "Search sessions", true, focused, false, Action::Overlay(FIELD));
    if clear {
        let r = Rect::new(field.right() - 30.0, field.y + 1.0, 30.0, 30.0);
        if widgets::icon_button(ui, r, page::I_CLOSE, t.muted, Action::Overlay(CLEAR)) {
            widgets::tooltip(ui, r, "Clear search · Esc");
        }
    }
    let y = if stacked { field.bottom() + 4.0 } else { bar.y };
    let show_counts = bar.w >= words + counts + 4.0 * 12.0;
    let compact = bar.w < words + 4.0 * 10.0;
    let gap = ((bar.w - words - if show_counts { counts } else { 0.0 }) / 4.0).clamp(0.0, 24.0);
    let mut x = bar.x;
    let bottom = y + 42.0;
    ui.hline(bar.x, bottom, bar.w, t.hairline);
    for (i, (f, width, count, number)) in tabs.iter().enumerate() {
        let on = v.filter == *f;
        let w = if compact { bar.w / 5.0 } else if show_counts { width + number + 6.0 } else { *width };
        let r = Rect::new(x, y, w, 36.0);
        let hit = Rect::new(x - gap * 0.3, y, w + gap * 0.6, 42.0);
        let hot = ui.hover_amount(("session-filter", i), hit);
        let ink = if on { t.text } else { t.muted.mix(t.text, hot) };
        let counter = if *f == Filter::NeedsYou && count != "0" { t.warn } else { t.muted };
        if compact && i > 0 {
            let state = [State::NeedsYou, State::Working, State::Done, State::Idle][i - 1];
            state_mark(ui, r.center(), state);
        } else {
            ui.label_in(r, f.label(), style.color(ink), if compact { Align::Center } else { Align::Left });
            if show_counts {
                ui.label_in(r, count, small.color(counter), Align::Right);
            }
        }
        if on {
            ui.round(Rect::new(x, bottom - 2.0, w, 2.5), 1.25, t.accent);
        }
        if !show_counts && hot > 0.5 {
            widgets::tooltip(ui, r, &format!("{} · {count}", f.label()));
        }
        ui.hit(hit, Action::Overlay(FILTER + i));
        x += w + gap;
    }
    bottom
}

pub(crate) fn draw(v: &mut SessionList, ui: &mut Ui, area: Rect, marks: &[Marks], focused: bool) -> bool {
    let t = ui.t;
    ui.sheet(area, radius::OVERLAY, t.surface, t.hairline);
    ui.block(area);
    v.painted.clear();
    let pad = if area.w < 520.0 || area.h < 440.0 { 12.0 } else { PAD };
    let mut inner = area.inset(pad);
    if inner.w < 120.0 || inner.h < 140.0 {
        return true;
    }
    if inner.w > 1540.0 {
        inner.x += ((inner.w - 1540.0) / 2.0).round();
        inner.w = 1540.0;
    }
    let head = Rect { h: HEAD_H, ..inner };
    let below = heading(v, ui, head);
    let top = toolbar(v, ui, Rect { y: below + 12.0, ..inner }, focused);
    let footer_h = if inner.h >= 302.0 { page::FOOTER_H } else { 0.0 };
    let main = Rect::new(inner.x, top, inner.w, (inner.bottom() - footer_h - top).max(0.0));
    if footer_h > 0.0 {
        let footer = Rect::new(inner.x, main.bottom() + 8.0, inner.w, footer_h - 8.0);
        ui.hline(inner.x, main.bottom(), inner.w, t.hairline);
        let esc = if v.query.is_empty() { "back" } else { "clear search" };
        let first = page::hints(ui, footer, &[("⏎", "open"), ("↑↓", "move"), ("del", "close session"), ("tab", "status"), ("←→", "time"), ("esc", esc)]);
        if first.w > 0.0 {
            ui.hit(first, Action::Overlay(OPEN));
        }
    }
    let columns = if main.h >= 2.0 * ROW_H + COLUMNS_H { COLUMNS_H } else { 0.0 };
    v.set_rows(((main.h - columns) / ROW_H).floor() as usize);
    let view = v.view();
    let older = v.older();
    if view.is_empty() {
        if older > 0 {
            quiet(ui, main, &empty_words(v), older, v.within, Action::Overlay(WITHIN + Recency::EVERY.len() - 1));
        } else {
            let msg = Rect { h: main.h.min(150.0), ..main };
            ui.label_in(msg, &empty_words(v), Style::new(size::BODY, weight::MEDIUM, t.muted), Align::Center);
        }
        return true;
    }
    let sel = view.iter().position(|e| Some(e.pane) == v.sel);
    let mut list = main;
    if let Some(k) = sel.filter(|_| main.w >= PREVIEW_MIN && main.h >= 260.0) {
        let w = (main.w * 0.3).clamp(306.0, 410.0).round();
        let preview = Rect::new(main.right() - w, top, w, main.h);
        list.w -= w + 16.0;
        draw_preview(ui, preview, view[k], marks_for(marks, view[k]), k);
    }
    ui.hit_with(list, Action::Overlay(AREA), Cursor::Default);
    draw_rows(ui, list, columns, &view, sel, marks, (older, v.within));
    v.painted = view.iter().map(|e| e.pane).collect();
    true
}

/// Nothing in the time it looks back, and there are older ones: say so in the middle of `r`, with a way to them.
pub(crate) fn quiet(ui: &mut Ui, r: Rect, words: &str, older: usize, within: Recency, all: Action) {
    let t = ui.t;
    const SHOW_ALL: &str = "Show all sessions";
    let top = r.y + ((r.h - 100.0) / 2.0).clamp(0.0, 150.0);
    ui.label_in(Rect::new(r.x, top, r.w, 24.0), words, Style::new(size::TITLE, weight::SEMIBOLD, t.text), Align::Center);
    let hint = format!("{} {} {}", older_words(older), if older == 1 { "was" } else { "were" }, older_since(within));
    ui.label_in(Rect::new(r.x, top + 26.0, r.w, 20.0), &hint, Style::new(size::BODY, weight::REGULAR, t.muted), Align::Center);
    let w = widgets::button_width(ui, SHOW_ALL);
    widgets::button(ui, Rect::new(r.center().x - w / 2.0, top + 62.0, w, 32.0), SHOW_ALL, widgets::Kind::Secondary, all);
}

/// The title can already be the login and model. Avoid printing them twice.
fn agent_label(e: &Entry) -> &str {
    if e.who == e.title {
        return "";
    }
    e.who.strip_suffix(&e.title).and_then(|s| s.strip_suffix(" · ")).unwrap_or(&e.who)
}

/// Columns shared by the list heading, the results and collapsed workspace rows.
struct Columns {
    separate: bool,
    project_w: f32,
    state_w: f32,
    age_w: f32,
    right: f32,
    state_x: f32,
    left: f32,
    session_x: f32,
}

fn columns_for(list: Rect) -> Columns {
    let separate = list.w >= 620.0;
    let project_w = if separate { (list.w * 0.24).clamp(154.0, 220.0).round() } else { 0.0 };
    let state_w = if list.w >= 456.0 { STATE_W } else { 28.0 };
    let age_w = if list.w >= 352.0 { UPDATED_W } else { 0.0 };
    let right = list.right() - 50.0;
    let state_x = right - age_w - state_w;
    let left = list.x + 14.0;
    let session_x = left + project_w;
    Columns { separate, project_w, state_w, age_w, right, state_x, left, session_x }
}

pub(crate) fn row_contents(ui: &mut Ui, rr: Rect, e: &Entry, (agent, project): (Mark, Look)) {
    let t = ui.t;
    let Columns { separate, project_w, state_w, age_w, right, state_x, left, session_x } = columns_for(rr);
    let mid = rr.center().y;
    let small = Style::new(size::SMALL, weight::REGULAR, t.muted);
    let name = Style::new(size::TITLE, weight::SEMIBOLD, t.text);
    project_tile(ui, Rect::new(left, mid - 16.0, 32.0, 32.0), e, project);
    if separate {
        let x = left + 43.0;
        let w = project_w - 57.0;
        let y = if e.branch.is_some() { mid - 20.0 } else { mid - 10.0 };
        ui.label_in(Rect::new(x, y, w, 20.0), &e.project_name, Style::new(size::BODY, weight::MEDIUM, t.text), Align::Left);
        if let Some(branch) = &e.branch {
            ui.icon(Rect::new(x, mid + 1.0, 13.0, 18.0), I_BRANCH, 13.0, t.faint);
            ui.label_in(Rect::new(x + 17.0, mid + 1.0, w - 17.0, 18.0), branch, small, Align::Left);
        }
        ui.mark(agent, Rect::new(session_x, mid - 19.0, 16.0, 18.0), 16.0, None);
    }
    let x = session_x + if separate { 24.0 } else { 43.0 };
    let w = (state_x - 12.0 - x).max(1.0);
    let title = ui.label_in(Rect::new(x, mid - 21.0, w, 21.0), &e.title, name, Align::Left);
    if e.current && title.w + 66.0 <= w {
        ui.label_in(Rect::new(x + title.w + 10.0, mid - 20.0, 56.0, 20.0), "Current", small, Align::Left);
    }
    let detail = e.summary.as_ref().map(|(_, text)| text.as_str()).or(e.prompt.as_deref())
        .unwrap_or_else(|| agent_label(e));
    let detail = if detail.is_empty() { &e.cwd } else { detail };
    let line = Rect::new(x, mid + 1.0, w, 19.0);
    if separate {
        let ink = if e.state == State::NeedsYou { t.muted.mix(t.warn, 0.55) } else { t.muted };
        ui.label_in(line, detail, small.color(ink), Align::Left);
    } else {
        let text = format!("{}  ·  {detail}", e.project_name);
        ui.label_in(line, &text, small, Align::Left);
    }
    let status = Rect::new(state_x, mid - 12.0, state_w, 24.0);
    state_mark(ui, Point::new(state_x + 8.0, mid), e.state);
    if state_w == STATE_W {
        let st = small.weight(weight::SEMIBOLD).color(state_color(ui, e.state));
        let label = ui.label_in(Rect::new(state_x + 21.0, rr.y, state_w - 22.0, rr.h), e.state.label(), st, Align::Left);
        if let Some(timer) = &e.timer {
            let clock = asks::clock(ui, timer);
            let w = ui.measure(&clock.text, st);
            clock.digits(ui, ("list-clock", e.pane), state_x + 21.0 + label.w + 6.0 + w, mid, st.color(clock.ink));
        }
    } else if ui.hovered(status) {
        let left = e.timer.map(|timer| format!(" · {}", asks::clock(ui, &timer).text)).unwrap_or_default();
        widgets::tooltip(ui, status, &format!("{}{left}", e.state.label()));
    }
    if age_w > 0.0 {
        ui.label_in(Rect::new(right - age_w, rr.y, age_w, rr.h), &ago(e.updated_secs), small, Align::Right);
    }
}

fn draw_rows(ui: &mut Ui, list: Rect, columns: f32, view: &[&Entry], sel: Option<usize>, marks: &[Marks], (older, within): (usize, Recency)) {
    let t = ui.t;
    let Columns { separate, project_w, state_w, age_w, right, state_x, left, session_x } = columns_for(list);
    if columns > 0.0 {
        let cs = Style::new(size::SMALL, weight::MEDIUM, t.muted);
        let header = |x, w| Rect::new(x, list.y, w, columns);
        if separate {
            ui.label_in(header(left, project_w), "Project", cs, Align::Left);
        }
        ui.label_in(header(session_x, state_x - session_x), "Session", cs, Align::Left);
        if state_w == STATE_W {
            ui.label_in(header(state_x, state_w), "Status", cs, Align::Left);
        }
        if age_w > 0.0 {
            ui.label_in(header(right - age_w, age_w), "Updated", cs, Align::Right);
        }
        ui.hline(list.x, list.y + columns, list.w, t.hairline);
    }
    let rows = Rect::new(list.x, list.y + columns, list.w, list.h - columns);
    let content = view.len() as f32 * ROW_H + if older > 0 { OLDER_H } else { 0.0 };
    let off = page::scroll(ui, "sessions", sel.map(|i| (i as f32 * ROW_H, ROW_H)), content, rows.h);
    let first = (off / ROW_H).floor() as usize;
    let last = ((off + rows.h) / ROW_H).ceil() as usize;
    ui.clip(rows, 0.0);
    for (k, &e) in view.iter().enumerate().take(last).skip(first) {
        let rr = Rect::new(rows.x, rows.y + k as f32 * ROW_H - off, rows.w, ROW_H);
        let fill = Rect::new(rr.x, rr.y + 2.0, rr.w, rr.h - 4.0);
        let mid = rr.center().y;
        let on = sel == Some(k);
        let hot = ui.hover_amount(("sessions-row", e.pane), rr);
        if on {
            ui.round(fill, radius::CONTROL + 2.0, t.selected);
            ui.round(Rect::new(rr.x, mid - 15.0, 3.0, 30.0), 1.5, t.accent);
        } else if hot > 0.0 {
            ui.round(fill, radius::CONTROL + 2.0, t.hover.fade(hot));
        }
        ui.hit(rr, Action::Overlay(ROW + k));
        row_contents(ui, rr, e, marks_for(marks, e));
        let close = Rect::new(rr.right() - 38.0, mid - 15.0, 30.0, 30.0);
        let hover = ui.hover_amount(("sessions-close", e.pane), close);
        ui.round(close, radius::CONTROL, t.danger.with_alpha(0.12 * hover));
        ui.icon(close, page::I_CLOSE, size::SMALL + 2.0 * hover, t.faint.mix(t.muted, hot).mix(t.danger, hover));
        ui.hit(close, Action::Overlay(END_ROW + k));
        if hover > 0.5 {
            widgets::tooltip(ui, close, "Close session");
        }
    }
    if older > 0 {
        let r = Rect::new(rows.x, rows.y + view.len() as f32 * ROW_H - off, rows.w, OLDER_H);
        let line = Rect::new(r.x, r.y + 6.0, r.w, r.h - 12.0);
        let hot = ui.hover_amount("sessions-older", line);
        ui.round(line, radius::CONTROL + 2.0, t.hover.fade(hot));
        let st = Style::new(size::SMALL, weight::MEDIUM, t.muted);
        let action = ui.measure("Show all", st.weight(weight::SEMIBOLD)).ceil();
        let show = Rect::new(line.right() - 14.0 - action, line.y, action + 2.0, line.h);
        ui.label_in(show, "Show all", st.weight(weight::SEMIBOLD).color(t.text.mix(t.muted, 0.2 * (1.0 - hot))), Align::Left);
        ui.label_in(Rect::new(left, line.y, show.x - 12.0 - left, line.h), &format!("{} · {}", older_words(older), older_since(within)), st, Align::Left);
        ui.hit(line, Action::Overlay(WITHIN + Recency::EVERY.len() - 1));
    }
    ui.unclip();
    let vis = 0.5 + 0.5 * ui.hover_amount("sessions-bar", rows);
    widgets::scrollbar(ui, rows, content, rows.h, off, vis);
}

/// Details for the selected session. Put the actions near the information they
/// affect and reserve space for them even when the window is short.
fn draw_preview(ui: &mut Ui, r: Rect, e: &Entry, (agent, project): (Mark, Look), index: usize) {
    let t = ui.t;
    let small = Style::new(size::SMALL, weight::MEDIUM, t.muted);
    let body = Style::new(size::BODY, weight::REGULAR, t.text);
    let color = state_color(ui, e.state);
    let x = r.x + 22.0;
    let w = r.w - 26.0;
    let mut y = r.y + 21.0;
    let limit = r.bottom() - 56.0;
    ui.vline(r.x, r.y, r.h, t.hairline);
    ui.clip(Rect { h: limit - r.y, ..r }, 0.0);

    project_tile(ui, Rect::new(x, y, 38.0, 38.0), e, project);
    ui.label_in(Rect::new(x + 50.0, y - 2.0, w - 50.0, 21.0), &e.project_name, body.weight(weight::SEMIBOLD), Align::Left);
    state_mark(ui, Point::new(x + 57.0, y + 30.0), e.state);
    let state = format!("{}  ·  {}", e.state.label(), ago(e.updated_secs));
    ui.label_in(Rect::new(x + 69.0, y + 20.0, w - 69.0, 20.0), &state, small.color(color), Align::Left);
    y += 57.0;
    let title = ui.para(&e.title, Style::new(18.0, weight::SEMIBOLD, t.text), w, Some(2));
    ui.draw(&title, Point::new(x, y));
    y += title.h + 5.0;
    let who = agent_label(e);
    if !who.is_empty() {
        ui.mark(agent, Rect::new(x, y, 16.0, 20.0), 16.0, None);
        ui.label_in(Rect::new(x + 23.0, y, w - 23.0, 20.0), who, small, Align::Left);
        y += 20.0;
    }
    y += 18.0;
    let summary = e.summary.as_ref().map(|(label, text)| (*label, text.as_str()));
    let prompt = e.prompt.as_deref().filter(|p| Some(*p) != summary.map(|(_, text)| text));
    for (what, text) in [summary, prompt.map(|p| ("You asked", p))].into_iter().flatten() {
        let lines = ((limit - y - 28.0) / 19.0).floor() as usize;
        if lines == 0 {
            break;
        }
        let ink = if what == "Waiting for you" { color } else { t.muted };
        ui.label(Point::new(x, y), what, small.weight(weight::SEMIBOLD).color(ink));
        let quote = ui.para(text, body.color(t.text.mix(t.muted, 0.15)), w, Some(lines.min(6)));
        ui.draw(&quote, Point::new(x, y + 22.0));
        y += quote.h + 42.0;
    }

    let mut facts = vec![(I_FOLDER, e.cwd.clone())];
    if let Some(b) = &e.branch {
        facts.push((I_BRANCH, b.clone()));
    }
    let duration = crate::util::short_dur(e.open_secs);
    facts.push((I_CLOCK, if duration == "now" { "Just opened".into() } else { format!("Open for {duration}") }));
    if e.background != (0, 0) && !matches!(summary, Some(("Still running", _))) {
        facts.push((I_TASKS, crate::sidebar::background_words(e.background.0, e.background.1)));
    }
    if e.teammates > 0 {
        facts.push((I_TEAM, format!("Team of {}", e.teammates)));
    }
    if limit - y > 40.0 {
        ui.hline(x, y, w, t.hairline);
        y += 13.0;
    }
    for (icon, text) in facts {
        if y + 22.0 > limit {
            break;
        }
        let row = Rect::new(x + 24.0, y, w - 24.0, 22.0);
        ui.icon(Rect::new(x, y, 16.0, row.h), icon, size::TITLE, t.muted);
        if icon == I_TASKS && y + 40.0 <= limit {
            let tasks = ui.para(&text, small, row.w, Some(2));
            ui.draw(&tasks, Point::new(row.x, y + 3.0));
            y += tasks.h + 10.0;
        } else {
            ui.label_in(row, &text, small, Align::Left);
            if ui.hovered(row) && ui.measure(&text, small) > row.w {
                widgets::tooltip(ui, row, &text);
            }
            y += 25.0;
        }
    }
    ui.unclip();

    let by = (y + 16.0).min(limit + 8.0);
    let bw = ((w - 10.0) / 2.0).floor();
    let close = Rect::new(x, by, bw, 36.0);
    let open = Rect::new(x + bw + 10.0, by, bw, 36.0);
    widgets::button(ui, close, "Close session", widgets::Kind::Secondary, Action::Overlay(END_ROW + index));
    widgets::button(ui, open, "Open session", widgets::Kind::Primary, Action::Overlay(OPEN));
}

/// The way back to the list, before a session's tabs: an arrow that says where it goes.
pub(crate) fn back_button(ui: &mut Ui, r: Rect, action: Action) {
    let t = ui.t;
    let hot = ui.hover_amount("sessions-back", r);
    ui.round(r, radius::CONTROL + 2.0, t.text.with_alpha(0.05 + 0.06 * hot));
    ui.icon(Rect::new(r.x + 6.0, r.y, 18.0, r.h), "\u{F004D}", size::TITLE, t.muted.mix(t.text, hot));
    ui.icon(Rect::new(r.x + 26.0, r.y, 18.0, r.h), I_GRID, size::BODY, t.muted.mix(t.text, hot));
    ui.hit(r, action);
    if hot > 0.5 {
        widgets::tooltip_under(ui, r, "Back to all sessions", 280.0);
    }
}

/// How wide [`back_button`] is.
pub(crate) const BACK_W: f32 = 50.0;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_view::gui::tests::{targets, with_ui};
    use crate::session_list::tests::list;

    #[test]
    fn every_session_is_a_row_and_clicks_pick_then_open() {
        let mut v = list();
        let (_, hits) = with_ui("graphite", 1440.0, 900.0, |ui| {
            let r = ui.screen;
            assert!(draw(&mut v, ui, r, &[], true));
        });
        let t = targets(&hits);
        assert!((0..5).all(|k| t.contains(&(ROW + k))), "every session: {t:?}");
        assert!([CLOSE, TILES, FULL_WIDTH, NEW, OPEN, FILTER, FILTER + 1, FILTER + 2].iter().all(|n| t.contains(n)), "{t:?}");
        let p = Point::new(0.0, 0.0);
        // the keys were on the third row: a click on the first picks it, again opens it
        assert_eq!(click(&mut v, ROW, p, KeyModifiers::NONE, 1), Outcome::None);
        assert_eq!(v.sel, Some(1));
        assert_eq!(click(&mut v, ROW, p, KeyModifiers::NONE, 1), Outcome::Open(1));
        // a double click opens the row it lands on
        assert_eq!(click(&mut v, ROW + 3, p, KeyModifiers::NONE, 2), Outcome::Open(4));
        assert_eq!(click(&mut v, OPEN, p, KeyModifiers::NONE, 1), Outcome::Open(4), "the button opens the picked one");
        assert_eq!(click(&mut v, FILTER + 2, p, KeyModifiers::NONE, 1), Outcome::None);
        assert_eq!(v.filter, Filter::Working);
        assert_eq!(click(&mut v, ROW + 9, p, KeyModifiers::NONE, 1), Outcome::None, "no such row");
        assert_eq!(click(&mut v, TILES, p, KeyModifiers::NONE, 1), Outcome::Tiles);
        assert_eq!(click(&mut v, FULL_WIDTH, p, KeyModifiers::NONE, 1), Outcome::FullWidth);
        assert_eq!(click(&mut v, NEW, p, KeyModifiers::NONE, 1), Outcome::New);
        assert_eq!(click(&mut v, CLOSE, p, KeyModifiers::NONE, 1), Outcome::Close);
        wheel(&mut v, None, true);
        assert_eq!(v.sel, Some(3), "the wheel moves the keys a row");
    }

    #[test]
    fn close_targets_the_painted_pane_even_if_rows_move() {
        let mut v = list();
        let (_, hits) = with_ui("graphite", 1440.0, 900.0, |ui| {
            draw(&mut v, ui, ui.screen, &[], true);
        });
        let t = targets(&hits);
        assert!((0..5).all(|k| t.contains(&(END_ROW + k))));
        assert_eq!(t.iter().filter(|n| **n == END_ROW + 2).count(), 2, "row and preview");
        let close = |v: &mut SessionList, count| click(v, END_ROW, Point::new(0.0, 0.0), KeyModifiers::NONE, count);
        v.entries.swap(0, 1);
        assert_eq!(close(&mut v, 1), Outcome::CloseSession(1));
        assert_eq!(v.sel, Some(3), "closing another row leaves the selection alone");
        assert_eq!(close(&mut v, 2), Outcome::None);
        assert_eq!(middle(&v, ROW + 1, 1), Outcome::CloseSession(2));
        v.set_filter(Filter::Working);
        assert_eq!(close(&mut v, 1), Outcome::None, "ignore a stale target");
        assert_eq!(middle(&v, FILTER, 1), Outcome::None);
    }

    #[test]
    fn the_time_filter_and_the_view_switch_stay_clear_of_everything_at_any_width() {
        let mut v = list();
        v.entries[4].used_secs = 9 * 3600;
        v.set_within(Recency::H8);
        for w in [330.0, 420.0, 620.0, 760.0, 900.0, 1100.0, 1700.0] {
            let (_, hits) = with_ui("graphite", w, 700.0, |ui| {
                draw(&mut v, ui, ui.screen, &[], true);
            });
            let at = |n: usize| hits.iter().find(|h| matches!(h.action, Action::Overlay(m) if m == n)).map(|h| h.rect).unwrap_or_else(|| panic!("target {n} at {w}"));
            let mut top: Vec<Rect> = [CLOSE, NEW, LIST, TILES, FULL_WIDTH].into_iter().map(at).collect();
            top.extend((0..Recency::EVERY.len()).map(|i| at(WITHIN + i)));
            top.extend((0..Filter::EVERY.len()).map(|i| Rect { x: at(FILTER + i).x + 8.0, w: 4.0, ..at(FILTER + i) }));
            for (i, a) in top.iter().enumerate() {
                assert!(a.x >= 0.0 && a.right() <= w && a.w > 0.0, "{w}: {a:?}");
                assert!(top[i + 1..].iter().all(|b| !a.inset(0.5).intersects(&b.inset(0.5))), "{w}: {a:?} under another");
            }
            assert!(!targets(&hits).contains(&(ROW + 4)), "the older one isn't a row");
        }
        let p = Point::new(0.0, 0.0);
        assert_eq!(click(&mut v, WITHIN, p, KeyModifiers::NONE, 1), Outcome::Within(Recency::H4));
        assert_eq!(click(&mut v, WITHIN + 5, p, KeyModifiers::NONE, 1), Outcome::Within(Recency::All));
        assert_eq!(click(&mut v, LIST, p, KeyModifiers::NONE, 1), Outcome::None);
        // nothing used lately: the page still offers the older ones
        for e in &mut v.entries { e.used_secs = 9 * 3600; }
        v.set_within(Recency::H4);
        let (_, hits) = with_ui("paper", 900.0, 600.0, |ui| {
            draw(&mut v, ui, ui.screen, &[], true);
        });
        assert_eq!(hits.iter().filter(|h| matches!(h.action, Action::Overlay(n) if n == WITHIN + 5)).count(), 2, "All, and the button under the message");
    }

    #[test]
    fn a_narrow_page_and_an_empty_one_still_draw() {
        let mut v = list();
        let (_, hits) = with_ui("paper", 420.0, 360.0, |ui| {
            let r = ui.screen;
            assert!(draw(&mut v, ui, r, &[], true));
        });
        let t = targets(&hits);
        assert!(t.contains(&(ROW + 2)), "the picked row is in view, without the preview: {t:?}");
        assert!(t.contains(&TILES) && t.contains(&FULL_WIDTH));
        assert!(t.contains(&(END_ROW + 2)) && t.contains(&FIELD) && t.contains(&(FILTER + 4)));
        v.paste("nothing like this");
        let (_, hits) = with_ui("paper", 1200.0, 700.0, |ui| {
            let r = ui.screen;
            assert!(draw(&mut v, ui, r, &[], false));
        });
        let t = targets(&hits);
        assert!(!t.iter().any(|n| *n >= ROW) && t.contains(&CLOSE), "{t:?}");
        assert!(t.contains(&CLEAR));
        click(&mut v, CLEAR, Point::new(0.0, 0.0), KeyModifiers::NONE, 1);
        assert!(v.query.is_empty() && v.sel.is_some());
    }
}
