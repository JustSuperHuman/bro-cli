//! Which computer the window is on: its name under the wordmark, where you switch, and what stands in a computer's
//! place while it's on its way or couldn't be reached. Once it answers, its sessions are drawn like any others (see
//! [`super::spaces`]).

use super::Gui;
use super::actions::Action;
use super::kit::{Style, Ui, radius, size, weight, widgets};
use super::overlays::computers::system_icon;
use crate::app::App;
use crate::keymap::Act;
use crate::services::visit::{At, Place};
use bro_gfx::text::Align;
use bro_gfx::{Point, Rect};
use crossterm::event::{KeyCode, KeyEvent};
use std::time::{Duration, Instant};

/// Reaching a computer that answers at once isn't announced.
const SAY_AFTER: Duration = Duration::from_millis(250);
/// The computer's name under the wordmark.
pub const SYSTEM_H: f32 = 28.0;
/// Waking a tunnel takes a while: this long in, say so.
const SLOW: Duration = Duration::from_secs(5);

const CHEVRON: &str = "\u{F0140}";
const ALERT: &str = "\u{F0026}";

/// What the wordmark and a computer's place offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    Switch,
    Retry,
}

pub fn run(app: &mut App, what: Do) {
    match what {
        Do::Switch => app.open_switcher(),
        Do::Retry => {
            let place = app.svc.home().state().visit.at.place().cloned();
            if let Some(place) = place {
                app.svc.go_to(place, false);
            }
        }
    }
}

/// While a computer is on its way, or didn't come: esc goes back to this one, enter tries again. True when the key
/// was for that.
pub fn key(g: &mut Gui, k: KeyEvent) -> bool {
    if g.app.overlay.is_open() {
        return false;
    }
    match (g.app.away_at(), k.code) {
        (Some(_), KeyCode::Esc) => g.app.svc.come_back(),
        (Some(At::Failed { .. }), KeyCode::Enter) => run(&mut g.app, Do::Retry),
        _ => return false,
    }
    true
}

/// Where another computer's sessions go, while there are none to show.
pub fn body(app: &App, ui: &mut Ui, body: Rect) {
    let Some(place) = app.far.as_ref().map(|f| f.place.clone()) else { return };
    match app.away_at() {
        Some(At::Opening { since, .. }) => connecting(ui, body, &place, since),
        Some(At::Failed { why, .. }) => failed(ui, body, &place, &why),
        _ => nothing_open(app, ui, body, &place),
    }
}

fn nothing_open(app: &App, ui: &mut Ui, body: Rect, place: &Place) {
    let t = ui.t;
    let line = Rect::new(body.x + 24.0, body.y + body.h * 0.40, body.w - 48.0, 24.0);
    ui.icon(Rect::new(line.x, line.y - 52.0, line.w, 36.0), system_icon(&place.system), 32.0, t.faint);
    ui.label_in(line, &format!("Nothing is running on {}", place.name), Style::new(size::HEADING, weight::SEMIBOLD, t.text), Align::Center);
    let label = "New session";
    let w = widgets::button_width(ui, label) + 24.0;
    let r = Rect::new((body.x + (body.w - w) / 2.0).round(), line.bottom() + 20.0, w, 36.0);
    widgets::button(ui, r, label, widgets::Kind::Primary, Action::Welcome(0));
    let k = app.keymap.primary(Act::NewSession);
    if !k.is_empty() {
        ui.label_in(Rect::new(line.x, r.bottom() + 8.0, line.w, 18.0), &k, Style::new(size::SMALL, weight::MEDIUM, t.faint), Align::Center);
    }
}

fn connecting(ui: &mut Ui, body: Rect, place: &Place, since: Instant) {
    let t = ui.t;
    let gone = since.elapsed();
    if gone < SAY_AFTER {
        return ui.wake_after(SAY_AFTER - gone);
    }
    let c = Point::new(body.center().x, body.y + body.h * 0.42);
    ui.spinner(Point::new(c.x, c.y - 34.0), 12.0, 2.5, t.accent);
    ui.label_in(Rect::new(body.x + 24.0, c.y, body.w - 48.0, 24.0), &format!("Connecting to {}", place.name), Style::new(size::HEADING, weight::SEMIBOLD, t.text), Align::Center);
    if gone >= SLOW {
        ui.label_in(Rect::new(body.x + 24.0, c.y + 28.0, body.w - 48.0, 20.0), "Waiting for Bro to answer there", Style::new(size::BODY, weight::REGULAR, t.muted), Align::Center);
    } else {
        ui.wake_after(SLOW - gone);
    }
}

fn failed(ui: &mut Ui, body: Rect, place: &Place, why: &str) {
    let t = ui.t;
    let w = (body.w - 48.0).min(460.0);
    let x = (body.x + (body.w - w) / 2.0).round();
    let mut y = body.y + body.h * 0.32;
    ui.icon(Rect::new(x, y, w, 36.0), ALERT, 32.0, t.danger);
    y += 50.0;
    ui.label_in(Rect::new(x, y, w, 24.0), &format!("Couldn’t open {}", place.name), Style::new(size::HEADING, weight::SEMIBOLD, t.text), Align::Center);
    y += 32.0;
    let b = ui.para(why, Style::new(size::BODY, weight::REGULAR, t.muted), w, Some(5));
    ui.draw(&b, Point::new(x + (w - b.w) / 2.0, y));
    y += b.h + 22.0;
    let (rw, sw) = (widgets::button_width(ui, "Try again").max(110.0), widgets::button_width(ui, "Switch computer"));
    let bx = x + (w - rw - sw - 8.0) / 2.0;
    widgets::button(ui, Rect::new(bx, y, rw, 32.0), "Try again", widgets::Kind::Primary, Action::Visit(Do::Retry));
    widgets::button(ui, Rect::new(bx + rw + 8.0, y, sw, 32.0), "Switch computer", widgets::Kind::Secondary, Action::Visit(Do::Switch));
}

/// Where the switcher drops down from: right under the computer's name.
pub fn drop_point(app: &App, window: Rect) -> Point {
    let under = super::sidebar::HEAD_BOTTOM + if app.has_computers() { SYSTEM_H - 5.0 } else { 0.0 };
    Point::new(window.x + 10.0, window.y + under + 4.0)
}

/// The computer this window is on, under the wordmark. Click it for the others.
pub fn system(app: &App, ui: &mut Ui, r: Rect) {
    let t = ui.t;
    let (name, system) = app.far.as_ref().map_or_else(|| app.here(), |f| (f.place.name.clone(), f.place.system.clone()));
    // the line to it dropped: said where its name is, for as long as it's so
    let down = app.away_down();
    let ink = if down { t.muted } else { t.text };
    let name = ui.line(&name, Style::new(size::BODY, weight::MEDIUM, ink), Some((r.w - 52.0).max(40.0)));
    let note = down.then(|| ui.line("reconnecting", Style::new(size::SMALL, weight::REGULAR, t.muted), None)).filter(|n| name.w + n.w + 60.0 <= r.w);
    let extra = note.as_ref().map_or(0.0, |n| n.w + 8.0);
    let chip = Rect::new(r.x, r.y, name.w + extra + 52.0, r.h);
    let hot = ui.hover_amount("side-system", chip);
    ui.round(chip, radius::CONTROL, t.text.with_alpha(0.07 * hot));
    if down {
        ui.spinner(Point::new(chip.x + 14.0, chip.y + chip.h / 2.0), 6.0, 1.8, t.muted);
    } else {
        ui.icon(Rect::new(chip.x + 6.0, chip.y, 16.0, chip.h), system_icon(&system), 14.0, t.muted);
    }
    ui.draw(&name, Point::new(chip.x + 27.0, chip.y + (chip.h - name.h) / 2.0));
    if let Some(n) = &note {
        ui.draw(n, Point::new(chip.x + 27.0 + name.w + 8.0, chip.y + (chip.h - n.h) / 2.0 + 1.0));
    }
    ui.icon(Rect::new(chip.right() - 22.0, chip.y, 16.0, chip.h), CHEVRON, size::TITLE, t.muted.mix(t.text, 0.6 * hot));
    ui.hit(chip, Action::Visit(Do::Switch));
    if hot > 0.5 && !app.overlay.is_open() {
        let key = app.keymap.primary(Act::SwitchComputer);
        widgets::tooltip_under(ui, chip, format!("Switch computer · {key}").trim_end_matches(" · "), 320.0);
    }
}

/// The wordmark in the sidebar's header, which opens the switcher; with a chevron when the computer isn't named under
/// it. Returns where it ends.
pub fn wordmark(app: &App, ui: &mut Ui, at: Point, chevron: bool) -> f32 {
    let t = ui.t;
    let mark = ui.line("bro", Style::new(17.0, weight::BOLD, t.text), None);
    let r = Rect::new(at.x - 6.0, at.y - 3.0, mark.w + if chevron { 34.0 } else { 16.0 }, 28.0);
    let hot = ui.hover_amount("side-computers", r);
    ui.round(r, radius::CONTROL, t.text.with_alpha(0.07 * hot));
    ui.draw(&mark, at);
    ui.circle(Point::new(at.x + mark.w + 4.0, at.y + 16.0), 2.2, t.accent);
    if chevron {
        ui.icon(Rect::new(r.right() - 20.0, r.y + 1.0, 16.0, r.h), CHEVRON, size::TITLE, t.faint.mix(t.text, 0.6 * hot));
    }
    ui.hit(r, Action::Visit(Do::Switch));
    if hot > 0.5 && !app.overlay.is_open() {
        let key = app.keymap.primary(Act::SwitchComputer);
        widgets::tooltip_under(ui, r, &format!("{}\nSwitch computer · {key}", crate::app::switcher::this_computer()), 320.0);
    }
    r.right()
}
