//! Session cards: dividers between groups, each card's header (logo, title,
//! login and model, badges, status, buttons), the terminal or view inside, and the special faces a card can
//! show (a queued resume, a failed start, a folded sliver, the back of a turned card).

use super::actions::{Action, PaneAct};
use super::kit::brand::{self, Mark};
use super::kit::motion::Spring;
use super::layout::{flow_begin, key_of};
use super::kit::{Cursor, Style, Ui, radius, size, weight, widgets};
use super::layout::{Layout, PaneBox};
use super::term::draw::{self as tdraw, Palette};
use super::term::mirror::Mirror;
use super::tui::{Grid, TuiCanvas};
use super::PaneState;
use crate::app::App;
use crate::pane::{Activity, Cx, Pane, PaneId};
use bro_core::Harness;
use bro_gfx::text::Align;
use bro_gfx::{Color, Point, Rect};
use std::collections::HashMap;
use std::time::Instant;

/// An agent's mark, or (None) the default shell's.
pub fn harness_mark(h: Option<Harness>) -> Mark {
    match h {
        Some(h) => brand::harness(h),
        None => brand::shell(&crate::util::default_shell(None).0),
    }
}

/// How a session is marked: the orchestrator's star, its agent's logo, or its shell's.
pub fn session_mark(app: &App, id: PaneId, t: &super::kit::Tokens) -> Mark {
    let Some(term) = app.panes.get(&id).and_then(|p| p.as_term_ref()) else { return Mark::Glyph("\u{F018D}", None) };
    if term.meta.orchestrator {
        return Mark::Glyph("\u{F04CE}", Some(t.gold));
    }
    match term.meta.harness {
        Some(h) => brand::harness(h),
        None => match term.launch_spawn() {
            Some(s) => brand::shell(&s.program),
            None => harness_mark(None),
        },
    }
}

/// The maker of the model a session runs, when it isn't its agent's own lab (Codex on Claude, Claude on Gemini):
/// tucked into the corner of [`session_mark`] (see [`crate::maker`]).
pub fn session_badge(app: &App, id: PaneId) -> Option<Mark> {
    let m = &app.panes.get(&id)?.as_term_ref()?.meta;
    if m.orchestrator {
        return None;
    }
    crate::maker::badge(m.harness, m.profile.as_deref(), m.model.as_deref()).map(brand::maker)
}

/// A card turning between its terminal and its conversation fades the new face in this long (seconds).
const FACE_FADE: f32 = 0.26;

/// Where views and card backs were painted this frame (for the mouse).
#[derive(Default)]
pub struct Painted {
    pub views: Vec<(PaneId, Grid)>,
    /// clickable rows on turned cards: (rect, pane, uri)
    pub card_links: Vec<(Rect, PaneId, String)>,
}

/// The icon shows the layout a click will open.
pub fn layout_toggle(app: &App, ui: &mut Ui, slot: Rect) {
    use crate::session_list::gui::{I_GRID, I_LIST};
    let (glyph, tip) = if app.full_width { (I_GRID, "Switch to grid") } else { (I_LIST, "Switch to full width") };
    let r = Rect::new(slot.center().x - 15.0, slot.center().y - 15.0, 30.0, 30.0);
    if widgets::icon_button(ui, r, glyph, ui.t.text, Action::SessionLayout { full_width: !app.full_width }) {
        widgets::tooltip(ui, r, tip);
    }
}

/// Over the live sessions of every project: how far back they go, how many that is, and the ways to see them.
fn live_bar(app: &App, ui: &mut Ui, r: Rect) {
    use crate::app::SideHit;
    use crate::session_list::gui::{TIME_W, switch_width, time_filter, view_switch};
    use bro_core::config::Recency;
    let t = ui.t;
    let row = Rect::new(r.x + 2.0, r.y + 3.0, (r.w - 8.0).max(0.0), (r.h - 5.0).max(0.0));
    let labels = row.w >= TIME_W + switch_width(ui, true) + 24.0;
    let w = switch_width(ui, labels);
    let switch = Rect::new((row.right() - w).max(row.x), row.y, w, row.h);
    view_switch(ui, switch, labels, app.sessions_view(), |view| Action::Side(SideHit::SessionsAs(view)));
    let time = Rect { w: TIME_W.min(switch.x - 8.0 - row.x), ..row };
    if time.w < 150.0 { return; }
    time_filter(ui, time, app.within(), |i| Action::Side(SideHit::Within(Recency::EVERY[i])));
    let mut x = time.right() + 14.0;
    let room = |x: f32| switch.x - 14.0 - x;
    let words = app.live_words(&app.sidebar_model_at(Some(ui.now)));
    let st = Style::new(size::SMALL, weight::MEDIUM, t.muted);
    let w = ui.measure(&words, st).ceil();
    if w <= room(x) {
        ui.label_in(Rect::new(x, row.y, w + 1.0, row.h), &words, st, Align::Left);
        x += w + 10.0;
    }
    if !app.minimized.is_empty() {
        let label = format!("{} minimized", app.minimized.len());
        let w = widgets::button_width(ui, &label);
        if w <= room(x) {
            let kind = if app.show_minimized { widgets::Kind::Secondary } else { widgets::Kind::Ghost };
            widgets::button(ui, Rect::new(x, row.y, w, row.h), &label, kind, Action::Side(SideHit::Minimized));
        }
    }
}

/// Without project tabs, the window's title row carries the session count and controls.
pub fn layout_bar(app: &App, ui: &mut Ui, r: Rect) {
    if app.live_all() {
        return live_bar(app, ui, r);
    }
    let t = ui.t;
    let (left, slot) = r.split_right(if app.stack.len() > 1 { super::layout::TOGGLE_W } else { 0.0 });
    if !slot.is_empty() { layout_toggle(app, ui, slot); }
    let left = Rect::new(left.x + 6.0, left.y + 2.0, (left.w - 12.0).max(0.0), (left.h - 4.0).max(0.0));
    if !app.minimized.is_empty() {
        let label = format!("{} minimized", app.minimized.len());
        let button = Rect { w: left.w.min(widgets::button_width(ui, &label)), ..left };
        let kind = if app.show_minimized { widgets::Kind::Secondary } else { widgets::Kind::Ghost };
        widgets::button(ui, button, &label, kind, Action::Side(crate::app::SideHit::Minimized));
    } else {
        let n = app.stack.len();
        let label = if n == 1 { "1 session".to_owned() } else { format!("{n} sessions") };
        ui.label_in(left, &label, Style::new(size::SMALL, weight::MEDIUM, t.muted), Align::Left);
    }
}

pub fn scrollbar(ui: &mut Ui, layout: &Layout) {
    let Some((track, top, h)) = layout.bar() else { return };
    let hit = Rect::new(track.x - 5.0, layout.body.y, 10.0, layout.body.h);
    let hot = ui.hover_amount("workspace-bar", hit);
    let w = 3.0 + 3.0 * hot;
    let thumb = Rect::new(track.center().x - w / 2.0, top, w, h);
    ui.round(thumb, w / 2.0, ui.t.text.with_alpha(0.32 + 0.26 * hot));
    ui.hit_with(hit, Action::SessionScroll, Cursor::Default);
}

fn summary(app: &App, ui: &mut Ui, id: PaneId, r: Rect, icons: &mut super::icons::Icons) {
    let t = ui.t;
    let hot = ui.hover_amount(("session-summary", id), r);
    ui.glass_panel(r, radius::OVERLAY, t.surface, t.hairline.mix(t.border, hot));
    ui.round(r, radius::OVERLAY, t.hover.fade(hot));
    ui.hit(r, Action::Pane(id, PaneAct::Header));
    let model = app.sidebar_model_at(Some(ui.now));
    if let Some(info) = model.live.iter().find(|l| l.pane == id)
        && let Some(entry) = app.session_entry(info, chrono::Utc::now().timestamp_millis())
    {
        let look = if info.orchestrator { super::Look::Letter } else { icons.look(&info.project_key, &info.project_root) };
        let mark = session_mark(app, id, t);
        crate::session_list::gui::row_contents(ui, r, &entry, (mark, look));
    } else if let Some(p) = app.panes.get(&id) {
        ui.label_in(r.inset(12.0), &p.title(), Style::new(size::BODY, weight::MEDIUM, t.text), Align::Left);
    }
    let arrow = Rect::new(r.right() - 38.0, r.center().y - 14.0, 28.0, 28.0);
    ui.icon(arrow, "\u{F0142}", 18.0, t.muted.mix(t.text, hot));
}

#[allow(clippy::too_many_arguments)]
pub fn draw_panes(app: &mut App, ui: &mut Ui, layout: &Layout, panes: &mut HashMap<PaneId, PaneState>, canvas: &mut TuiCanvas, focused_window: bool, media: &mut super::media::Media, apps: &mut super::apps::Apps, icons: &mut super::icons::Icons) -> Painted {
    let mut out = Painted::default();
    if layout.panes.is_empty() && app.live_all() {
        let (older, within) = (app.older_in(&app.sidebar_model_at(Some(ui.now))).len(), app.within());
        if older > 0 {
            let words = format!("No sessions used in {}", within.window());
            crate::session_list::gui::quiet(ui, layout.body, &words, older, within, Action::Side(crate::app::SideHit::Within(bro_core::config::Recency::All)));
        }
    }
    if layout.all_minimized {
        ui.label_in(layout.body, "All sessions minimized · show minimized in the sidebar", Style::new(size::BODY, weight::MEDIUM, ui.t.muted), Align::Center);
    }
    // Cards spring to their places when tiles come, go or change size (the layout's own
    // rects, which size every terminal, are already settled: a PTY is resized once, to where its card ends up).
    // A window resize or a drag of an edge snaps instead, staying 1:1 with the pointer.
    let direct = layout.full_width || layout.scroll.max > 0.0;
    let snap = flow_begin("cards", ui.now, key_of((layout.window.w.round() as i32, layout.window.h.round() as i32, super::layout::resizing(), direct))) || direct;
    let arrive = |r: Rect| super::layout::inset(r, 10.0);
    for r in &layout.dividers {
        let ink = ui.t.muted.with_alpha(0.46);
        if r.w == 0.0 {
            ui.vline(r.x, r.y, r.h, ink);
        } else {
            ui.hline(r.x, r.y, r.w, ink);
        }
    }
    let pal = Palette::from_tokens(ui.t, ui.theme);
    let now = Instant::now();
    app.flips.retain(|id, flip| app.panes.contains_key(id) && (flip.back || flip.turning(now)));
    // the card with the keyboard last, so its edge stays whole where tiles share a line
    let mut ring = None;
    let mut asking = vec![];
    for b in layout.panes.iter().filter(|b| !b.focused).chain(layout.panes.iter().filter(|b| b.focused)) {
        if !b.card.intersects(&layout.body) { continue; }
        if layout.full_width && b.folded {
            summary(app, ui, b.id, b.card, icons);
            continue;
        }
        let at = if direct { b.card } else { ui.flow_rect("cards", key_of(b.id), b.card, arrive(b.card), super::layout::FLOW, snap) };
        if b.focused {
            ring = Some((at, b));
        }
        draw_card(app, ui, layout, b, at, panes, canvas, &pal, focused_window, &mut out, media, apps);
        // among several, the one that needs you says so round its edge (alone, its header does)
        let asks = app.asks_aloud(b.id);
        let since = ui.since_on(("ask-edge", b.id), asks);
        if asks && layout.panes.len() > 1 {
            asking.push((at, b.joined.corners(radius::OVERLAY), since, b.focused));
        }
    }
    draw_focus_ring(app, ui, ring);
    for (at, corners, since, focused) in asking {
        super::asks::outline(ui, at, corners, since, focused);
    }
    // where tiles share a line there's no gutter: the line itself is grabbed to move the edge (the mouse finds the
    // tile edge under it, as in a gutter)
    for b in &layout.panes {
        for (r, vertical) in b.edge_strips() {
            ui.hit_with(r, Action::None, if vertical { Cursor::ResizeH } else { Cursor::ResizeV });
        }
    }
    out
}

thread_local! {
    /// The focus ring as last drawn, so it can fade out where it was when nothing has the keyboard.
    static LAST_RING: std::cell::Cell<Option<(Rect, Color, bro_gfx::Corners)>> = const { std::cell::Cell::new(None) };
}

/// The outline of the card with the keyboard, one shape that glides from card to card as focus moves (Rune's
/// matched element), riding along while its card springs to a new place, and fading when nothing has the keyboard
/// (a dialog is up, the sidebar has it).
fn draw_focus_ring(app: &App, ui: &mut Ui, ring: Option<(Rect, &PaneBox)>) {
    let t = ui.t;
    let want = if ring.is_some() { 1.0 } else { 0.0 };
    let a = ui.spring("card-ring-a", want, Spring::GLIDE, want).clamp(0.0, 1.0);
    let now = match ring {
        Some((at, b)) => {
            let term = app.panes.get(&b.id).and_then(|p| p.as_term_ref());
            let color = match term {
                Some(term) if term.meta.orchestrator => t.gold,
                Some(term) => t.project(&term.meta.project.key, ui.theme),
                None => t.accent,
            };
            let g = ui.glide("card-ring", b.id, at, super::layout::FLOW);
            let seen = (g, color, b.joined.corners(radius::OVERLAY));
            LAST_RING.with(|l| l.set(Some(seen)));
            Some(seen)
        }
        None if a > 0.01 => LAST_RING.with(|l| l.get()),
        None => None,
    };
    let Some((rect, color, corners)) = now else { return };
    let px = ui.px(rect);
    let w = ui.scale.round().max(1.0);
    // over the card's own faint edge: together they read as the accent at 70%
    ui.scene.quad(bro_gfx::Quad::new(px, Color::TRANSPARENT).corners(corners.scale(ui.scale)).border(w, color.with_alpha(0.58 * a)));
}

/// Draw one session, including its own project and controls.

#[allow(clippy::too_many_arguments)]
fn draw_card(app: &mut App, ui: &mut Ui, layout: &Layout, b: &PaneBox, at: Rect, panes: &mut HashMap<PaneId, PaneState>, canvas: &mut TuiCanvas, pal: &Palette, focused_window: bool, out: &mut Painted, media: &mut super::media::Media, apps: &mut super::apps::Apps) {
    let id = b.id;
    let Some(p) = app.panes.get(&id) else { return };
    let t = ui.t;
    let term = p.as_term_ref();
    let notice = app.session_notice(id);
    // it needs you until you answer or put it away, looked at or not; that it finished shows until you look
    let asks = app.asks_aloud(id);
    let notice_ink = if asks {
        Some((t.warn, if t.light { 0.16 } else { 0.14 }))
    } else {
        notice.filter(|n| n.unread && n.kind == bro_bridge::insights::NoticeKind::Finished).map(|_| (t.good, if t.light { 0.045 } else { 0.055 }))
    };
    let orchestrator = term.is_some_and(|t| t.meta.orchestrator);
    // the project's colour, as the terminal UI's session frame; the orchestrator stands out in gold
    let accent = match term {
        Some(_) if orchestrator => t.gold,
        Some(term) => t.project(&term.meta.project.key, ui.theme),
        None => t.accent,
    };
    let r = at;
    if r.w < 4.0 || r.h < 4.0 {
        return;
    }
    let hover = ui.hover_amount(("card", id), r);
    // flip: the card narrows to its edge and widens again showing the other face
    let flip = app.flips.get(&id).copied();
    let (back, cover) = flip.map(|f| f.face(Instant::now())).unwrap_or((false, 1.0));
    if flip.is_some_and(|f| f.turning(Instant::now())) {
        // a turn is a transition: every frame until it lands
        ui.anim.moving = true;
    }
    let shown = if cover < 0.999 {
        let w = (r.w * cover).max(2.0);
        Rect { x: r.x + (r.w - w) / 2.0, w, ..r }
    } else {
        r
    };
    // card: a surface on the content layer, its edge the accent when it has the keyboard; the orchestrator keeps a
    // gold edge when it doesn't
    // (the keyboard's outline is the focus ring, drawn over the cards: it glides from card to card)
    let border = match orchestrator {
        true => t.gold.with_alpha(0.32 + 0.18 * hover),
        false if term.is_some() => accent.with_alpha(0.3 + 0.2 * hover),
        false => t.hairline.mix(t.border, hover),
    };
    // square where it shares a line with the tile beside it (shared borders), rounded elsewhere
    let corners = b.joined.corners(radius::OVERLAY);
    {
        // the card is a surface of the window (as see-through as the rest of it over a material), its edge isn't
        let px = ui.px(shown);
        let w = ui.scale.round().max(1.0);
        ui.scene.glass_quad(bro_gfx::Quad::new(px, t.surface).corners(corners.scale(ui.scale)));
        ui.scene.quad(bro_gfx::Quad::new(px, bro_gfx::Color::TRANSPARENT).corners(corners.scale(ui.scale)).border(w, border));
    }
    ui.clip(shown, if b.joined.any() { 0.0 } else { radius::OVERLAY });
    // anywhere on the card is a click on it (focus, double-click zooms, alt+double-click turns it): the frame, a
    // view's margins, a folded sliver; what's inside takes its own clicks over this
    ui.hit_with(shown, Action::Pane(id, PaneAct::Header), Cursor::Default);
    // header
    let header = Rect { h: b.header.h, ..shown };
    let header_corners = bro_gfx::Corners { tl: corners.tl, tr: corners.tr, br: 0.0, bl: 0.0 };
    if t.palette.is_some() { ui.glass(header, header_corners, t.role("toolbar", t.surface)); }
    // unread status colours only the title bar; the session's content keeps its own colours
    if let Some((ink, share)) = notice_ink {
        let fill = t.surface.mix(ink, share);
        ui.glass(header, header_corners, fill);
    }
    // the focused card's title bar lifts and settles as focus comes and goes
    let lift = ui.spring(("card-focus", id), if b.focused { 1.0 } else { 0.0 }, Spring::GLIDE, if b.focused { 1.0 } else { 0.0 }).clamp(0.0, 1.0);
    if lift > 0.01 {
        ui.round_corners(header, header_corners, t.text.with_alpha((if t.light { 0.025 } else { 0.03 }) * lift));
    }
    ui.hline(shown.x, header.bottom(), shown.w, t.role("toolbarBorder", t.hairline));
    ui.hit_with(header, Action::Pane(id, PaneAct::Header), Cursor::Default);
    let show_location = layout.panes.len() == 1 && !back && !b.folded && app.focus_view(id);
    let location = draw_header(app, ui, b, header, accent, hover, panes.get(&id).map(|st| &st.focus), show_location);
    // content
    // (the terminal keeps the size the layout settled on and rides along with its card, cut by the card's edge)
    let (dx, dy) = (at.x - b.card.x, at.y - b.card.y);
    let content = if cover < 0.999 {
        Rect { x: shown.x + 1.0, y: b.content.y + dy, w: (shown.w - 2.0).max(0.0), h: b.content.h }
    } else {
        Rect { x: b.content.x + dx, y: b.content.y + dy, ..b.content }
    };
    if b.folded {
        // folded out of the way of a grown session: just its name, down the sliver when it's narrow (the program
        // keeps its size until it unfolds)
        ui.hit_with(content, Action::Pane(id, PaneAct::Header), Cursor::Default);
        draw_folded(app, ui, b, content);
        ui.unclip();
        return;
    }
    let waker = app_waker(app, id);
    let is_term = app.panes.get(&id).is_some_and(|p| p.as_term_ref().is_some());
    let bar = panes.get(&id).and_then(|st| st.find.as_ref()).filter(|_| !back && b.focused && !app.overlay.is_open())
        .map(|_| Rect { h: super::find::BAR_HEIGHT.min(content.h), ..content });
    if back {
        draw_back(app, ui, id, content, accent, canvas, out);
    } else if is_term {
        // "working" rain also falls inside a session while its agent is mid-turn, behind the text
        let (bd, inside) = super::backdrop::choice(app);
        let rain = match inside {
            super::backdrop::Inside::All => true,
            super::backdrop::Inside::Busy => app.panes.get(&id).is_some_and(|p| p.busy()),
            super::backdrop::Inside::No => false,
        };
        if rain && bd == crate::skin::Backdrop::Rain {
            super::backdrop::draw(ui, content, bd, ui.t.surface);
        }
        // turning between the terminal and the conversation (focus mode), the new face fades in
        let focus_face = app.focus_view(id);
        {
            let st = panes.entry(id).or_default();
            if st.face.is_some_and(|f| f != focus_face) {
                st.face_at = Some(ui.now);
            }
            st.face = Some(focus_face);
        }
        if focus_face {
            // focus mode: the conversation, the session running on under it at the card's size
            let started = Instant::now();
            if let Some(term) = app.panes.get_mut(&id).and_then(|p| p.as_term()) {
                keep_sized(waker, ui, term, content);
            }
            let st = panes.entry(id).or_default();
            st.drawn = Default::default();
            let chat = bar.map_or(content, |bar| Rect { y: bar.bottom(), h: (content.h - bar.h).max(0.0), ..content });
            let editing_find = bar.is_some() && st.find.as_ref().is_some_and(|f| f.editing);
            super::focus::draw(app, ui, id, chat, b.focused && focused_window && !editing_find, location, &mut st.focus, media, apps, st.find.as_mut().filter(|_| bar.is_some()));
            app.perf.pane_rendered(id, started.elapsed());
        } else {
            let tags = super::focus::terminal_quips_height(app, id);
            if let Some(term) = app.panes.get_mut(&id).and_then(|p| p.as_term()) {
                let started = Instant::now();
                draw_terminal(waker, ui, term, b, Rect { h: (content.h - tags).max(40.0), ..content }, panes, pal, focused_window, accent, bar);
                app.perf.pane_rendered(id, started.elapsed());
            }
            let state = panes.entry(id).or_default();
            let input = state.drawn.cursor.map(|(row, col)| Rect::new(state.drawn.origin.x + col as f32 * state.drawn.cell_w, state.drawn.origin.y + row as f32 * state.drawn.cell_h, state.drawn.cell_w, state.drawn.cell_h));
            super::focus::draw_terminal_quips(app, ui, id, content, b.focused && focused_window, input, &mut state.focus);
        }
    } else if super::views::draw_storyboard(app, ui, id, super::layout::inset(content, 6.0), b.focused && focused_window, media) || super::views::draw(app, ui, id, super::layout::inset(content, 6.0), b.focused) {
        // drawn natively by the view's own module
    } else {
        if let Some(p) = app.panes.get_mut(&id) {
            // views not drawn natively yet: the terminal UI's own drawing, straight onto the card (filling it again
            // would stack over a see-through window)
            let fill = None;
            let theme = app.theme.clone();
            let svc = crate::app::services_for(&app.svc, p.as_ref()).clone();
            let tx = app.tx.clone();
            let mut actions = vec![];
            let area = super::layout::inset(content, 6.0);
            let grid = canvas.paint(ui, area, fill, |f, a| {
                let mut cx = Cx { id, theme: &theme, svc: &svc, tx: &tx, actions: &mut actions, focused: b.focused };
                p.render(f, a, &mut cx);
            });
            ui.hit_with(Rect::new(grid.origin.x, grid.origin.y, grid.cols as f32 * grid.cell_w, grid.rows as f32 * grid.cell_h), Action::Pane(id, PaneAct::Body), Cursor::Default);
            out.views.push((id, grid));
            if !actions.is_empty() {
                app.apply(id, actions);
                let _ = app.tx.send(crate::pane::Event::Tick);
            }
        }
    }
    if let Some(bar) = bar && let Some(find) = panes.get_mut(&id).and_then(|st| st.find.as_mut()) {
        find.draw(ui, bar, focused_window);
    }
    // nearly edge-on while it turns: the face dims, as the terminal UI's squash does
    if cover < 0.6 {
        ui.top_fill(Rect { y: header.y, h: shown.h, ..shown }, 0.0, t.surface.with_alpha(0.45));
    }
    if let Some(st) = panes.get_mut(&id)
        && let Some(at) = st.face_at
    {
        let k = (ui.now.saturating_duration_since(at).as_secs_f32() / FACE_FADE).min(1.0);
        if k < 1.0 {
            ui.anim.moving = true;
            let r = ui.px(content);
            ui.scene.top_glass_quad(bro_gfx::Quad::new(r, t.surface.with_alpha((1.0 - k).powi(2))));
        } else {
            st.face_at = None;
        }
    }
    ui.unclip();
}

/// A folded sliver narrower than a working width: its name's letters down the middle (the terminal UI's vertical
/// title), as many as fit.
fn draw_folded(app: &App, ui: &mut Ui, b: &PaneBox, content: Rect) {
    let Some(p) = app.panes.get(&b.id) else { return };
    // the content's width in cells, as the terminal UI's inner rect (its frame takes one on each side)
    if b.cells.width.saturating_sub(2) >= crate::priority::USEFUL[0] || content.h < 24.0 {
        return;
    }
    let title = p.title();
    let name = title.split(" — ").next().unwrap_or_default().trim().to_string();
    let st = Style::new(size::SMALL, weight::SEMIBOLD, ui.t.muted);
    let line_h = 16.0;
    let room = ((content.h - 12.0) / line_h).floor().max(0.0) as usize;
    let mut y = content.y + 6.0;
    for c in name.chars().filter(|c| !c.is_whitespace()).take(room) {
        ui.label_in(Rect::new(content.x, y, content.w, line_h), &c.to_string(), st, Align::Center);
        y += line_h;
    }
}

fn app_waker(app: &App, id: PaneId) -> crate::pane::Waker {
    crate::pane::Waker::new(id, app.tx.clone())
}

/// The header: agent mark, title, who and where, then badges, status and buttons on the right.
/// `view`: the card's focus view, when it has one (its header then says what the agent is doing).
#[allow(clippy::too_many_arguments)]
fn draw_header(app: &mut App, ui: &mut Ui, b: &PaneBox, r: Rect, accent: Color, hover: f32, view: Option<&super::focus::View>, show_location: bool) -> Option<Rect> {
    let tokens = ui.t.toolbar();
    ui.with_tokens(&tokens, |ui| draw_header_inner(app, ui, b, r, accent, hover, view, show_location))
}

#[allow(clippy::too_many_arguments)]
fn draw_header_inner(app: &mut App, ui: &mut Ui, b: &PaneBox, r: Rect, accent: Color, hover: f32, view: Option<&super::focus::View>, show_location: bool) -> Option<Rect> {
    let id = b.id;
    let t = ui.t;
    let p = app.panes.get(&id)?;
    let mid = r.y + r.h / 2.0;
    let mut x = r.x + 12.0;
    // right side first: buttons, status, badges (they win the room)
    let mut right = r.right() - 8.0;
    let zoomed = if app.stacked() { app.stack_zoom } else { app.tabs.get(app.cur).is_some_and(|tab| tab.zoom) };
    let show_buttons = b.focused || hover > 0.05;
    if r.w > 160.0 && !zoomed {
        let br = Rect::new(right - 24.0, mid - 12.0, 24.0, 24.0);
        if show_buttons {
            // the × turns the danger colour under the pointer (it ends the session), on a neutral fill
            let hot = ui.hover_amount(("close", id), br);
            if hot > 0.0 {
                ui.round(br, radius::CONTROL, t.text.with_alpha(if ui.pressing && hot > 0.5 { 0.04 } else { 0.07 * hot }));
            }
            ui.icon(br, "\u{F0156}", size::TITLE, t.muted.mix(t.danger, hot));
            ui.hit(br, Action::Pane(id, PaneAct::Close));
            if hot > 0.5 {
                let key = app.keymap.primary(crate::keymap::Act::Close);
                widgets::tooltip(ui, br, &if key.is_empty() { "Close".to_string() } else { format!("Close · {key}") });
            }
        } else {
            ui.hit(br, Action::Pane(id, PaneAct::Close));
        }
        right = br.x - 2.0;
    }
    // focus mode: this session's terminal, or its conversation again
    if r.w > 200.0 && p.as_term_ref().is_some_and(crate::app::focus::focusable) {
        let br = Rect::new(right - 24.0, mid - 12.0, 24.0, 24.0);
        let conversation = app.focus_view(id);
        let glyph = if conversation { "\u{F018D}" } else { "\u{F0369}" };
        if show_buttons {
            widgets::icon_button(ui, br, glyph, t.muted, Action::Focus(id, super::focus::TERMINAL));
            if ui.hovered(br) {
                widgets::tooltip(ui, br, if conversation { "Show terminal" } else { "Show conversation" });
            }
        } else {
            ui.hit(br, Action::Focus(id, super::focus::TERMINAL));
        }
        right = br.x - 2.0;
    }
    if app.tile_all && p.is_terminal() {
        let br = Rect::new(right - 24.0, mid - 12.0, 24.0, 24.0);
        let minimized = app.minimized.contains(&id);
        let glyph = if minimized { "\u{F0415}" } else { "\u{F0374}" };
        if show_buttons {
            widgets::icon_button(ui, br, glyph, t.muted, Action::Pane(id, PaneAct::Minimize));
        } else {
            ui.hit(br, Action::Pane(id, PaneAct::Minimize));
        }
        right = br.x - 4.0;
    }
    let time = app.start.elapsed().as_secs_f64();
    if let Some(term) = p.as_term_ref() {
        let dictating = app.dictation.phase(id);
        if !app.focus_view(id) && (dictating.is_some() || (r.w > 260.0 && show_buttons && !app.dictation.active() && app.can_dictate(id))) {
            right = super::focus::dictation_controls(ui, id, right, mid, (right - r.x - 100.0).max(56.0), &app.dictation);
            if let Some(preview) = app.dictation.preview(id) {
                let room = (right - r.x - 180.0).min(280.0);
                if room >= 72.0 {
                    let preview = ui.line(&preview.replace(['\r', '\n'], " "), Style::new(size::SMALL, weight::MEDIUM, t.muted), Some(room));
                    ui.draw(&preview, Point::new(right - preview.w, mid - preview.h / 2.0));
                    right -= preview.w + 12.0;
                }
            }
        }
        // status: the indicator alone (spinner, alert); the header never says "done" (the sidebar and the tabs do).
        // In focus mode it says what the agent is doing in words, since the terminal that shows it is out of sight.
        if app.needs_you(id) {
            let what = super::focus::ask_label(term);
            let short = if term.limit_warning().is_some() { "Paused" } else { "Needs you" };
            right -= super::asks::badge(app, ui, id, &[&what, short], right, mid, (r.w * 0.46).max(72.0)) + 10.0;
        } else if app.session_notice(id).is_some_and(|n| n.unread && n.kind == bro_bridge::insights::NoticeKind::Finished) {
            let text = ui.line("Finished", Style::new(size::SMALL, weight::MEDIUM, t.good), Some((r.w * 0.32).max(60.0)));
            ui.draw(&text, Point::new(right - text.w, mid - text.h / 2.0));
            ui.icon(Rect::new(right - text.w - 22.0, mid - 8.0, 16.0, 16.0), "\u{F012C}", 14.0, t.good);
            right -= text.w + 34.0;
        } else if app.focus_view(id) {
            let room = (r.w * 0.36).clamp(120.0, 340.0);
            if let Some(w) = super::focus::header_status(app, ui, id, view, Point::new(right - 4.0, mid), room) {
                right -= w + 14.0;
            }
        } else if let Some(w) = status_pill(ui, Point::new(right, mid), p.activity().filter(|_| !app.put_away(id)), false, false) {
            right -= w + 6.0;
        }
        // (Git here is about this computer's folders)
        if show_buttons && right - r.x > 220.0 && !app.far_pane(id) {
            let badge = view.and_then(|v| v.git.as_ref());
            use super::actions::GitEntry;
            if right - r.x > 740.0 && badge.is_some_and(|g| !g.open && g.changed > 0) {
                let split = Rect::new(right - 100.0, mid - 12.0, 100.0, 24.0);
                let (commit, menu) = split.split_right(24.0);
                widgets::control(ui, split, t.control);
                for button in [commit, menu] {
                    if ui.hovered(button) { ui.round(button, 5.0, t.control_hover); }
                }
                ui.label_in(commit, "Commit", Style::new(size::SMALL, weight::SEMIBOLD, t.text), Align::Center);
                ui.vline(menu.x, menu.y + 4.0, 16.0, t.stroke);
                ui.icon(menu, "\u{F0140}", 14.0, t.muted);
                ui.hit(commit, Action::GitToggle(Some(id), GitEntry::Commit));
                ui.hit(menu, Action::GitToggle(Some(id), GitEntry::Actions));
                if ui.hovered(menu) { widgets::tooltip(ui, menu, "Git actions"); }
                right = split.x - 5.0;
            }
            let details = badge.map(|g| format!("{}   ↑ {}   ↓ {}", g.changed, g.ahead, g.behind));
            let text = details.as_deref().filter(|_| right - r.x > 520.0);
            let ink = if badge.is_some_and(|g| g.open) { t.accent } else { t.muted };
            let style = Style::new(size::SMALL, weight::MEDIUM, ink);
            let w = text.map_or(26.0, |s| ui.measure(s, style) + 34.0);
            let br = Rect::new(right - w, mid - 12.0, w, 24.0);
            if ui.hovered(br) {
                ui.round(br, 6.0, t.hover);
                let key = app.keymap.primary(crate::keymap::Act::Git);
                let what = badge.map_or_else(|| "Git".to_owned(), |g| format!("{} · {} changes · {} ahead · {} behind", g.branch,g.changed,g.ahead,g.behind));
                widgets::tooltip(ui, br, &format!("{what} · {key}"));
            }
            let (glyph, rest) = br.split_left(26.0);
            ui.icon(glyph, "\u{F062C}", 15.0, ink);
            if let Some(text) = text { ui.label_in(rest, text, style, Align::Left); }
            ui.hit(br, Action::GitToggle(Some(id), GitEntry::Panel));
            right = br.x - 6.0;
        }
        // badges: watchdog, auto-resume, remote size, scrollback
        let mut badges: Vec<(String, Color)> = vec![];
        if let Some(d) = app.svc.watchdog(&term.meta.sid) {
            let (done_n, total) = d.plan.progress();
            badges.push(match (&d.running, &d.finished, d.paused) {
                (Some(_), _, _) => ("watchdog reviewing".to_string(), t.accent),
                (None, Some(_), _) => ("watchdog done".to_string(), t.good),
                (None, None, true) => ("watchdog paused".to_string(), t.muted),
                (None, None, false) => (format!("watchdog {done_n}/{total}"), t.shine),
            });
        }
        if let Some(note) = term.resume_note() {
            badges.push((note, t.inline));
        }
        // the agent team it leads (prefix M shows the board)
        if let Some(team) = term.team().filter(|team| !team.is_empty()) {
            let n = team.teammates().count();
            badges.push(match team.working() {
                0 => (format!("team · {n} idle"), t.muted),
                w => (format!("team · {w} of {n} working"), t.accent),
            });
        }
        if term.remote_grown() {
            let (rows, cols) = term.pty_size();
            badges.push((format!("⇲ {cols}×{rows} remote"), t.muted));
        }
        // another bro window typed into it last: its size is that window's until you type here
        if term.watching() {
            badges.push(("⇄ watching · type to take over".to_string(), t.muted));
        }
        if term.scroll_offset() > 0 {
            badges.push((format!("↑{}", term.scroll_offset()), t.inline));
        }
        if let Some(sub) = subtitle(app, id, zoomed) {
            badges.push((sub, accent));
        }
        for (text, c) in badges {
            let st = Style::new(size::SMALL, weight::MEDIUM, c);
            let w = ui.measure(&text, st);
            if right - w < r.x + 180.0 {
                break;
            }
            ui.label(Point::new(right - w, mid - 8.0), &text, st);
            right -= w + 12.0;
        }
        let _ = time;
        // left: mark, title, who, where
        let mark = Rect::new(x, mid - 9.0, 18.0, 18.0);
        let m = session_mark(app, id, t);
        ui.mark_badged(m, session_badge(app, id), mark, 16.0, None);
        x = mark.right() + 8.0;
        let avail = (right - x - 8.0).max(0.0);
        let show_location = show_location && avail >= 226.0;
        let location_width = if show_location { (avail * 0.6).clamp(146.0, 420.0) } else { 0.0 };
        let title_width = if show_location { avail - location_width - 16.0 } else { avail };
        let (who, place) = who_line(term);
        let place = if show_location { String::new() } else { place };
        let (title, meta) = match term.display_title() {
            Some(t) => (t, [place, who].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")),
            None => (who, place),
        };
        // Keep the session's own title first.
        // the one with the keyboard reads strongest; the others muted and lighter
        let focused = b.focused;
        let mut spans = vec![(title, Style::new(size::BODY, if focused { weight::SEMIBOLD } else { weight::MEDIUM }, if focused { t.text } else { t.text.mix(t.muted, 0.35) }))];
        if !meta.is_empty() {
            spans.push((format!("   {meta}"), Style::new(size::SMALL, weight::MEDIUM, t.muted)));
        }
        let line = ui.rich(&spans, size::BODY, Some(title_width), false, Some(1));
        ui.draw(&line, Point::new(x, mid - line.h / 2.0));
        if show_location {
            let start = x + line.w.min(title_width) + 16.0;
            ui.vline(start - 8.0, mid - 7.0, 14.0, t.hairline);
            return Some(Rect::new(start, r.y, (right - 8.0 - start).min(420.0), r.h));
        }
    } else {
        // a view: its icon and title, and on the right what state its card is in (zoomed, grown)
        if let Some(sub) = subtitle(app, id, zoomed) {
            let st = Style::new(size::SMALL, weight::MEDIUM, accent);
            let w = ui.measure(&sub, st);
            if right - w >= r.x + 180.0 {
                ui.label(Point::new(right - w, mid - 8.0), &sub, st);
                right -= w + 12.0;
            }
        }
        let icon = view_icon(p.icon());
        ui.icon(Rect::new(x, mid - 9.0, 18.0, 18.0), icon, size::TITLE, if b.focused { t.text } else { t.muted });
        x += 26.0;
        let title = p.title();
        ui.label_in(Rect::new(x, r.y, (right - x - 8.0).max(0.0), r.h), &title, Style::new(size::BODY, if b.focused { weight::SEMIBOLD } else { weight::MEDIUM }, if b.focused { t.text } else { t.muted }), Align::Left);
    }
    None
}

/// Login and model, then the project and optional working folder.
fn who_line(term: &crate::panes::term::Term) -> (String, String) {
    let m = &term.meta;
    let who = match m.harness {
        Some(h) => m.label.strip_prefix(&format!("{} · ", h.label())).unwrap_or(&m.label).to_string(),
        None => m.label.clone(),
    };
    let mut place = if m.orchestrator && m.project.key == bro_core::orchestrator::GLOBAL_KEY {
        "Orchestrator".to_string()
    } else if m.orchestrator {
        format!("{} · orchestrator", m.project.name)
    } else {
        m.project.name.clone()
    };
    if m.cwd != m.project.root {
        let cwd = crate::util::short_path(&m.cwd, 32);
        place = if place.is_empty() { cwd } else { format!("{place} — {cwd}") };
    }
    (who, place)
}

fn subtitle(app: &App, id: PaneId, zoomed: bool) -> Option<String> {
    if app.flips.get(&id).is_some_and(|f| f.back) {
        Some("back · alt+double-click".into())
    } else if zoomed {
        Some(format!("zoomed · {}", app.keymap.primary(crate::keymap::Act::Zoom)))
    } else {
        (app.grown && app.priority == Some(id)).then(|| format!("grown · {} restores", app.keymap.primary(crate::keymap::Act::Shrink)))
    }
}

/// The status at `right_mid` (its right edge, vertical middle): the indicator, and its word when `label`.
/// Returns the width used (None when there's nothing to show: idle, untracked).
pub fn status_pill(ui: &mut Ui, right_mid: Point, activity: Option<Activity>, done: bool, label: bool) -> Option<f32> {
    let t = ui.t;
    let (word, c) = match activity? {
        Activity::Blocked => ("needs you", t.warn),
        Activity::Working => ("working", t.accent),
        Activity::Idle if done => ("done", t.good),
        Activity::Idle => return None,
    };
    let st = Style::new(size::SMALL, weight::MEDIUM, c);
    let text_w = if label { ui.measure(word, st) + 6.0 } else { 0.0 };
    let w = 16.0 + text_w;
    let at = Point::new(right_mid.x - w + 8.0, right_mid.y);
    status_dot(ui, at, activity, done);
    if label {
        ui.label(Point::new(at.x + 12.0, right_mid.y - 8.0), word, st);
    }
    let hit = Rect::new(right_mid.x - w, right_mid.y - 10.0, w, 20.0);
    if !label && ui.hovered(hit) {
        widgets::tooltip(ui, hit, word);
    }
    Some(w)
}

/// The activity indicator alone, centred on `at`: a spinner while working, an alert when it needs you, a check
/// when it's done; nothing when idle.
pub fn status_dot(ui: &mut Ui, at: Point, activity: Option<Activity>, done: bool) {
    let t = ui.t;
    let r = Rect::new(at.x - 8.0, at.y - 8.0, 16.0, 16.0);
    match activity {
        Some(Activity::Working) => ui.spinner(at, 4.6, 1.6, t.accent),
        Some(Activity::Blocked) => {
            ui.ticking = true;
            let k = 0.7 + 0.3 * ((ui.time * 4.0).sin() as f32 * 0.5 + 0.5);
            ui.icon(r, "\u{F0028}", 13.0, t.warn.fade(k));
        }
        Some(Activity::Idle) if done => ui.icon(r, "\u{F012C}", 13.0, t.good),
        _ => {}
    }
}

fn view_icon(name: &str) -> &'static str {
    match name {
        "settings" => "\u{F0493}",
        "stats" => "\u{F0128}",
        "gauge" => "\u{F029A}",
        "account" => "\u{F0004}",
        "proxy" => "\u{F04E1}",
        "bridge" => "\u{F05A9}",
        "remote" | "computers" => "\u{F0989}",
        "rocket" => "\u{F0463}",
        "film" => "\u{F0FCE}",
        "sound" => "\u{F057E}",
        "skills" => "\u{F0431}",
        _ => "\u{F05AF}",
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_terminal(waker: crate::pane::Waker, ui: &mut Ui, term: &mut crate::panes::term::Term, b: &PaneBox, content: Rect, panes: &mut HashMap<PaneId, PaneState>, pal: &Palette, focused_window: bool, accent: Color, bar: Option<Rect>) {
    let id = b.id;
    let t = ui.t;
    if let Some(q) = term.queued {
        draw_queued(ui, term, q, content);
        return;
    }
    let area = Rect::new(content.x + 10.0, content.y + 6.0, (content.w - 18.0).max(0.0), (content.h - 10.0).max(0.0));
    let (rows, cols) = tdraw::fit(ui, area);
    let link_waker = waker.clone();
    term.ensure_started(rows, cols, waker);
    if let Some(e) = term.spawn_error() {
        let e = e.to_string();
        let tb = ui.para(&e, Style::new(size::BODY, weight::MEDIUM, t.danger), area.w, Some(6));
        ui.draw(&tb, Point::new(area.x, area.y + 4.0));
        ui.label(Point::new(area.x, area.y + tb.h + 14.0), "enter or esc closes this pane", Style::new(size::SMALL, weight::REGULAR, t.muted));
        return;
    }
    if term.started() {
        term.resize(rows, cols);
    }
    let Some(mirror) = term.mirror().cloned() else { return };
    let Some(m) = Mirror::of(mirror.as_ref()) else { return };
    let st = panes.entry(id).or_default();
    // Finding changes the viewport, so the PTY keeps its dimensions and does not reflow.
    let area = bar.map_or(area, |bar| Rect { y: area.y + bar.h, h: (area.h - bar.h).max(0.0), ..area });
    let visible_rows = tdraw::fit(ui, area).0;
    let mut search_top = None;
    let mut editing_find = false;
    if let Some(find) = st.find.as_mut().filter(|_| bar.is_some()) {
        editing_find = find.editing;
        search_top = find.terminal.update(&mirror, &link_waker, ui, term, visible_rows as usize);
    }
    // links follow the screen: recompute when it changed or scrolled, or when the paths on it have been checked
    let seq = m.seq.load(std::sync::atomic::Ordering::Relaxed);
    let checked = st.links_pending && !term.file_cache().busy();
    if seq != st.links_seq || st.links_offset != term.scroll_offset() || checked || st.links_expire.is_some_and(|at| at <= ui.now) {
        let screen = m.lock();
        let mut lookup = term.file_cache().lookup();
        st.links = tdraw::find_links(&screen, &mut |f| lookup.get(f));
        drop(screen);
        st.links_expire = lookup.expires;
        lookup.finish(Some(link_waker));
        st.links_pending = term.file_cache().busy();
        st.links_seq = seq;
        st.links_offset = term.scroll_offset();
    }
    if let Some(at) = st.links_expire {
        ui.wake_after(at.saturating_duration_since(ui.now));
    }
    // a remote viewer grew the pty past the tile: show its bottom-left
    let (pty_rows, _) = term.pty_size();
    let view_top = if let Some(top) = search_top { top } else if pty_rows > visible_rows && term.scroll_offset() == 0 {
        let screen = m.lock();
        let text = tdraw::screen_text(&screen);
        let last = text.iter().rposition(|l| !l.is_empty()).unwrap_or(0);
        let cursor = screen.term.grid().cursor.point.line.0.max(0) as usize;
        drop(screen);
        let end = last.max(cursor) + 1;
        end.saturating_sub(visible_rows as usize).min((pty_rows - visible_rows) as usize)
    } else {
        0
    };
    term.set_view_top(view_top as u16);
    let hover_link = ui.pointer.and_then(|p| {
        let cell = st.drawn.cell_at(p)?;
        st.links.iter().find(|l| l.row == cell.0 + view_top && (l.start..l.end).contains(&cell.1)).cloned()
    });
    let view = tdraw::View {
        area,
        scroll: term.scroll_offset(),
        focused: b.focused && focused_window && !editing_find,
        cursor: !editing_find,
        links: &st.links,
        hover_link: hover_link.as_ref(),
        view_top,
    };
    st.drawn = tdraw::draw(ui, m, pal, &view);
    if let Some(find) = st.find.as_ref().filter(|_| bar.is_some()) {
        find.terminal.highlight(ui, &st.drawn, view_top);
    }
    draw_booting(ui, term, m, area);
    // the program's own mouse use decides the pointer; prompt options light up under it
    let body = Rect::new(content.x, content.y, content.w, content.h);
    ui.hit_with(body, Action::Pane(id, PaneAct::Body), Cursor::Text);
    if let Some(p) = ui.pointer
        && ui.hovered(area)
        && !term.wants_mouse()
        && let Some((row, _)) = st.drawn.cell_at(p)
        && term.prompt_option_at(row as u16).is_some()
    {
        let y = st.drawn.origin.y + row as f32 * st.drawn.cell_h;
        ui.round(Rect::new(area.x - 4.0, y, area.w + 8.0, st.drawn.cell_h), 4.0, accent.with_alpha(0.14));
    }
}

/// A session on its way up, its screen still blank: a fire catching in its agent's colour, until the program
/// draws anything. A quick start never shows it.
fn draw_booting(ui: &mut Ui, term: &crate::panes::term::Term, m: &Mirror, area: Rect) {
    let age = term.meta.started.elapsed();
    if age >= crate::panes::term::BOOTING || term.scroll_offset() > 0 || area.h < 120.0 || area.w < 160.0 {
        return;
    }
    let blank = m.try_lock().is_some_and(|screen| tdraw::screen_text(&screen).iter().all(|l| l.trim().is_empty()));
    if !blank {
        return;
    }
    // it moves until the program draws (its output redraws the window anyway)
    ui.ticking = true;
    let secs = age.as_secs_f64();
    let alpha = ((secs - 0.3) / 0.4).clamp(0.0, 1.0) as f32;
    if alpha <= 0.0 {
        return;
    }
    let t = ui.t;
    // the flame in the agent's brand colour, as the terminal UI draws it (Claude's clay, Codex's teal, Pi's
    // violet), else the theme's warm
    let mut inks = super::kit::rune::inks(t, t.layer);
    let own = crate::ui::kindle_inks(term.meta.harness, ui.theme);
    if own.warm != crate::ui::rune_inks(ui.theme).warm {
        inks.warm = own.warm;
        inks.hot = own.warm.mix(inks.hot, 0.45);
    }
    let fire_h = (area.h * 0.4).clamp(90.0, 200.0);
    let font = (fire_h / 15.0 / 1.12).clamp(7.0, 12.0);
    let fire = Rect::new(area.x, area.y + (area.h - fire_h - 70.0) * 0.42, area.w, fire_h);
    let drawn = super::kit::rune::draw(ui, fire, font, crate::rune::Scene::Kindle, secs - 0.3, &inks, alpha);
    let y = drawn.bottom() + 14.0;
    let title = format!("Starting {}", term.starting_name());
    let tb = ui.line(&title, Style::new(size::HEADING, weight::SEMIBOLD, t.text), Some(area.w - 24.0));
    ui.draw_faded(&tb, Point::new(area.x + (area.w - tb.w) / 2.0, y), alpha);
    let s = age.as_secs();
    let note = if s < 8 {
        format!("in {} · {s}s", term.meta.project.name)
    } else {
        format!("Still warming up · {s}s. A first run can take a while.")
    };
    let nb = ui.line(&note, Style::new(size::SMALL, weight::REGULAR, t.muted), Some(area.w - 24.0));
    ui.draw_faded(&nb, Point::new(area.x + (area.w - nb.w) / 2.0, y + tb.h + 4.0), alpha);
}

/// A session in focus mode isn't drawn, but it still starts and keeps the size its card gives it (what it shows
/// is read the same way, prompts and all).
fn keep_sized(waker: crate::pane::Waker, ui: &Ui, term: &mut crate::panes::term::Term, content: Rect) {
    let area = Rect::new(content.x + 10.0, content.y + 6.0, (content.w - 18.0).max(0.0), (content.h - 10.0).max(0.0));
    let (rows, cols) = tdraw::fit(ui, area);
    term.ensure_started(rows, cols, waker);
    if term.started() {
        term.resize(rows, cols);
    }
}

/// A resume waiting its turn.
fn draw_queued(ui: &mut Ui, term: &crate::panes::term::Term, q: crate::panes::term::Queued, r: Rect) {
    let t = ui.t;
    let title = term.meta.name.clone().unwrap_or_else(|| term.meta.label.clone());
    let state = if q.starting {
        "starting now".to_string()
    } else if q.ahead == 0 {
        "up next".to_string()
    } else {
        format!("in line · {} ahead", q.ahead)
    };
    let who = [term.meta.label.clone(), term.meta.project.name.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    // room for it: petals turning over the lines, all centred
    let bloom_h = (r.h * 0.34).clamp(90.0, 180.0);
    if r.h >= bloom_h + 150.0 && r.w >= 260.0 {
        let font = (bloom_h / 15.0 / 1.12).clamp(7.0, 11.0);
        let top = r.y + (r.h - bloom_h - 110.0) * 0.4;
        let inks = super::kit::rune::inks(t, t.layer);
        let drawn = super::kit::rune::draw(ui, Rect::new(r.x, top, r.w, bloom_h), font, crate::rune::Scene::Bloom, q.since.elapsed().as_secs_f64(), &inks, 1.0);
        let mut y = drawn.bottom() + 18.0;
        let line = ui.rich(&[("Resuming ".into(), Style::new(size::HEADING, weight::MEDIUM, t.muted)), (title, Style::new(size::HEADING, weight::SEMIBOLD, t.text))], size::HEADING, Some(r.w - 48.0), false, Some(1));
        ui.draw(&line, Point::new(r.x + (r.w - line.w) / 2.0, y));
        y += line.h + 6.0;
        for (text, st) in [
            (format!("{who} · {state}"), Style::new(size::SMALL, weight::MEDIUM, t.muted)),
            ("Sessions open one at a time so they don't fight over your machine.".to_string(), Style::new(size::SMALL, weight::REGULAR, t.faint)),
        ] {
            let b = ui.line(&text, st, Some(r.w - 48.0));
            ui.draw(&b, Point::new(r.x + (r.w - b.w) / 2.0, y));
            y += b.h + 8.0;
        }
        return;
    }
    let cy = r.y + r.h * 0.38;
    let x = r.x + 32.0;
    ui.spinner(Point::new(x + 8.0, cy), 7.0, 2.2, t.accent);
    let line = ui.rich(&[("Resuming ".into(), Style::new(size::TITLE, weight::MEDIUM, t.muted)), (title, Style::new(size::TITLE, weight::SEMIBOLD, t.text))], size::TITLE, Some(r.w - 80.0), false, Some(1));
    ui.draw(&line, Point::new(x + 26.0, cy - line.h / 2.0));
    ui.label(Point::new(x + 26.0, cy + 16.0), &format!("{who} · {state}"), Style::new(size::SMALL, weight::REGULAR, t.muted));
    ui.label(Point::new(x + 26.0, cy + 40.0), "Sessions open one at a time so they don't fight over your machine.", Style::new(size::SMALL, weight::REGULAR, t.faint));
}

/// The back of a turned card: what the session is about and where it stands (the terminal UI's card, painted).
fn draw_back(app: &mut App, ui: &mut Ui, id: PaneId, content: Rect, _accent: Color, canvas: &mut TuiCanvas, out: &mut Painted) {
    // its rows open on a press, an alt+double-click turns it face up, a click focuses it (the program under it
    // gets no mouse): the mouse sorts that out from what was painted
    ui.hit_with(content, Action::Pane(id, PaneAct::Body), Cursor::Default);
    let Some(term) = app.panes.get(&id).and_then(|p| p.as_term_ref()) else { return };
    let snap = term.insights();
    let facts = snap.as_ref().and_then(|s| s.facts.as_deref());
    let view = app.pane_view(id).filter(|_| term.meta.harness.is_some());
    let title = if term.meta.renamed { None } else { facts.and_then(|f| f.custom_title.clone().or_else(|| f.ai_title.clone())) };
    let mut urls: Vec<String> = term.screen_urls();
    for u in facts.map(|f| f.urls.as_slice()).unwrap_or_default() {
        if !urls.contains(&u.url) {
            urls.push(u.url.clone());
        }
    }
    let links = urls
        .into_iter()
        .map(|url| {
            let local = bro_core::sessions::live::SeenUrl { url: url.clone(), at_ms: None }.is_local();
            let up = if local { app.probe.up(&url) } else { None };
            crate::card::Link { url, local, up }
        })
        .collect();
    let time = app.start.elapsed().as_secs_f64();
    let card = crate::card::Card {
        title: title.unwrap_or_else(|| term.display_name()),
        who: term.meta.label.clone(),
        cwd: &term.meta.cwd,
        open_for: term.meta.started.elapsed(),
        state: view.as_ref().map(|v| v.state),
        reason: view.as_ref().and_then(|v| v.reason.clone()),
        facts,
        recap: view.and_then(|v| v.recap),
        now_ms: chrono::Utc::now().timestamp_millis(),
        time,
        links,
    };
    let theme = app.theme.clone();
    let color = crate::theme::project_color(&term.meta.project.key, &theme);
    let _ = canvas;
    // the back: a tinted ground, the title in the interface font, the rest on the terminal font's grid so its
    // label column lines up
    let t = ui.t;
    ui.round(content, 0.0, t.text.with_alpha(if t.light { 0.02 } else { 0.025 }));
    let pad = 18.0;
    let inner = Rect::new(content.x + pad, content.y + pad - 4.0, (content.w - 2.0 * pad).max(0.0), (content.h - 2.0 * pad).max(0.0));
    let size = size::SMALL;
    let line_h = (size * 1.65).round();
    let cell_w = ui.measure("0000000000", Style::mono(size, t.text)) / 10.0;
    let cols = (inner.w / cell_w.max(1.0)).floor().max(10.0) as u16;
    let rows = ((inner.h - 10.0) / line_h).floor().max(1.0) as u16;
    let (lines, targets) = crate::card::lines(&card, cols, rows, color, &theme);
    let mut y = inner.y;
    for (i, line) in lines.iter().enumerate() {
        let target = targets.iter().find(|(row, _)| *row == i).map(|(_, uri)| uri.clone());
        let row_r = Rect::new(inner.x - 8.0, y - 2.0, inner.w + 16.0, if i == 0 { 30.0 } else { line_h });
        if let Some(uri) = &target {
            let h = ui.hover_amount(("card-link", id, i), row_r);
            ui.round(row_r, radius::CONTROL, t.selected.mix(t.text.with_alpha(0.12), 0.5 * h));
            out.card_links.push((row_r, id, uri.clone()));
        }
        if i == 0 {
            // the title, larger, in the interface font
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            let b = ui.line(text.trim(), Style::new(size::HEADING, weight::SEMIBOLD, t.text), Some(inner.w));
            ui.draw(&b, Point::new(inner.x, y));
            y += 30.0;
            continue;
        }
        let spans: Vec<(String, Style)> = line
            .spans
            .iter()
            .map(|sp| {
                let c = sp.style.fg.map(|c| super::kit::color(c, t.text, &t.ansi)).unwrap_or(t.text);
                let mut st = Style::mono(size, c);
                if sp.style.add_modifier.contains(ratatui::style::Modifier::BOLD) {
                    st = st.weight(weight::BOLD);
                }
                if sp.style.add_modifier.contains(ratatui::style::Modifier::DIM) {
                    st = st.color(c.fade(0.6));
                }
                (sp.content.to_string(), st)
            })
            .collect();
        if !spans.is_empty() {
            let b = ui.rich(&spans, size, Some(inner.w), false, Some(1));
            ui.draw(&b, Point::new(inner.x, y + (line_h - b.h) / 2.0));
        }
        y += line_h;
    }
}

/// Grips on the gaps between cards: the split divider or tile edge under the pointer lights up, and tile edges
/// you've held keep a small grip (double-click one to let it go), as the terminal UI's ↔ / ↕ handles do.
pub fn draw_edges(app: &App, ui: &mut Ui, layout: &Layout) {
    if app.overlay.is_open() || layout.full_width {
        return;
    }
    let t = ui.t;
    let gap = super::layout::GAP;
    // the side of `id`'s card on axis `ax` (0 = x), far or near, as a thin rect in the gap (on the line it shares
    // with its neighbour, with shared borders)
    let side = |id: PaneId, ax: usize, far: bool| -> Option<Rect> {
        let b = layout.pane(id)?;
        let c = b.card;
        let off = |joined: bool| if joined { -0.5 } else { gap / 2.0 };
        Some(match (ax, far) {
            (0, true) => Rect::new(c.right() + off(b.joined.right) - 1.5, c.y + 10.0, 3.0, c.h - 20.0),
            (0, false) => Rect::new(c.x - off(b.joined.left) - 1.5, c.y + 10.0, 3.0, c.h - 20.0),
            (_, true) => Rect::new(c.x + 10.0, c.bottom() + off(b.joined.bottom) - 1.5, c.w - 20.0, 3.0),
            (_, false) => Rect::new(c.x + 10.0, c.y - off(b.joined.top) - 1.5, c.w - 20.0, 3.0),
        })
    };
    // held edges: a short grip at the middle
    for l in &app.locks {
        if let Some(r) = side(l.pane, l.ax, l.far) {
            let grip = if l.ax == 0 { Rect::new(r.x, r.y + r.h / 2.0 - 14.0, r.w, 28.0) } else { Rect::new(r.x + r.w / 2.0 - 14.0, r.y, 28.0, r.h) };
            ui.round(grip, 1.5, t.muted.with_alpha(0.7));
        }
    }
    let Some(p) = ui.pointer else { return };
    // in a gutter, or on a line two tiles share
    let on_line = layout.panes.iter().any(|b| b.edge_strips().iter().any(|(r, _)| r.contains(p)));
    if !layout.body.outset(gap).contains(p) || (!on_line && layout.panes.iter().any(|b| b.card.contains(p))) {
        return;
    }
    if let Some((path, dir, area)) = super::mouse::divider_near(app, layout, p) {
        if let Some(ratio) = layout.splits.as_ref().and_then(|root| root.ratio_at(&path)) {
            let (a, _) = crate::layout::split_rect(area, dir, ratio);
            let (line, whole) = (layout.to_px(a), layout.to_px(area));
            let r = match dir {
                crate::layout::Dir::Right => Rect::new(line.right() - 1.5, whole.y + 10.0, 3.0, whole.h - 20.0),
                crate::layout::Dir::Down => Rect::new(whole.x + 10.0, line.bottom() - 1.5, whole.w - 20.0, 3.0),
            };
            ui.round(r, 1.5, t.accent.with_alpha(0.75));
        }
        return;
    }
    if let Some((id, ax, far)) = super::mouse::tile_edge_at(app, layout, p)
        && let Some(r) = side(id, ax, far)
    {
        ui.round(r, 1.5, t.accent.with_alpha(0.75));
    }
}
