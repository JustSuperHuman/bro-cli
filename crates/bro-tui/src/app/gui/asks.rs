//! What needs you, wherever a session shows: one look for it (amber, never the red of an error), its question's
//! clock counting down, and a × that puts it away.

use super::actions::{Action, PaneAct};
use super::kit::motion::Spring;
use super::kit::{Style, Ui, radius, size, weight, widgets};
use crate::app::App;
use crate::layout::PaneId;
use bro_bridge::QuestionTimer;
use bro_gfx::text::Align;
use bro_gfx::{Color, Point, Rect};
use std::time::Duration;

/// The last seconds: the clock turns to the danger colour, as the mod's own does.
const ENDING_MS: i64 = 5_000;

/// What a clock says now. It also has the window drawn again as the second turns, while the clock runs.
pub struct Clock {
    pub text: String,
    /// how much is left, 0..1
    pub left: f32,
    pub paused: bool,
    pub ink: Color,
    secs: f64,
}

pub fn clock(ui: &mut Ui, timer: &QuestionTimer) -> Clock {
    let now = crate::util::now_ms();
    let ms = timer.left_ms(now);
    if !timer.paused() && ms > 0 {
        // just past the second, so the next one shows rather than this one again
        ui.wake_after(Duration::from_millis(((ms - 1) % 1000 + 5) as u64));
    }
    let t = ui.t;
    let ink = if timer.paused() { t.muted } else if ms <= ENDING_MS { t.danger } else { t.warn };
    Clock { text: timer.clock(now), left: timer.fraction(now), paused: timer.paused(), ink, secs: ms as f64 / 1000.0 }
}

impl Clock {
    /// Its digits, rolling, ending at `right` and centred on `mid`. Returns their width.
    pub fn digits(&self, ui: &mut Ui, key: impl std::hash::Hash, right: f32, mid: f32, st: Style) -> f32 {
        let h = ui.line("0", st, None).h;
        ui.rolling(key, right, mid - h / 2.0, &self.text, st, Some(self.secs))
    }
}

/// A ring of dots round `center`, lit for what's left of `clock`: they go out clockwise from the top.
pub fn ring(ui: &mut Ui, center: Point, r: f32, dots: usize, dot: f32, clock: &Clock) {
    let lit = clock.left * dots as f32;
    for i in 0..dots {
        // the last dot of the ring goes out first, fading over its share of the time
        let on = (lit - (dots - 1 - i) as f32).clamp(0.0, 1.0);
        let a = std::f32::consts::TAU * (i as f32 / dots as f32) - std::f32::consts::FRAC_PI_2;
        let p = Point::new(center.x + a.cos() * r, center.y + a.sin() * r);
        ui.circle(p, dot, clock.ink.with_alpha(0.2 + 0.8 * on));
    }
}

/// A session tab's mark: the alert, popping in as the ask arrives (`since` seconds ago), or its clock round it.
pub fn mark(ui: &mut Ui, at: Point, px: f32, timer: Option<&QuestionTimer>, since: Option<f32>) {
    let t = ui.t;
    let pop = match since {
        Some(s) if s <= 1.0 => {
            ui.anim.moving = true;
            Spring::POP.step(s).max(0.01)
        }
        _ => 1.0,
    };
    let r = Rect::new(at.x - 8.0, at.y - 8.0, 16.0, 16.0);
    match timer {
        Some(timer) => {
            let c = clock(ui, timer);
            ring(ui, at, px * 0.56, 12, 0.95, &c);
            ui.label_in(Rect::new(at.x - 5.0, r.y, 10.0, 16.0), if c.paused { "·" } else { "!" }, Style::new(px * 0.78 * pop, weight::BOLD, c.ink), Align::Center);
        }
        None => ui.icon(r, "\u{F0028}", px * pop, t.warn),
    }
}

/// The edge of a session's card while it needs you, so one tile among many stands out. It flares as the ask
/// arrives (`since` seconds ago) and settles, a little stronger on the card with the keyboard.
pub fn outline(ui: &mut Ui, card: Rect, corners: bro_gfx::Corners, since: Option<f32>, focused: bool) {
    let ink = ui.t.warn;
    let flare = match since {
        Some(s) if s < 2.4 => {
            ui.anim.moving = true;
            (-s * 1.4).exp()
        }
        _ => 0.0,
    };
    let w = 2.0 + 2.0 * flare;
    let a = if focused { 1.0 } else { 0.8 };
    let px = ui.px(card);
    ui.scene.quad(bro_gfx::Quad::new(px, Color::TRANSPARENT).corners(corners.scale(ui.scale)).border((w * ui.scale).round(), ink.with_alpha(a)));
}

/// A session's header while it needs you: a solid tag with what for (the first of `says` that fits), its clock, and
/// a × that puts it away. Its right edge at `right`, centred on `mid`, in at most `room`. Returns the width it took.
pub fn badge(app: &App, ui: &mut Ui, id: PaneId, says: &[&str], right: f32, mid: f32, room: f32) -> f32 {
    const H: f32 = 24.0;
    const CLOSE: f32 = 24.0;
    let t = ui.t;
    let fill = t.warn;
    let dark = Color::hex(0x14171c);
    let ink = if fill.contrast(dark) >= fill.contrast(Color::WHITE) { dark } else { Color::WHITE };
    let st = Style::new(size::SMALL, weight::SEMIBOLD, ink);
    let clock = app.question_timer(id).map(|timer| clock(ui, &timer));
    // the clock keeps its place as its digits narrow
    let cw = clock.as_ref().map_or(0.0, |c| ui.measure(if c.text.contains(':') { "0:00" } else { "00s" }, st) + 8.0);
    let bare = 8.0 + 16.0 + cw + CLOSE;
    let label = says.iter().map(|s| (*s, ui.measure(s, st))).find(|(_, w)| bare + 5.0 + w <= room);
    let w = bare + label.map_or(0.0, |(_, w)| 5.0 + w);
    let r = Rect::new(right - w, mid - H / 2.0, w, H);
    ui.round(r, radius::CONTROL, fill);
    let icon = Rect::new(r.x + 8.0, r.y, 16.0, H);
    ui.icon(icon, if clock.as_ref().is_some_and(|c| c.paused) { "\u{F03E4}" } else { "\u{F0028}" }, 14.0, ink);
    if let Some((what, w)) = label {
        ui.label_in(Rect::new(icon.right() + 5.0, r.y, w + 2.0, H), what, st, Align::Left);
    } else if ui.hovered(Rect { w: r.w - CLOSE, ..r }) {
        widgets::tooltip(ui, r, says.first().copied().unwrap_or_default());
    }
    if let Some(c) = &clock {
        c.digits(ui, ("ask-badge", id), r.right() - CLOSE, mid, st);
    }
    let close = Rect::new(r.right() - CLOSE, r.y, CLOSE, H);
    dismiss_button(app, ui, ("ask-close", id), close, ink, Action::Pane(id, PaneAct::Dismiss));
    w
}

/// The × that puts an ask away.
pub fn dismiss_button(app: &App, ui: &mut Ui, key: impl std::hash::Hash, r: Rect, ink: Color, act: Action) {
    let hot = ui.hover_amount(key, r);
    if hot > 0.0 {
        ui.round(r.inset(3.0), radius::CONTROL - 1.0, ink.with_alpha(0.14 * hot));
    }
    ui.icon(r, "\u{F0156}", size::BODY, ink.with_alpha(0.72 + 0.28 * hot));
    ui.hit(r, act);
    if hot > 0.5 {
        let key = app.keymap.primary(crate::keymap::Act::Dismiss);
        widgets::tooltip(ui, r, &if key.is_empty() { "Dismiss".to_string() } else { format!("Dismiss · {key}") });
    }
}
