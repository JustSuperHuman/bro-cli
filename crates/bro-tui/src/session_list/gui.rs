//! All sessions in the desktop app: a page over the body (beside the sidebar, as the new-session screen is). Its
//! heading and how many run; the filters (all, the ones that need you, the ones working) and the search; then the
//! sessions, one row each: its agent's mark, its name, its project and login, what its state is about, its state
//! and when it last did anything. A window wide enough shows the picked session in full beside the list: why it
//! waits or what it's working on, the prompt you sent, its folder and branch, and a button that opens it.
//!
//! A click picks a row; a click on the picked row (or a double click, or Enter) opens the session on its own.

use super::{Entry, Filter, Outcome, SessionList, State, ago, empty_words};
use crate::app::gui::actions::Action;
use crate::app::gui::kit::brand::{self, Mark};
use crate::app::gui::kit::{Cursor, Style, Ui, radius, size, weight, widgets};
use crate::launcher::gui as page;
use crate::layout::PaneId;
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
/// + the filter's place in [`Filter::EVERY`]
pub(crate) const FILTER: usize = 10;
/// + the row's place in the list
pub(crate) const ROW: usize = 1000;

const PAD: f32 = 24.0;
const HEAD_H: f32 = 36.0;
const ROW_H: f32 = 56.0;
const COLUMNS_H: f32 = 30.0;
/// The state column, and the one that says when it last did anything.
const STATE_W: f32 = 112.0;
const UPDATED_W: f32 = 72.0;
/// Below this the picked session isn't shown in full beside the list.
const PREVIEW_MIN: f32 = 860.0;

const I_ALERT: &str = "\u{F0026}";
const I_DONE: &str = "\u{F012C}";
const I_GRID: &str = "\u{F0570}";
const I_FOLDER: &str = "\u{F0256}";
const I_BRANCH: &str = "\u{F062C}";
const I_CLOCK: &str = "\u{F0954}";
const I_TEAM: &str = "\u{F0849}";
const I_TASKS: &str = "\u{F0E4E}";

/// Target `n` was clicked.
pub(crate) fn click(v: &mut SessionList, n: usize, _p: Point, _mods: KeyModifiers, count: u32) -> Outcome {
    match n {
        CLOSE => Outcome::Close,
        TILES => Outcome::Tiles,
        NEW => Outcome::New,
        OPEN => v.open(),
        n if (FILTER..FILTER + Filter::EVERY.len()).contains(&n) => {
            v.set_filter(Filter::EVERY[n - FILTER]);
            Outcome::None
        }
        n if n >= ROW => {
            let Some(pane) = v.view().get(n - ROW).map(|e| e.pane) else { return Outcome::None };
            // a double click opens whichever row it lands on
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

/// A session's mark: the one the app gave for it, else its agent's.
fn mark_of(marks: &[(PaneId, Mark)], e: &Entry, ui: &Ui) -> Mark {
    if let Some((_, m)) = marks.iter().find(|(id, _)| *id == e.pane) {
        return *m;
    }
    if e.orchestrator {
        return Mark::Glyph("\u{F04CE}", Some(ui.t.gold));
    }
    match e.harness {
        Some(h) => brand::harness(h),
        None => Mark::Glyph("\u{F018D}", None),
    }
}

fn project_color(ui: &Ui, e: &Entry) -> Color {
    if e.orchestrator { ui.t.gold } else { ui.t.project(&e.project_key, ui.theme) }
}

/// Draw the list over `area` (the body). `marks`: each session's mark, as its tab shows it.
pub(crate) fn draw(v: &mut SessionList, ui: &mut Ui, area: Rect, marks: &[(PaneId, Mark)], focused: bool) -> bool {
    let t = ui.t;
    ui.sheet(area, radius::OVERLAY, t.surface, t.hairline);
    ui.block(area);
    let pad = if area.w < 520.0 { 14.0 } else { PAD };
    let inner = area.inset(pad);
    if inner.w < 120.0 || inner.h < 140.0 {
        return true;
    }

    // the heading, how many run, and on the right every session tiled, a new one and close
    let head = Rect::new(inner.x, inner.y, inner.w, HEAD_H);
    let title = ui.line("All sessions", Style::new(20.0, weight::SEMIBOLD, t.text), None);
    ui.draw(&title, Point::new(head.x, head.y + (head.h - title.h) / 2.0));
    let running = format!("{} running", v.entries.len());
    let rb = ui.line(&running, Style::new(size::SMALL, weight::MEDIUM, t.muted), None);
    let close = Rect::new(head.right() - 32.0, head.y + 2.0, 32.0, 32.0);
    if widgets::icon_button(ui, close, page::I_CLOSE, t.muted, Action::Overlay(CLOSE)) {
        widgets::tooltip(ui, close, "Close · esc");
    }
    let mut right = close.x - 8.0;
    for (label, kind, target, tip) in [("New session", widgets::Kind::Secondary, NEW, "Start a session"), ("Tile all", widgets::Kind::Ghost, TILES, "Every session side by side · ctrl+t")] {
        let w = widgets::button_width(ui, label);
        if right - w < head.x + title.w + rb.w + 40.0 || (target == TILES && v.entries.len() < 2) {
            continue;
        }
        let b = Rect::new(right - w, head.y + 2.0, w, 32.0);
        if widgets::button(ui, b, label, kind, Action::Overlay(target)) {
            widgets::tooltip(ui, b, tip);
        }
        right = b.x - 8.0;
    }
    if head.x + title.w + 12.0 + rb.w < right {
        ui.draw(&rb, Point::new(head.x + title.w + 12.0, head.y + (head.h - rb.h) / 2.0 + 3.0));
    }

    // the filters with how many each holds, and the search
    let bar = Rect::new(inner.x, head.bottom() + 14.0, inner.w, page::FIELD_H);
    let labels: Vec<String> = Filter::EVERY.iter().map(|f| format!("{}  {}", f.label(), v.count(*f))).collect();
    let segs: Vec<page::Seg> = Filter::EVERY
        .iter()
        .zip(&labels)
        .map(|(f, label)| {
            let mut seg = page::Seg::new(label);
            if *f == Filter::NeedsYou && v.count(*f) > 0 {
                seg.ink = Some(t.warn);
            }
            seg
        })
        .collect();
    let chosen = Filter::EVERY.iter().position(|f| *f == v.filter);
    let seg_w = page::segmented(ui, Point::new(bar.x, bar.y), bar.h, &segs, chosen, size::SMALL, "sessions-filter", |i| Action::Overlay(FILTER + i));
    let field_w = (bar.w - seg_w - 16.0).min(300.0);
    if field_w >= 130.0 {
        page::input(ui, Rect::new(bar.right() - field_w, bar.y, field_w, bar.h), page::I_SEARCH, &v.query, "Search sessions", true, focused, false, Action::Overlay(FIELD));
    }

    // the keys along the bottom
    let footer = Rect::new(inner.x, inner.bottom() - page::FOOTER_H + 8.0, inner.w, page::FOOTER_H - 8.0);
    let first = page::hints(ui, footer, &[("⏎", "open"), ("↑↓", "move"), ("tab", "filter"), ("type", "search"), ("esc", "close")]);
    if first.w > 0.0 {
        ui.hit(first, Action::Overlay(OPEN));
    }

    // the sessions, and the picked one in full beside them
    let main = Rect::new(inner.x, bar.bottom() + 14.0, inner.w, (footer.y - 8.0 - bar.bottom() - 14.0).max(0.0));
    let view: Vec<Entry> = v.view().into_iter().cloned().collect();
    let picked = v.selected().cloned();
    let preview_w = if area.w >= PREVIEW_MIN && picked.is_some() { (main.w * 0.34).clamp(280.0, 400.0) } else { 0.0 };
    let list = Rect::new(main.x, main.y, main.w - if preview_w > 0.0 { preview_w + 16.0 } else { 0.0 }, main.h);
    ui.hit_with(list, Action::Overlay(AREA), Cursor::Default);
    v.set_rows((((list.h - COLUMNS_H) / ROW_H).floor() as usize).saturating_sub(1));
    if view.is_empty() {
        let msg = empty_words(v);
        ui.label(Point::new(list.x + 12.0, list.y + 14.0), msg, Style::new(size::BODY, weight::REGULAR, t.muted));
    } else {
        draw_rows(v, ui, list, &view, marks);
    }
    if let Some(e) = picked.filter(|_| preview_w > 0.0) {
        let mark = mark_of(marks, &e, ui);
        draw_preview(ui, Rect::new(list.right() + 16.0, main.y, preview_w, main.h), &e, mark);
    }
    true
}

/// The column names, then the rows: mark, name, where it runs and what it's about; its state; when it last did
/// anything.
fn draw_rows(v: &SessionList, ui: &mut Ui, list: Rect, view: &[Entry], marks: &[(PaneId, Mark)]) {
    let t = ui.t;
    let narrow = list.w < 460.0;
    let state_w = if narrow { 30.0 } else { STATE_W };
    let updated_w = if list.w < 340.0 { 0.0 } else { UPDATED_W };
    let right = list.right() - 12.0;
    let state_x = right - updated_w - state_w;
    // the column names
    let cs = Style::new(size::CAPTION, weight::SEMIBOLD, t.faint);
    let cy = list.y + (COLUMNS_H - 15.0) / 2.0 - 2.0;
    ui.label(Point::new(list.x + page::TEXT_X + 4.0, cy), "Session", cs);
    if !narrow {
        ui.label(Point::new(state_x, cy), "Status", cs);
    }
    if updated_w > 0.0 {
        ui.label_in(Rect::new(right - updated_w, cy, updated_w, 15.0), "Updated", cs, Align::Right);
    }
    ui.hline(list.x, list.y + COLUMNS_H - 4.0, list.w, t.hairline);

    let rows = Rect::new(list.x, list.y + COLUMNS_H, list.w, (list.h - COLUMNS_H).max(0.0));
    let content = view.len() as f32 * ROW_H;
    let sel = v.index();
    let off = page::scroll(ui, "sessions", sel.map(|i| (i as f32 * ROW_H, ROW_H)), content, rows.h);
    let first = (off / ROW_H).floor().max(0.0) as usize;
    let last = (((off + rows.h) / ROW_H).ceil() as usize + 1).min(view.len());
    ui.clip(rows, 0.0);
    for (k, e) in view.iter().enumerate().take(last).skip(first) {
        let rr = Rect::new(rows.x, rows.y + k as f32 * ROW_H - off, rows.w, ROW_H);
        let fill = Rect::new(rr.x, rr.y + 2.0, rr.w, rr.h - 4.0);
        let on = sel == Some(k);
        let hot = ui.hover_amount(("sessions-row", e.pane), fill);
        if on {
            ui.round(fill, radius::CONTROL + 2.0, t.selected);
        } else if hot > 0.0 {
            ui.round(fill, radius::CONTROL + 2.0, t.hover.fade(hot));
        }
        ui.hit(rr, Action::Overlay(ROW + k));
        let mid = rr.y + rr.h / 2.0;
        ui.mark(mark_of(marks, e, ui), Rect::new(rr.x + 14.0, rr.y, 20.0, rr.h), 18.0, None);

        // right to left: when it last did anything, then its state
        let color = state_color(ui, e.state);
        if updated_w > 0.0 {
            let st = Style::new(size::SMALL, weight::REGULAR, t.faint);
            ui.label_in(Rect::new(right - updated_w, rr.y, updated_w, rr.h), &ago(e.updated_secs), st, Align::Right);
        }
        state_mark(ui, Point::new(state_x + 8.0, mid), e.state);
        if !narrow {
            let st = Style::new(size::SMALL, if e.state == State::Idle { weight::MEDIUM } else { weight::SEMIBOLD }, color);
            ui.label_in(Rect::new(state_x + 24.0, rr.y, state_w - 28.0, rr.h), e.state.label(), st, Align::Left);
        }

        // its name; under it where it runs, who runs it and what its state is about
        let tx = rr.x + page::TEXT_X + 4.0;
        let room = (state_x - 14.0 - tx).max(20.0);
        let mut name = vec![(e.title.clone(), Style::new(size::BODY + 1.0, weight::SEMIBOLD, t.text))];
        if e.current {
            name.push(("   you were here".to_string(), Style::new(size::CAPTION, weight::MEDIUM, t.faint)));
        }
        let nb = ui.rich(&name, size::BODY + 1.0, Some(room), false, Some(1));
        let small = Style::new(size::SMALL, weight::REGULAR, t.muted);
        let mut under = vec![(e.project_name.clone(), small.weight(weight::SEMIBOLD).color(project_color(ui, e))), (format!("  ·  {}", e.who), small)];
        if let Some((_, text)) = &e.summary {
            let ink = if e.state == State::NeedsYou { t.text.mix(t.warn, 0.55) } else { t.muted.mix(t.faint, 0.4) };
            under.push((format!("  ·  {text}"), small.color(ink)));
        }
        let ub = ui.rich(&under, size::SMALL, Some(room), false, Some(1));
        let top = (mid - (nb.h + 3.0 + ub.h) / 2.0).round();
        ui.draw(&nb, Point::new(tx, top));
        ui.draw(&ub, Point::new(tx, top + nb.h + 3.0));
    }
    ui.unclip();
    let vis = 0.5 + 0.5 * ui.hover_amount("sessions-bar", rows);
    widgets::scrollbar(ui, rows, content, rows.h, off, vis);
}

/// The picked session in full: its name and where it runs, its state, what that's about, the prompt you sent, a
/// few facts, and the button that opens it.
fn draw_preview(ui: &mut Ui, r: Rect, e: &Entry, mark: Mark) {
    let t = ui.t;
    ui.panel(r, radius::OVERLAY, t.control, t.stroke);
    let pad = 16.0;
    let x = r.x + pad;
    let w = r.w - 2.0 * pad;
    // the button, at the bottom
    let button = Rect::new(x, r.bottom() - pad - 36.0, w, 36.0);
    page::main_button(ui, button, "Open session", t.accent, t.on_accent, true, "sessions-open", Action::Overlay(OPEN));
    ui.clip(Rect::new(r.x, r.y, r.w, (button.y - 8.0 - r.y).max(0.0)), 0.0);

    let mut y = r.y + pad;
    ui.mark(mark, Rect::new(x, y + 1.0, 22.0, 22.0), 20.0, None);
    let title = ui.para(&e.title, Style::new(size::HEADING, weight::SEMIBOLD, t.text), w - 32.0, Some(2));
    ui.draw(&title, Point::new(x + 32.0, y));
    y += title.h.max(22.0) + 4.0;
    let small = Style::new(size::SMALL, weight::REGULAR, t.muted);
    let meta = vec![(e.project_name.clone(), small.weight(weight::SEMIBOLD).color(project_color(ui, e))), (format!("  ·  {}", e.who), small)];
    let mb = ui.rich(&meta, size::SMALL, Some(w - 32.0), false, Some(1));
    ui.draw(&mb, Point::new(x + 32.0, y));
    y += mb.h + 14.0;

    // its state, and when it last did anything
    let color = state_color(ui, e.state);
    let label = format!("{}  ·  {}", e.state.label(), ago(e.updated_secs));
    let st = Style::new(size::SMALL, weight::SEMIBOLD, color);
    let lw = ui.measure(&label, st).min(w - 36.0);
    let pill = Rect::new(x, y, lw + 36.0, 26.0);
    ui.round(pill, 13.0, color.with_alpha(if t.light { 0.12 } else { 0.16 }));
    state_mark(ui, Point::new(pill.x + 14.0, pill.y + 13.0), e.state);
    ui.label_in(Rect::new(pill.x + 26.0, pill.y, lw + 2.0, pill.h), &label, st, Align::Left);
    y = pill.bottom() + 14.0;

    // what its state is about, then the prompt you sent (when that isn't it already)
    let mut quotes: Vec<(&str, &str, usize)> = vec![];
    if let Some((what, text)) = &e.summary {
        quotes.push((what, text, 7));
    }
    if let Some(p) = e.prompt.as_deref().filter(|_| !matches!(e.summary.as_ref().map(|s| s.0), Some("Working on" | "You asked"))) {
        quotes.push(("You asked", p, 4));
    }
    for (what, text, lines) in quotes {
        let body = ui.para(text, Style::new(size::BODY, weight::REGULAR, t.text.mix(t.muted, 0.15)), w - 24.0, Some(lines));
        let h = 12.0 + 15.0 + 6.0 + body.h + 12.0;
        let q = Rect::new(x, y, w, h);
        ui.panel(q, radius::CONTROL + 2.0, t.surface, t.hairline);
        ui.label(Point::new(q.x + 12.0, q.y + 12.0), what, Style::new(size::CAPTION, weight::SEMIBOLD, if what == "Waiting for you" { color } else { t.faint }));
        ui.draw(&body, Point::new(q.x + 12.0, q.y + 12.0 + 15.0 + 6.0));
        y = q.bottom() + 10.0;
    }
    y += 4.0;

    // a few facts
    let mut facts: Vec<(&str, String)> = vec![(I_FOLDER, e.cwd.clone())];
    if let Some(b) = &e.branch {
        facts.push((I_BRANCH, b.clone()));
    }
    facts.push((I_CLOCK, format!("open for {}", match crate::util::short_dur(e.open_secs) {
        now if now == "now" => "a moment".to_string(),
        other => other,
    })));
    if e.background != (0, 0) {
        facts.push((I_TASKS, crate::sidebar::background_words(e.background.0, e.background.1)));
    }
    if e.teammates > 0 {
        facts.push((I_TEAM, format!("leads a team of {}", e.teammates)));
    }
    for (icon, text) in facts {
        ui.icon(Rect::new(x, y, 16.0, 20.0), icon, size::BODY, t.faint);
        ui.label_in(Rect::new(x + 24.0, y, w - 24.0, 20.0), &text, small, Align::Left);
        y += 22.0;
    }
    ui.unclip();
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
        assert!([CLOSE, TILES, NEW, OPEN, FILTER, FILTER + 1, FILTER + 2].iter().all(|n| t.contains(n)), "{t:?}");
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
        assert_eq!(click(&mut v, NEW, p, KeyModifiers::NONE, 1), Outcome::New);
        assert_eq!(click(&mut v, CLOSE, p, KeyModifiers::NONE, 1), Outcome::Close);
        wheel(&mut v, None, true);
        assert_eq!(v.sel, Some(3), "the wheel moves the keys a row");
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
        v.paste("nothing like this");
        let (_, hits) = with_ui("paper", 1200.0, 700.0, |ui| {
            let r = ui.screen;
            assert!(draw(&mut v, ui, r, &[], false));
        });
        let t = targets(&hits);
        assert!(!t.iter().any(|n| *n >= ROW) && t.contains(&CLOSE), "{t:?}");
    }
}
