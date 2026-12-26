//! A Bro-owned window using exactly the phone's paired browser protocol and viewer.

use super::super::browser_handoff::{HandoffAction, buttons, copy};
use super::actions::Action;

pub fn same_viewer(expected: &str, candidate: &str) -> bool {
    let (Ok(expected), Ok(candidate)) = (url::Url::parse(expected), url::Url::parse(candidate)) else { return false; };
    expected.origin() == candidate.origin() && expected.path() == candidate.path() && expected.fragment() == candidate.fragment()
}

#[cfg(test)]
mod tests {
    #[test]
    fn exact_handoff_links_remain_in_the_paired_native_viewer() {
        let base = "http://127.0.0.1:10001/browser?theme=dark#token=paired";
        assert!(super::same_viewer(base, "http://127.0.0.1:10001/browser?tabId=42&handoffId=one#token=paired"));
        for wrong in ["http://127.0.0.1:10002/browser#token=paired", "http://127.0.0.1:10001/other#token=paired", "http://127.0.0.1:10001/browser#token=wrong"] {
            assert!(!super::same_viewer(base, wrong));
        }
    }
}

const CARD_PAD: f32 = 14.0;
const CLOSE: f32 = 28.0;

fn dismiss_button(ui: &mut super::Ui, handoff: &bro_bridge::BrowserHandoff, right: f32, mid: f32) {
    use super::kit::widgets;
    let r = bro_gfx::Rect::new(right - CLOSE, mid - CLOSE / 2.0, CLOSE, CLOSE);
    let action = HandoffAction::Dismiss(handoff.tab_id, handoff.id.clone());
    if widgets::icon_button(ui, r, "\u{F0156}", ui.t.muted, Action::BrowserHandoff(action)) {
        widgets::tooltip(ui, r, "Dismiss this request");
    }
}

/// The handoff card focus mode pins over a session's reply box, sized for `w`.
pub fn focus_card_height(ui: &mut super::Ui, small: f32, body: f32, handoff: &bro_bridge::BrowserHandoff, w: f32) -> f32 {
    use super::kit::{Style, weight};
    let (_, line) = copy(handoff);
    let text = ui.para(&line, Style::new(body, weight::REGULAR, ui.t.muted), (w - 2.0 * CARD_PAD - 18.0).max(40.0), Some(3));
    CARD_PAD + (small * 1.5).round() + 6.0 + text.h + 12.0 + 32.0 + CARD_PAD
}

/// The handoff card in focus mode: what the agent asked for, and the way into the page or back out of it.
pub fn draw_focus_card(ui: &mut super::Ui, small: f32, body: f32, handoff: &bro_bridge::BrowserHandoff, r: bro_gfx::Rect) {
    use super::kit::{Style, radius, weight, widgets};
    use bro_gfx::{Point, Rect};
    let t = ui.t;
    let waiting = handoff.phase == "requested" && !handoff.returning;
    let tone = if waiting { t.warn } else { t.good };
    ui.panel(r, radius::OVERLAY, tone.with_alpha(if t.light { 0.04 } else { 0.06 }), t.hairline.mix(tone, 0.4));
    ui.block(r);
    let inner = r.inset(CARD_PAD);
    let (title, line) = copy(handoff);
    let head_h = (small * 1.5).round();
    ui.round(Rect::new(inner.x, inner.y + (head_h - 8.0) / 2.0, 8.0, 8.0), 4.0, tone);
    let head = ui.line(title, Style::new(small, weight::SEMIBOLD, t.text), Some((inner.w - 18.0 - CLOSE - 4.0).max(0.0)));
    ui.draw(&head, Point::new(inner.x + 18.0, inner.y + (head_h - head.h) / 2.0));
    let text = ui.para(&line, Style::new(body, weight::REGULAR, t.muted), (inner.w - 18.0).max(40.0), Some(3));
    ui.draw(&text, Point::new(inner.x + 18.0, inner.y + head_h + 6.0));
    let y = r.bottom() - CARD_PAD - 32.0;
    let mut bx = inner.x + 18.0;
    for ((label, action), kind) in buttons(handoff).into_iter().zip([widgets::Kind::Primary, widgets::Kind::Secondary]) {
        let width = widgets::button_width(ui, label).max(120.0).min(((inner.w - 26.0) / 2.0).max(0.0));
        let button = Rect::new(bx, y, width, 32.0);
        bx += width + 8.0;
        if button.w < 60.0 { continue; }
        if waiting {
            widgets::button(ui, button, label, kind, Action::BrowserHandoff(action));
        } else {
            widgets::control(ui, button, t.control);
            ui.label_in(button, label, Style::new(size_of(body), weight::MEDIUM, t.muted), bro_gfx::text::Align::Center);
        }
    }
    dismiss_button(ui, handoff, inner.right(), inner.y + head_h / 2.0);
}

fn size_of(body: f32) -> f32 { (body * 0.86).round().max(12.0) }

pub fn draw_handoffs(selected: usize, ui: &mut super::Ui, area: bro_gfx::Rect, pending: &[bro_bridge::BrowserHandoff]) {
    use super::kit::{Style, size, weight, widgets};
    use bro_gfx::{Point, Rect};
    let selected = selected % pending.len();
    let handoff = &pending[selected];
    let t = ui.t;
    let card = area.inset(8.0);
    ui.shadow(card, 8.0, 18.0, 4.0, t.shadow.fade(0.4));
    ui.panel(card, 8.0, t.raised, t.border);
    ui.block(card);
    let r = card.inset(14.0);
    let narrow = area.w < 760.0;
    let available = if narrow { r.w } else { r.w - 300.0 - CLOSE };
    let waiting = handoff.phase == "requested" && !handoff.returning;
    // a dot for the state: amber while the agent waits, green once you have the page
    ui.round(Rect::new(r.x, r.y + 7.0, 8.0, 8.0), 4.0, if waiting { t.warn } else { t.good });
    let (title, message) = copy(handoff);
    let badge = if pending.len() > 1 { 96.0 } else { 0.0 };
    let heading = if narrow { available - CLOSE - 4.0 } else { available };
    ui.label_in(Rect::new(r.x + 18.0, r.y, (heading - 18.0 - badge).max(0.0), 22.0), title, Style::new(size::BODY, weight::SEMIBOLD, t.text), bro_gfx::text::Align::Left);
    if pending.len() > 1 {
        let label = format!("{} of {} · Next", selected + 1, pending.len());
        widgets::button(ui, Rect::new(r.x + heading - 92.0, r.y - 2.0, 92.0, 26.0), &label, widgets::Kind::Ghost, Action::BrowserHandoff(HandoffAction::Next));
    }
    let text = ui.para(&message, Style::new(size::BODY, weight::REGULAR, t.muted), available - 18.0, Some(2));
    ui.draw(&text, Point::new(r.x + 18.0, r.y + 26.0));
    let x = if narrow { r.x } else { r.right() - 282.0 - CLOSE - 8.0 };
    let y = if narrow { r.bottom() - 34.0 } else { r.y + (r.h - 34.0) / 2.0 };
    let open_w = ((r.w - 10.0) / 2.0).clamp(0.0, 126.0);
    let layout = [(0.0, widgets::Kind::Primary, open_w), (open_w + 10.0, widgets::Kind::Secondary, 146.0)];
    for ((label, action), (offset, kind, width)) in buttons(handoff).into_iter().zip(layout) {
        let button = Rect::new(x + offset, y, f32::min(width, (r.right() - x - offset).max(0.0)), 34.0);
        if waiting {
            widgets::button(ui, button, label, kind, Action::BrowserHandoff(action));
        } else {
            widgets::control(ui, button, t.control);
            ui.label_in(button, label, Style::new(size::BODY, weight::MEDIUM, t.muted), bro_gfx::text::Align::Center);
        }
    }
    dismiss_button(ui, handoff, r.right(), r.y + 11.0);
}

/// The paired viewer, filling the main window below its title row (project tabs, window buttons).
#[cfg(any(windows, target_os = "macos"))]
pub struct Browser {
    web: wry::WebView,
    _context: wry::WebContext,
    url: String,
    bounds: (i32, i32, u32, u32),
}
#[cfg(any(windows, target_os = "macos"))]
impl Browser {
    /// `closed` is raised (and `wake` called) when the viewer's Back button asks to leave.
    pub fn new(window: &winit::window::Window, url: &str, closed: std::sync::Arc<std::sync::atomic::AtomicBool>, wake: impl Fn() + 'static) -> Result<Self, String> {
        let target = url::Url::parse(url).map_err(|e| e.to_string())?;
        let origin = target.origin().ascii_serialization();
        // Separate from untrusted MCP app cards; the viewer's pairing token stays here.
        let mut context = wry::WebContext::new(Some(bro_core::paths::bro_dir().join("webview-browser")));
        let bounds = Self::area(window);
        let web = wry::WebViewBuilder::new_with_web_context(&mut context)
            .with_url(url).with_devtools(false)
            .with_bounds(Self::rect(bounds))
            .with_navigation_handler(move |uri| url::Url::parse(&uri).is_ok_and(|u| u.origin().ascii_serialization() == origin && u.path() == "/browser"))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_ipc_handler(move |req| {
                if req.body() == "close" {
                    closed.store(true, std::sync::atomic::Ordering::SeqCst);
                    wake();
                }
            })
            .with_hotkeys_zoom(false)
            .build_as_child(window).map_err(|e| e.to_string())?;
        Ok(Self { web, _context: context, url: url.to_owned(), bounds })
    }
    /// Everything under the title row, physical px.
    fn area(window: &winit::window::Window) -> (i32, i32, u32, u32) {
        let size = window.inner_size();
        let top = ((super::layout::STRIP * window.scale_factor() as f32).round() as u32).min(size.height);
        (0, top as i32, size.width, size.height - top)
    }
    fn rect(b: (i32, i32, u32, u32)) -> wry::Rect {
        wry::Rect { position: wry::dpi::PhysicalPosition::new(b.0, b.1).into(), size: wry::dpi::PhysicalSize::new(b.2.max(1), b.3.max(1)).into() }
    }
    /// Follow the window's size.
    pub fn fit(&mut self, window: &winit::window::Window) {
        let bounds = Self::area(window);
        if bounds != self.bounds {
            self.bounds = bounds;
            let _ = self.web.set_bounds(Self::rect(bounds));
        }
    }
    pub fn open(&mut self, url: &str) {
        if self.url != url {
            let _ = self.web.load_url(url);
            self.url = url.to_owned();
        }
        let _ = self.web.focus();
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub struct Browser;
#[cfg(not(any(windows, target_os = "macos")))]
impl Browser {
    pub fn new(_: &winit::window::Window, _: &str, _: std::sync::Arc<std::sync::atomic::AtomicBool>, _: impl Fn() + 'static) -> Result<Self, String> { Err("Use the Browser page in your browser on this platform.".into()) }
    pub fn fit(&mut self, _: &winit::window::Window) {}
    pub fn open(&mut self, _: &str) {}
}
