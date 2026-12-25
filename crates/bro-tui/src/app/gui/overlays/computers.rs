//! The computer switcher in the desktop app: this computer, then every account's computers, each a click (or its
//! number) away, and at the end the way to add another account's.
//!
//! State and keys are `crate::switcher`'s; this draws it and takes the mouse. A click goes there at once: there is
//! nothing to confirm, and the way back is the same dialog.

use super::super::actions::Action;
use super::super::kit::{Style, Ui, radius, size, weight, widgets};
use super::palette::{CAP_H, appear, arrive, hints, just_opened};
use crate::app::{App, Overlay};
use crate::services::visit::{At, Place};
use crate::switcher::{Outcome, Row, numbered};
use bro_gfx::text::Align;
use bro_gfx::{Point, Rect};
use std::time::Duration;

const REFRESH: usize = 1;
const STOP_ADDING: usize = 2;
/// Targets: `ROW + i` is the switcher's row `i`, `SIGN_OUT + i` the button on the account heading at `i`.
const ROW: usize = 100;
const SIGN_OUT: usize = 10_000;

const WIDTH: f32 = 420.0;
const PAD: f32 = 20.0;
const HEAD_H: f32 = 32.0;
const ROW_H: f32 = 48.0;
const ACCOUNT_H: f32 = 36.0;
const FOOT_H: f32 = 40.0;
/// A list that comes straight back is never announced.
const SHOW_AFTER: Duration = Duration::from_millis(400);

pub(crate) const MONITOR: &str = "\u{F0379}";
const REFRESH_ICON: &str = "\u{F0450}";
const PLUS: &str = "\u{F0415}";
const CHECK: &str = "\u{F012C}";

/// The mark for a computer's system.
pub(crate) fn system_icon(system: &str) -> &'static str {
    match system {
        "Windows" => "\u{F05B3}",
        "macOS" => "\u{F0035}",
        "Linux" => "\u{F033D}",
        _ => MONITOR,
    }
}

fn height(ui: &mut Ui, row: &Row, w: f32) -> f32 {
    match row {
        Row::Account { .. } => ACCOUNT_H,
        Row::Note(text) => ui.para(text, note_style(ui), w - 56.0, Some(3)).h + 12.0,
        _ => ROW_H,
    }
}

fn note_style(ui: &Ui) -> Style {
    Style::new(size::SMALL, weight::REGULAR, ui.t.muted)
}

pub fn draw(app: &mut App, ui: &mut Ui, window: Rect, _time: f64) -> bool {
    app.svc.refresh_places(false);
    let rows = app.switcher_rows();
    let (at, loading) = {
        let st = app.svc.home().state();
        (st.visit.at.clone(), st.visit.loading.is_some_and(|since| since.elapsed() >= SHOW_AFTER) || !st.visit.checked)
    };
    let corner = crate::app::gui::visit::drop_point(app, window);
    let Overlay::Computers(s) = &mut app.overlay else { return false };
    // computers come and go while this is open
    ui.wake_after(Duration::from_secs(5));
    let t = ui.t;
    let opened = just_opened(ui);
    let k = appear(ui, "computers", opened);
    widgets::scrim(ui, window, k * 0.5, Action::CloseOverlay);
    let from = ui.group_start();
    let w = WIDTH.min(window.right() - corner.x - 16.0).max(280.0);
    let list_w = w - 2.0 * (PAD - 8.0);
    let heights: Vec<f32> = rows.iter().map(|r| height(ui, r, list_w)).collect();
    let content: f32 = heights.iter().sum();
    let fixed = 14.0 + HEAD_H + 8.0 + 10.0 + FOOT_H;
    let list_h = content.min((window.bottom() - corner.y - 16.0 - fixed).max(ROW_H * 2.0));
    let h = fixed + list_h;
    // it drops down from the computer's name, and its top stays put as rows arrive
    let r = Rect::new(corner.x.round(), corner.y.round(), w, h);
    widgets::card(ui, r, radius::OVERLAY);

    let head = Rect::new(r.x + PAD, r.y + 14.0, r.w - 2.0 * PAD, HEAD_H);
    ui.label_in(head, "Switch computer", Style::new(size::HEADING, weight::SEMIBOLD, t.text), Align::Left);
    let again = Rect::new(head.right() - 24.0, head.y + 2.0, 28.0, 28.0);
    if loading {
        ui.spinner(Point::new(again.x + 14.0, again.y + 14.0), 7.0, 2.0, t.accent);
    } else if widgets::icon_button(ui, again, REFRESH_ICON, t.muted, Action::Overlay(REFRESH)) {
        widgets::tooltip(ui, again, "Look again");
    }

    let list = Rect::new(r.x + PAD - 8.0, head.bottom() + 8.0, list_w, list_h);
    let sel = s.index(&rows);
    let most = (content - list_h).max(0.0);
    if !s.loose {
        let top: f32 = heights[..sel].iter().sum();
        // (an account's heading comes along with its first computer)
        let lead = if sel > 0 && matches!(rows[sel - 1], Row::Account { .. }) { ACCOUNT_H } else { 0.0 };
        s.scroll = s.scroll.min(top - lead).max(top + heights[sel] - list_h);
    }
    s.scroll = s.scroll.clamp(0.0, most);
    let shown = ui.ease("computers-scroll", s.scroll, if opened { 0.0001 } else { 120.0 });
    let digits: Vec<usize> = numbered(&rows).collect();
    // away from this computer, what waits here matters more than its system
    let waiting = if matches!(at, At::Here) { 0 } else { app.waiting_at_home };
    ui.clip(list, 0.0);
    let mut y = list.y - shown;
    for (i, row) in rows.iter().enumerate() {
        let rr = Rect::new(list.x, y, list.w, heights[i]);
        y += heights[i];
        if rr.bottom() < list.y || rr.y > list.bottom() {
            continue;
        }
        let digit = digits.iter().position(|d| *d == i).filter(|n| *n < 9).map(|n| n + 1);
        draw_row(ui, rr, i, row, i == sel, digit, &at, waiting);
    }
    ui.unclip();
    if most > 0.0 {
        widgets::scrollbar(ui, Rect::new(list.x, list.y, list.w + 8.0, list.h), content, list.h, shown, 0.6);
    }
    let foot = Point::new(r.x + PAD, r.bottom() - FOOT_H + (FOOT_H - CAP_H) / 2.0 - 2.0);
    hints(ui, Some(foot), &[("⏎", "open"), ("↑↓", "move"), ("1-9", "go straight there"), ("esc", "close")], r.w - 2.0 * PAD);
    arrive(ui, from, r, k);
    true
}

#[allow(clippy::too_many_arguments)]
fn draw_row(ui: &mut Ui, r: Rect, i: usize, row: &Row, on: bool, digit: Option<usize>, at: &At, waiting: usize) {
    let t = ui.t;
    match row {
        Row::Account { name, main, .. } => {
            let line = Rect::new(r.x + 12.0, r.y + 10.0, r.w - 24.0, 20.0);
            let hot = !main && ui.hovered(r);
            let bw = widgets::button_width(ui, "Sign out");
            widgets::section(ui, Rect { w: line.w - if hot { bw + 8.0 } else { 0.0 }, ..line }, name);
            if hot {
                widgets::button(ui, Rect::new(r.right() - bw, r.y + 6.0, bw, 26.0), "Sign out", widgets::Kind::Ghost, Action::Overlay(SIGN_OUT + i));
            }
        }
        Row::Note(text) => {
            let b = ui.para(text, note_style(ui), r.w - 56.0, Some(3));
            ui.draw(&b, Point::new(r.x + 44.0, r.y + 4.0));
        }
        Row::Here { name, system } => {
            widgets::row(ui, r, ("computer", i), on, Action::Overlay(ROW + i));
            let about = match waiting {
                0 if system.is_empty() => "This computer".to_string(),
                0 => format!("This computer · {system}"),
                1 => "This computer · 1 session needs you".to_string(),
                n => format!("This computer · {n} sessions need you"),
            };
            lines(ui, r, system_icon(system), name, &about, true, digit, matches!(at, At::Here));
        }
        Row::Computer(p) => {
            let open = p.blocked.is_none();
            if open {
                widgets::row(ui, r, ("computer", i), on, Action::Overlay(ROW + i));
            }
            let Place { name, system, blocked, .. } = p;
            let about = match blocked {
                Some(why) => sentence(why),
                None => format!("Ready · {system}"),
            };
            lines(ui, r, system_icon(system), name, &about, open, digit, at.place().is_some_and(|c| c.id == p.id && c.account == p.account));
        }
        Row::Add => {
            widgets::row(ui, r, ("computer", "add"), on, Action::Overlay(ROW + i));
            lines(ui, r, PLUS, "Add an account", "Sign in once and its computers stay in this list", true, None, false);
        }
        Row::Approve { code } => {
            widgets::row(ui, r, ("computer", "add"), on, Action::Overlay(ROW + i));
            ui.spinner(Point::new(r.x + 24.0, r.y + r.h / 2.0), 7.0, 2.0, t.accent);
            let bw = widgets::button_width(ui, "Cancel");
            let stop = Rect::new(r.right() - bw - 8.0, r.y + (r.h - 28.0) / 2.0, bw, 28.0);
            let x = r.x + 44.0;
            let room = stop.x - x - 8.0;
            ui.label_in(Rect::new(x, r.y + 6.0, room, 18.0), "Choose the account in your browser", Style::new(size::BODY, weight::SEMIBOLD, t.text), Align::Left);
            ui.label_in(Rect::new(x, r.y + 25.0, room, 16.0), &format!("Check that the code there is {code}"), Style::new(size::SMALL, weight::REGULAR, t.muted), Align::Left);
            widgets::button(ui, stop, "Cancel", widgets::Kind::Secondary, Action::Overlay(STOP_ADDING));
        }
    }
}

/// A row's icon, its two lines, and at its end a check where you are, or its number.
#[allow(clippy::too_many_arguments)]
fn lines(ui: &mut Ui, r: Rect, icon: &str, name: &str, about: &str, open: bool, digit: Option<usize>, current: bool) {
    let t = ui.t;
    let ink = if open { t.text } else { t.muted };
    ui.icon(Rect::new(r.x + 12.0, r.y + (r.h - 24.0) / 2.0, 24.0, 24.0), icon, 18.0, if open { t.muted } else { t.faint });
    let x = r.x + 44.0;
    let mut right = r.right() - 12.0;
    if let Some(n) = digit {
        let n = n.to_string();
        let kw = widgets::kbd_width(ui, &n);
        widgets::kbd(ui, Point::new(right - kw, r.y + (r.h - CAP_H) / 2.0), &n);
        right -= kw + 10.0;
    }
    if current {
        ui.icon(Rect::new(right - 16.0, r.y + (r.h - 16.0) / 2.0, 16.0, 16.0), CHECK, 16.0, t.accent);
        right -= 26.0;
    }
    let room = (right - x).max(1.0);
    ui.label_in(Rect::new(x, r.y + 6.0, room, 18.0), name, Style::new(size::BODY, weight::SEMIBOLD, ink), Align::Left);
    ui.label_in(Rect::new(x, r.y + 25.0, room, 16.0), about, Style::new(size::SMALL, weight::REGULAR, if open { t.muted } else { t.faint.mix(t.muted, 0.5) }), Align::Left);
}

fn sentence(s: &str) -> String {
    super::palette::sentence(s)
}

pub fn click(app: &mut App, n: usize) {
    let rows = app.switcher_rows();
    let Overlay::Computers(s) = &mut app.overlay else { return };
    let o = match n {
        REFRESH => Outcome::Refresh,
        STOP_ADDING => Outcome::StopAdding,
        n if n >= SIGN_OUT => match rows.get(n - SIGN_OUT) {
            Some(Row::Account { id, main: false, .. }) => Outcome::Remove(id.clone()),
            _ => Outcome::None,
        },
        n if n >= ROW => s.choose(&rows, n - ROW),
        _ => Outcome::None,
    };
    app.switcher_outcome(o);
}

pub fn wheel(app: &mut App, down: bool) {
    let Overlay::Computers(s) = &mut app.overlay else { return };
    s.loose = true;
    s.scroll = (s.scroll + if down { ROW_H } else { -ROW_H }).max(0.0);
}
