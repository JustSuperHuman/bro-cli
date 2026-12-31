//! Where everything goes this frame: the sidebar, the project tabs, the media panel and the session cards.
//!
//! Sessions use the terminal UI's layout on a virtual grid of terminal-sized cells. When cards get too
//! small the grid gains rows below the window. Full width uses one column, with the focused session open.
//! Only the conversion to pixels scrolls. The workspace's own geometry
//! (`outer`, `inner`, `body`…) is kept in those virtual cells, so focus moves, split directions, tile-edge drags
//! and every other rule that reads it behave as they do in the terminal.

use super::super::App;
use crate::layout::{Dir, Node, PaneId};
use bro_gfx::Rect;
use ratatui::layout::Rect as Cells;

/// Gaps and margins (logical px).
pub const MARGIN: f32 = 8.0;
pub const GAP: f32 = 8.0;
pub const HEADER: f32 = 34.0;
/// Leave room for the session controls, a few lines of conversation and the reply box.
const MIN_CARD: (f32, f32) = (360.0, 280.0);
const SUMMARY: f32 = 62.0;
/// A 30 px layout button with space on either side.
pub const TOGGLE_W: f32 = 40.0;
pub const STRIP: f32 = 40.0;
/// The row the window's buttons sit in when there are no project tabs to share it.
pub const CAPTION_ROW: f32 = 32.0;
/// Below this window width the sidebar hides (the terminal UI's 72 columns).
pub const SIDEBAR_MIN_WINDOW: f32 = 640.0;

/// A session (or view) card.
#[derive(Clone, Debug)]
pub struct PaneBox {
    pub id: PaneId,
    /// the whole card
    pub card: Rect,
    pub header: Rect,
    /// the terminal or view inside
    pub content: Rect,
    pub cells: Cells,
    pub focused: bool,
    /// folded out of the way of a grown session: header only
    pub folded: bool,
    /// the sides it shares one line with the tile beside it (the shared-borders setting): no gutter there, and
    /// square corners
    pub joined: Joined,
}

/// Which sides of a tile meet another tile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Joined {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Joined {
    pub fn any(self) -> bool {
        self.left || self.top || self.right || self.bottom
    }
    /// The card's corner radii: square where it meets a neighbour, `r` elsewhere.
    pub fn corners(self, r: f32) -> bro_gfx::Corners {
        let c = |a: bool, b: bool| if a || b { 0.0 } else { r };
        bro_gfx::Corners { tl: c(self.left, self.top), tr: c(self.right, self.top), br: c(self.right, self.bottom), bl: c(self.left, self.bottom) }
    }
}

impl PaneBox {
    /// Where a tile edge it shares with the tile to its right or below is grabbed (the line between them, no
    /// gutter to grab instead): (strip, vertical).
    pub fn edge_strips(&self) -> Vec<(Rect, bool)> {
        let c = self.card;
        let mut v = vec![];
        if self.joined.right {
            v.push((Rect::new(c.right() - 4.0, c.y + 8.0, 6.0, (c.h - 16.0).max(0.0)), true));
        }
        if self.joined.bottom {
            v.push((Rect::new(c.x + 8.0, c.bottom() - 4.0, (c.w - 16.0).max(0.0), 6.0), false));
        }
        v
    }
}

/// Join neighbours within each group. Only the part of an edge shared by two
/// different groups gets a divider. This also handles uneven rows after a reflow.
fn tile_edges(panes: &[(PaneId, Cells)], group: &HashMap<PaneId, usize>, shared: bool) -> (Vec<Joined>, Vec<Cells>) {
    let mut joins = vec![Joined::default(); panes.len()];
    let mut dividers = vec![];
    if !shared && group.is_empty() { return (joins, dividers); }
    for (i, (id, a)) in panes.iter().enumerate() {
        for (j, (other, b)) in panes.iter().enumerate() {
            if a.right() == b.x && a.y < b.bottom() && b.y < a.bottom() {
                if group.get(id) != group.get(other) {
                    let y = a.y.max(b.y);
                    dividers.push(Cells::new(b.x, y, 0, a.bottom().min(b.bottom()) - y));
                } else if shared {
                    joins[i].right = true;
                    joins[j].left = true;
                }
            }
            if a.bottom() == b.y && a.x < b.right() && b.x < a.right() {
                if group.get(id) != group.get(other) {
                    let x = a.x.max(b.x);
                    dividers.push(Cells::new(x, b.y, a.right().min(b.right()) - x, 0));
                } else if shared {
                    joins[i].bottom = true;
                    joins[j].top = true;
                }
            }
        }
    }
    (joins, dividers)
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct Layout {
    pub window: Rect,
    pub sidebar: Rect,
    pub strip: Rect,
    pub media: Rect,
    /// where the cards go (inside the margins)
    pub body: Rect,
    /// one virtual cell, logical px
    pub cell: (f32, f32),
    pub panes: Vec<PaneBox>,
    pub dividers: Vec<Rect>,
    pub zoomed: bool,
    pub grown: bool,
    pub full_width: bool,
    pub scroll: Scroll,
    /// The effective splits for hit testing. The tab keeps its original directions and ratios.
    pub splits: Option<Node>,
    /// all sessions are minimized: say so where the grid would be
    pub all_minimized: bool,
}

/// Keep a manual scroll until focus moves, the layout changes or the user types.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scroll {
    pub offset: f32,
    pub max: f32,
    target: Option<(PaneId, Cells, f32, f32)>,
}

impl Scroll {
    pub fn reveal(&mut self) {
        self.target = None;
    }

    pub fn move_by(&mut self, pixels: f32) {
        self.offset = (self.offset + pixels).clamp(0.0, self.max);
    }

    fn update(&mut self, view: Rect, height: u16, line: f32, focus: PaneId, rects: &[(PaneId, Cells)]) {
        self.max = (height as f32 * line - view.h).max(0.0);
        if self.max < 0.5 { self.max = 0.0; }
        let target = rects.iter().find(|(id, _)| *id == focus).map(|&(_, r)| (focus, r, line, view.h));
        if self.target != target && let Some((_, r, ..)) = target {
            let top = r.y as f32 * line;
            // Prefer the input at the bottom if even one panel is taller than the window.
            self.offset = self.offset.min(top).max(r.bottom() as f32 * line - view.h);
        }
        self.target = target;
        self.offset = self.offset.clamp(0.0, self.max);
    }
}

impl Layout {
    pub fn pane(&self, id: PaneId) -> Option<&PaneBox> {
        self.panes.iter().find(|p| p.id == id)
    }
    pub fn shows_content(&self, id: PaneId) -> bool {
        self.pane(id).is_some_and(|b| !b.folded && b.content.intersects(&self.body))
    }
    /// The scrollbar sits in the outer margin, clear of session content.
    pub fn scroll_area(&self) -> Rect {
        Rect { w: self.body.w + MARGIN - 2.0, ..self.body }
    }
    pub fn bar(&self) -> Option<(Rect, f32, f32)> {
        super::sidebar::bar_geometry(self.scroll_area(), self.body.h + self.scroll.max, self.scroll.offset)
    }
    /// The active conversation or terminal owns its wheel. Headers, other sessions
    /// and Shift+wheel anywhere in the viewport move the workspace.
    pub fn scrolls_workspace(&self, p: bro_gfx::Point, shift: bool) -> bool {
        self.scroll.max > 0.0 && self.scroll_area().contains(p)
            && (shift || !self.panes.iter().any(|b| b.focused && !b.folded && b.content.contains(p)))
    }
    /// Pixels → the virtual cell grid the workspace's geometry is kept in.
    pub fn to_cells(&self, x: f32, y: f32) -> ratatui::layout::Position {
        let cx = ((x - self.body.x) / self.cell.0).floor().max(0.0) as u16;
        let cy = ((y - self.body.y + self.scroll.offset) / self.cell.1).floor().max(0.0) as u16;
        ratatui::layout::Position { x: cx, y: cy }
    }
    /// Virtual cells → pixels.
    pub fn to_px(&self, r: Cells) -> Rect {
        let x0 = self.body.x + r.x as f32 * self.cell.0;
        let y0 = self.body.y + r.y as f32 * self.cell.1 - self.scroll.offset;
        let x1 = self.body.x + r.right() as f32 * self.cell.0;
        let y1 = self.body.y + r.bottom() as f32 * self.cell.1 - self.scroll.offset;
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

/// The areas around the body: (sidebar, strip, media, body, caption). `sidebar_w` and `media_w` are 0 when hidden.
/// `strip_h` is the project tabs' height (0 when they're off; more than [`STRIP`] when crowded tabs stack).
/// `buttons` > 0 is a window with no title bar: a row across the top right of the sidebar ends in that much room
/// for the window's buttons (`caption`, over the media panel too, one tab row tall), holding the project tabs when
/// they're on or standing empty, [`CAPTION_ROW`] tall, when they're not.
pub fn frame(window: Rect, sidebar_w: f32, media_w: f32, strip_h: f32, buttons: f32) -> (Rect, Rect, Rect, Rect, Rect) {
    let strip = strip_h > 0.0;
    let side_w = if window.w >= SIDEBAR_MIN_WINDOW { sidebar_w.min(window.w * 0.5) } else { 0.0 };
    let (sidebar, rest) = window.split_left(side_w);
    let (row, rest) = if buttons > 0.0 { rest.split_top(if strip { strip_h } else { CAPTION_ROW }) } else { (Rect { h: 0.0, ..rest }, rest) };
    let (row, caption) = row.split_right(buttons.min(row.w));
    let caption = Rect { h: caption.h.min(if strip { STRIP } else { CAPTION_ROW }), ..caption };
    // the sessions keep at least 360 px; a panel squeezed under 240 px hides instead
    let media_w = media_w.min((rest.w - 360.0).max(0.0));
    let media_w = if media_w < 240.0 { 0.0 } else { media_w };
    let (main, media) = rest.split_right(media_w);
    let (strip, body) = match (strip, buttons > 0.0) {
        (true, true) => (row, main),
        (true, false) => main.split_top(strip_h),
        (false, _) => (Rect { h: 0.0, ..main }, main),
    };
    let body = Rect::new(body.x + MARGIN, body.y + if strip.h > 0.0 { 0.0 } else { MARGIN }, (body.w - 2.0 * MARGIN).max(0.0), (body.h - if strip.h > 0.0 { MARGIN } else { 2.0 * MARGIN }).max(0.0));
    (sidebar, strip, media, body, caption)
}

/// Reflow a split that cannot fit side by side. Keep a minimum height for each branch
/// and clamp drags on the displayed copy, so a larger window restores the original split.
fn fit_splits(node: &mut Node, width: u16, min: [u16; 2], heights: &mut Vec<(u16, u16)>) -> u16 {
    let Node::Split { dir, ratio, a, b } = node else { return min[1] };
    if width / 2 < min[0] { *dir = Dir::Down; }
    let (wa, wb) = if *dir == Dir::Right {
        let w = split_at(width, ratio, min[0], min[0]);
        (w, width - w)
    } else {
        (width, width)
    };
    let ha = fit_splits(a, wa, min, heights);
    let hb = fit_splits(b, wb, min, heights);
    if *dir == Dir::Right { return ha.max(hb); }
    heights.push((ha, hb));
    ha.saturating_add(hb)
}

/// Distribute height top down, visiting cuts in reverse measurement order.
fn fit_heights(node: &mut Node, height: u16, heights: &mut Vec<(u16, u16)>) {
    let Node::Split { dir, ratio, a, b } = node else { return };
    let (ha, hb) = if *dir == Dir::Down {
        let (ma, mb) = heights.pop().expect("height of each vertical split");
        let split = split_at(height, ratio, ma, mb);
        (split, height - split)
    } else {
        (height, height)
    };
    fit_heights(b, hb, heights);
    fit_heights(a, ha, heights);
}

fn split_at(total: u16, ratio: &mut f32, a: u16, b: u16) -> u16 {
    let n = ((total as f32 * *ratio).round() as u16).clamp(a, total.saturating_sub(b).max(a)).min(total);
    *ratio = n as f32 / total.max(1) as f32;
    n
}

/// Lay the sessions out in `body` (logical px) with virtual cells of `cell` px, writing the workspace's
/// geometry back into `app` as the terminal UI's draw pass does.
pub fn panes(app: &mut App, body: Rect, cell: (f32, f32), overlay_open: bool, scroll: Scroll) -> Layout {
    let vcols = (body.w / cell.0).floor().max(1.0) as u16;
    let vrows = (body.h / cell.1).floor().max(1.0) as u16;
    // spread the virtual grid over the whole body
    let cell = ((body.w / vcols as f32).max(1.0), (body.h / vrows as f32).max(1.0));
    let mut vbody = Cells { x: 0, y: 0, width: vcols, height: vrows };
    app.body = vbody;
    app.outer.clear();
    // project tabs that aren't on screen can't hold the keys (as the terminal UI's draw pass has it)
    if app.strip.height == 0 {
        app.strip_sel = None;
    }
    let mut geo = Layout { body, cell, ..Default::default() };
    if app.tabs.is_empty() {
        app.inner.clear();
        app.tile_regions.clear();
        app.grown = false;
        return geo;
    }

    let full_width = app.full_width && app.stacked() && !app.stack_zoom && app.stack.len() > 1;
    let min = [((MIN_CARD.0 + GAP) / cell.0).ceil() as u16, ((MIN_CARD.1 + GAP) / cell.1).ceil() as u16];
    // ---- the terminal UI's layout pass (app/draw.rs `draw_panes`), on virtual cells
    let mut rects: Vec<(PaneId, Cells)> = vec![];
    let mut regions: Vec<(Cells, bool)> = vec![];
    let mut group_of = HashMap::new();
    let mut column = if full_width { None } else { app.orchestrator_column(vbody) };
    let mut tile_body = match column {
        Some((_, c)) => Cells { width: vbody.width - c.width, ..vbody },
        None => vbody,
    };
    let tiled: Vec<PaneId> = app.stack.iter().copied().filter(|id| column.is_none_or(|(c, _)| c != *id)).collect();
    let (focus, zoomed) = if app.stacked() {
        let focus = app.focused().unwrap_or(0);
        let by_project = if app.stack_zoom || full_width { vec![] } else { app.tile_groups() };
        rects = if app.stack_zoom {
            if focus == 0 { vec![] } else { vec![(focus, tile_body)] }
        } else if full_width {
            // Give spare space to the open session. With many rows keep neighbours in reach.
            let row = ((SUMMARY + GAP) / cell.1).ceil() as u16;
            let others = row.saturating_mul((tiled.len() - 1) as u16);
            let open = if app.priority == Some(focus) { vrows } else {
                vrows.saturating_sub(others).max((vrows as f32 * 0.60).round() as u16)
            }.max(min[1]);
            vbody.height = open.saturating_add(others);
            let mut y = 0u16;
            tiled.iter().map(|&id| {
                let height = if id == focus { open } else { row };
                let rect = Cells { y, height, ..vbody };
                y = y.saturating_add(height);
                (id, rect)
            }).collect()
        } else if by_project.len() >= 2 {
            let floor = tiled.len().div_ceil(4);
            let weights: Vec<usize> = by_project.iter().map(|(_, _, ids)| ids.len().max(floor)).collect();
            let mut out = vec![];
            for ((_, _, ids), region) in by_project.into_iter().zip(crate::layout::group_regions(tile_body, &weights)) {
                for &id in &ids { group_of.insert(id, regions.len()); }
                out.extend(crate::layout::stack_rects(region, &ids));
                regions.push((region, false));
            }
            out
        } else {
            crate::layout::stack_rects(tile_body, &tiled)
        };
        (focus, app.stack_zoom)
    } else {
        let tab = &app.tabs[app.cur.min(app.tabs.len() - 1)];
        if tab.zoom || matches!(tab.root, Node::Leaf(_)) {
            rects.push((tab.focus, vbody));
        } else {
            let mut root = tab.root.clone();
            let mut heights = vec![];
            vbody.height = vrows.max(fit_splits(&mut root, vcols, min, &mut heights));
            fit_heights(&mut root, vbody.height, &mut heights);
            root.rects(vbody, &mut rects);
            geo.splits = Some(root);
            tile_body = vbody;
        }
        (tab.focus, tab.zoom)
    };
    // Keep each project's sessions together, even when they need to wrap onto
    // uniform rows. The orchestrator is a separate group on either layout.
    let grid = app.stacked() && !zoomed && !full_width;
    if let Some((id, _)) = column { group_of.insert(id, regions.len()); }
    if grid && app.stack.len() > 1 && rects.iter().chain(column.iter()).any(|(_, r)| r.width < min[0] || r.height < min[1]) {
        let ids: Vec<_> = rects.iter().chain(column.iter()).map(|&(id, _)| id).collect();
        let cols = (vcols / min[0]).max(1) as usize;
        vbody.height = vrows.max(min[1].saturating_mul(ids.len().div_ceil(cols) as u16));
        tile_body = vbody;
        rects = crate::layout::grid_rects(vbody, &ids, cols);
        regions.clear();
        column = None;
    }
    if grid && !app.locks.is_empty() {
        let all: Vec<_> = rects.iter().copied().chain(column).collect();
        if let Some(held) = crate::priority::lock_with_min(vbody, &all, &regions, &app.locks, min) {
            let at = |id| held.panes.iter().find(|(p, _)| *p == id).map(|x| x.1).unwrap_or_default();
            for (region, _) in &mut regions {
                *region = rects.iter().filter(|(_, r)| region.contains(r.as_position()))
                    .map(|(id, _)| at(*id)).reduce(|a, b| a.union(b)).unwrap_or(*region);
            }
            column = column.map(|(id, _)| (id, at(id)));
            if let Some((_, c)) = column {
                tile_body.width = c.x - tile_body.x;
            }
            rects = rects.into_iter().map(|(id, _)| (id, at(id))).collect();
        }
    }
    app.tile_regions = regions.clone();
    let mut folded = vec![];
    let grown = app.priority.filter(|_| !zoomed && !full_width).and_then(|id| {
        let want = crate::priority::want(Cells { height: vrows, ..tile_body });
        crate::priority::prioritize_with_min(tile_body, &rects, &regions, id, want, min)
    });
    app.grown = grown.is_some() || (full_width && app.priority == Some(focus));
    if let Some(g) = grown {
        rects = g.panes;
        folded = g.folded;
    }
    rects.extend(column);
    geo.scroll = scroll;
    geo.scroll.update(body, vbody.height, cell.1, focus, &rects);
    app.outer = rects.clone();
    let all_minimized = app.tile_all && rects.is_empty() && !app.minimized.is_empty() && !(app.live_all() && !app.older_sessions().is_empty());

    // ---- pixels
    let side_focus = app.side_focus;
    let mut boxes = vec![];
    let mut inner_cells = vec![];
    let (joins, dividers) = tile_edges(&rects, &group_of, app.shared_borders() && grid);
    geo.dividers = dividers.into_iter().map(|r| geo.to_px(r)).collect();
    for ((id, r), joined) in rects.iter().zip(joins) {
        let free = GAP / 2.0;
        let px = geo.to_px(*r);
        let x0 = px.x + if joined.left { 0.0 } else { free };
        let y0 = px.y + if joined.top { 0.0 } else { free };
        let x1 = px.right() + if joined.right { 1.0 } else { -free };
        let y1 = px.bottom() + if joined.bottom { 1.0 } else { -free };
        let card = Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0));
        let summary = full_width && *id != focus;
        let is_folded = summary || folded.contains(id);
        let header = if summary { card } else { Rect { h: HEADER.min(card.h), ..card } };
        let content = Rect::new(card.x + 1.0, header.bottom(), (card.w - 2.0).max(0.0), (card.h - header.h - 1.0).max(0.0));
        let focused = *id == focus && !side_focus && !overlay_open;
        boxes.push(PaneBox { id: *id, card, header, content, cells: *r, focused, folded: is_folded, joined });
        if !is_folded {
            // the content area in virtual cells (links, prompt rows and selection use pixels; this keeps the
            // workspace's own bookkeeping consistent)
            let inner = Cells { x: r.x, y: r.y.saturating_add(1).min(r.bottom().saturating_sub(1)), width: r.width, height: r.height.saturating_sub(1).max(1) };
            inner_cells.push((*id, inner));
        }
    }
    app.inner = inner_cells;
    Layout { panes: boxes, zoomed, grown: app.grown, all_minimized, full_width, ..geo }
}

// ---------------------------------------------------------------- flow: things that change place glide
//
// Sprung layout for lists of things that come and go (tabs, cards, rows). The window only draws when something
// changes, so "was it on screen" is answered by frames: each scope remembers which keys it drew in the frame before
// this one. A key that was there springs from where it was to where it is now (keeping its velocity when the target
// moves again); one that wasn't arrives from `from`; the very first frame of a scope (or one a window resize or a drag
// made `snap`) doesn't move anything. Hit-testing follows what is drawn: every rect these return is both painted and
// registered, so a click lands on what is under the pointer; a PTY is sized from the layout's own (settled) rects,
// never from a sprung one.
//
// Written here (not in the kit) as `Ui` helpers; they're candidates for `kit/motion.rs`.

use super::kit::Ui;
use super::kit::motion::Spring;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::Instant;

/// Whether a thing was drawn in the frame before this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    /// there last frame: it moves from where it was
    Known,
    /// not there last frame, though the scope was: it arrives
    New,
    /// the scope's first frame (or after a gap): everything starts in place
    Initial,
}

#[derive(Default)]
struct Flow {
    frame: Option<Instant>,
    prev: HashSet<u64>,
    cur: HashSet<u64>,
    tag: u64,
    snap: bool,
}

thread_local! {
    static FLOWS: RefCell<HashMap<&'static str, Flow>> = RefCell::new(HashMap::new());
}

thread_local! {
    /// a panel edge, split divider or tile edge is being dragged: the layout follows the pointer 1:1
    static RESIZING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Say whether the layout is being dragged (set once a frame by the window).
pub fn set_resizing(on: bool) {
    RESIZING.with(|r| r.set(on));
}

/// The layout is being dragged: nothing glides.
pub fn resizing() -> bool {
    RESIZING.with(|r| r.get())
}

/// A stable key from anything hashable.
pub fn key_of(v: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

thread_local! {
    static STAGE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Everything on screen is about to be another workspace's: it's drawn where it belongs, not slid there from where
/// the last one's things were.
pub fn new_stage() {
    STAGE.set(STAGE.get().wrapping_add(1));
}

/// Start a frame of `scope`: what was drawn under it last frame becomes "known". `tag` names the setting the
/// layout is in (a window's size, say): when it changes from one frame to the next, everything snaps rather than
/// glides, so a drag or a resize stays 1:1 with the pointer. Returns whether this frame snaps. Safe to call more
/// than once in a frame.
pub fn flow_begin(scope: &'static str, now: Instant, tag: u64) -> bool {
    let tag = tag.wrapping_add(STAGE.get());
    FLOWS.with(|f| {
        let mut f = f.borrow_mut();
        let s = f.entry(scope).or_default();
        if s.frame != Some(now) {
            s.prev = std::mem::take(&mut s.cur);
            s.snap = s.frame.is_some() && s.tag != tag;
            s.tag = tag;
            s.frame = Some(now);
        }
        s.snap
    })
}

/// Note that `key` is drawn this frame, and whether it was last frame.
pub fn flow_enter(scope: &'static str, key: u64) -> Presence {
    FLOWS.with(|f| {
        let mut f = f.borrow_mut();
        let s = f.entry(scope).or_default();
        s.cur.insert(key);
        if s.prev.is_empty() {
            Presence::Initial
        } else if s.prev.contains(&key) {
            Presence::Known
        } else {
            Presence::New
        }
    })
}

/// Pixels per spring unit (see [`Ui::flow_rect`]).
const PX: f32 = 64.0;

/// How layout moves: the kit's glide, a little quicker, so a rearrangement is over (and the window quiet) in ~350 ms.
pub const FLOW: Spring = Spring::new(0.27, 0.0);

impl Ui<'_> {
    /// `target`, sprung: from its last place (or `from` when it arrives) to where it is now. See [`flow_begin`].
    pub fn flow_rect(&mut self, scope: &'static str, key: u64, target: Rect, from: Rect, spring: Spring, snap: bool) -> Rect {
        let p = flow_enter(scope, key);
        let (t, f) = ([target.x, target.y, target.w, target.h], [from.x, from.y, from.w, from.h]);
        let mut v = [0.0; 4];
        for i in 0..4 {
            let k = (scope, key, i);
            // springs rest within 1e-3 of their target: in 64ths of a pixel that is a twentieth of a pixel, so a
            // move is over (and the window quiet) when it stops showing, not a second after
            if snap || p == Presence::Initial {
                self.spring_set(k, t[i] / PX);
            } else if p == Presence::New {
                self.spring_set(k, f[i] / PX);
            }
            v[i] = self.spring(k, t[i] / PX, spring, t[i] / PX) * PX;
        }
        Rect::new(v[0], v[1], v[2].max(0.0), v[3].max(0.0))
    }

    /// A list row's place and how much of it has arrived: its top (in the list's own coordinates, scroll aside)
    /// springs from where it was, and a row that is new opens from nothing (0 → 1) in the slot it takes while the
    /// rows below slide down in step. Rows that leave close up the same way.
    pub fn flow_row(&mut self, scope: &'static str, key: u64, top: f32, snap: bool) -> (f32, f32) {
        let p = flow_enter(scope, key);
        let (ky, kr) = ((scope, key, "y"), (scope, key, "reveal"));
        if snap || p == Presence::Initial {
            self.spring_set(ky, top / PX);
            self.spring_set(kr, 1.0);
        } else if p == Presence::New {
            self.spring_set(ky, top / PX);
            self.spring_set(kr, 0.0);
        }
        let y = self.spring(ky, top / PX, FLOW, top / PX) * PX;
        let reveal = self.spring(kr, 1.0, FLOW, 1.0).clamp(0.0, 1.0);
        (y, reveal)
    }
}

/// Shrink by `v` on every side (never below zero).
pub fn inset(r: Rect, v: f32) -> Rect {
    Rect::new(r.x + v, r.y + v, (r.w - 2.0 * v).max(0.0), (r.h - 2.0 * v).max(0.0))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::session_list::Outcome;

    /// What a window's threads wake it with. winit makes one event loop per process, so tests share one that never runs.
    #[cfg(windows)]
    pub(crate) fn proxy() -> winit::event_loop::EventLoopProxy<crate::app::gui::UserEvent> {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        static PROXY: std::sync::OnceLock<winit::event_loop::EventLoopProxy<crate::app::gui::UserEvent>> = std::sync::OnceLock::new();
        PROXY
            .get_or_init(|| {
                let el = winit::event_loop::EventLoop::with_user_event().with_any_thread(true).build().unwrap();
                let proxy = el.create_proxy();
                std::mem::forget(el);
                proxy
            })
            .clone()
    }

    pub(crate) fn workspace() -> App {
        crate::testkit::isolate();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = crate::services::Services::offline(crate::services::fallback_settings(), tx.clone());
        let mut app = App::new(svc, tx, crate::app::Opts { demo: true, fixed_demo: true, load_recents: false });
        app.show_all_tiles();
        assert_eq!(app.stack.len(), 5);
        app.stack_focus = Some(app.stack[0]);
        app
    }

    fn draw(app: &mut App, w: f32, h: f32, scroll: Scroll) -> Layout {
        panes(app, Rect::new(260.0, 80.0, w, h), (8.0, 18.0), false, scroll)
    }

    #[test]
    fn crowded_grid_reflows_and_scrolls_without_changing_its_virtual_cells() {
        let mut app = workspace();
        let mut grid = draw(&mut app, 820.0, 440.0, Scroll::default());
        assert_eq!(grid.panes.len(), 5);
        assert_eq!(grid.panes[0].cells.y, grid.panes[1].cells.y);
        assert!(grid.panes[2].cells.y > grid.panes[0].cells.y);
        assert!(grid.panes.iter().all(|b| b.card.w >= MIN_CARD.0 && b.card.h >= MIN_CARD.1));
        let first = grid.panes[0].id;
        let last = grid.panes[4].id;
        let cells = app.outer.clone();
        assert!(grid.bar().is_some() && grid.scroll.max > 0.0);
        assert_eq!(app.body.height, 24, "new sessions start at the viewport size");
        assert_eq!(app.body_panes().height, grid.panes[4].cells.bottom());
        app.focus_pane(first);
        grid = draw(&mut app, 820.0, 440.0, grid.scroll);
        assert_eq!(grid.scroll.offset, 0.0);
        let b = &grid.panes[0];
        assert!(grid.scrolls_workspace(b.header.center(), false));
        assert!(!grid.scrolls_workspace(b.content.center(), false));
        assert!(grid.scrolls_workspace(b.content.center(), true));
        assert!(grid.scrolls_workspace(grid.panes[1].content.center(), false));
        assert!(!grid.scrolls_workspace(bro_gfx::Point::new(140.0, 100.0), true));
        grid.scroll.move_by(9000.0);
        grid = draw(&mut app, 820.0, 440.0, grid.scroll);
        assert_eq!(app.outer, cells);
        assert_eq!(grid.scroll.offset, grid.scroll.max, "redraw keeps manual scrolling");
        assert!(!grid.shows_content(first) && grid.shows_content(last));
        let r = grid.pane(last).unwrap();
        assert!((r.card.bottom() - (grid.body.bottom() - GAP / 2.0)).abs() < 0.1);
        let top = grid.to_px(r.cells);
        assert_eq!(grid.to_cells(top.x + 1.0, top.y + 1.0), r.cells.as_position());
        grid.scroll.reveal();
        grid = draw(&mut app, 820.0, 440.0, grid.scroll);
        assert_eq!(grid.scroll.offset, 0.0);
        app.focus_pane(last);
        grid = draw(&mut app, 820.0, 440.0, grid.scroll);
        assert_eq!(grid.scroll.offset, grid.scroll.max);
        let large = draw(&mut app, 2500.0, 1600.0, grid.scroll);
        assert!(large.bar().is_none() && large.scroll.offset == 0.0);
    }

    #[test]
    fn held_edges_and_narrow_windows_keep_tiles_readable() {
        let mut app = workspace();
        let grid = draw(&mut app, 840.0, 500.0, Scroll::default());
        app.locks.push(crate::priority::Lock { pane: grid.panes[0].id, ax: 0, far: true, at: 1 });
        for w in [310.0, 560.0, 840.0, 1140.0, 1920.0] {
            for h in [250.0, 480.0, 860.0, 1150.0] {
                let grid = draw(&mut app, w, h, Scroll::default());
                for p in &grid.panes {
                    assert!(p.card.h >= MIN_CARD.1 - 0.01 && p.card.w >= MIN_CARD.0.min(w - GAP) - 0.01, "{w}×{h}: {p:?}");
                    assert!(p.card.x >= grid.body.x && p.card.right() <= grid.body.right() + 0.01);
                }
                let id = grid.panes[0].id;
                app.toggle_priority(id);
                let grown = draw(&mut app, w, h, Scroll::default());
                for p in grown.panes.iter().filter(|p| !p.folded) {
                    assert!(p.card.h >= MIN_CARD.1 - 0.01 && p.card.w >= MIN_CARD.0.min(w - GAP) - 0.01, "{w}×{h}: {p:?}");
                }
                app.toggle_priority(id);
            }
        }
    }

    #[test]
    fn group_dividers_only_appear_where_different_groups_meet() {
        use crate::panes::term::Term;
        let mut app = workspace();
        let (first, other) = (app.stack[0], app.stack[1]);
        let mut meta = app.panes[&first].as_term_ref().unwrap().meta.clone();
        meta.sid = "same-project-and-agent".into();
        let second = app.new_tab(Box::new(Term::fixed(meta, "second", app.svc.clone())));
        app.stack = vec![first, second];
        assert_eq!(app.tile_groups().len(), 1);
        let grid = draw(&mut app, 1250.0, 720.0, Scroll::default());
        assert!(grid.dividers.is_empty() && app.tile_regions.is_empty());
        let first_card = grid.pane(first).unwrap().card;
        assert_eq!(first_card.x, grid.body.x + GAP / 2.0);
        assert_eq!(first_card.y, grid.body.y + GAP / 2.0);
        app.stack.push(other);
        let mixed = draw(&mut app, 2100.0, 1050.0, Scroll::default());
        assert!(app.tile_regions.iter().all(|(_, framed)| !framed));
        assert!(!mixed.dividers.is_empty());
        let other_card = mixed.to_px(mixed.pane(other).unwrap().cells);
        assert!(mixed.dividers.iter().all(|d| d.x == other_card.x && d.w == 0.0));
        assert!((mixed.dividers.iter().map(|d| d.h).sum::<f32>() - mixed.body.h).abs() < 0.01);
        app.stack = vec![first, other, second];
        let narrow = draw(&mut app, 550.0, 450.0, Scroll::default());
        assert_eq!(narrow.panes.iter().map(|p| p.id).collect::<Vec<_>>(), [first, second, other]);
        assert_eq!(narrow.dividers.len(), 1);
        assert_eq!(narrow.dividers[0].y, narrow.to_px(narrow.pane(other).unwrap().cells).y);
    }

    #[test]
    fn full_width_opens_the_picked_row_and_follows_focus_without_losing_drafts() {
        let mut app = workspace();
        let first = app.stack[0];
        let last = *app.stack.last().unwrap();
        app.focus_paste(first, "first draft");
        app.open_session_list();
        app.overlay.visible_session_list_mut().unwrap().sel = Some(last);
        app.session_list_outcome(Outcome::FullWidth);
        assert!(!app.overlay.is_open() && app.full_width);
        assert_eq!(app.focused(), Some(last));
        let list = draw(&mut app, 1050.0, 470.0, Scroll::default());
        assert!(list.full_width && list.dividers.is_empty() && list.scroll.offset > 0.0);
        assert_eq!(list.panes.len(), app.stack.len());
        assert_eq!(app.inner.len(), 1);
        assert_eq!(app.inner[0].0, last);
        for (b, id) in list.panes.iter().zip(&app.stack) {
            assert_eq!(b.id, *id);
            assert_eq!(b.card.w, list.body.w - GAP);
            assert_eq!(b.folded, *id != last);
            assert_eq!(b.content.is_empty(), b.folded);
            assert!(!b.joined.any());
        }
        app.focus_paste(last, "another draft");
        app.focus_pane(first);
        let next = draw(&mut app, 1050.0, 470.0, list.scroll);
        assert!(next.shows_content(first) && !next.shows_content(last));
        assert_eq!(next.scroll.offset, 0.0);
        assert_eq!(app.focus.draft(first).area.text(), "first draft");
        assert_eq!(app.focus.draft(last).area.text(), "another draft");
        app.stack_zoom = true;
        let zoom = draw(&mut app, 1050.0, 470.0, next.scroll);
        assert!(!zoom.full_width && zoom.panes.len() == 1 && zoom.bar().is_none());
        app.open_session_list();
        app.session_list_outcome(Outcome::Tiles);
        let grid = draw(&mut app, 1050.0, 470.0, zoom.scroll);
        assert!(!grid.full_width && grid.panes.len() == 5 && grid.panes.iter().all(|p| !p.folded));
    }

    #[test]
    fn splits_reflow_without_overwriting_the_original_tree() {
        let mut app = workspace();
        let (a, b, c) = (app.stack[0], app.stack[1], app.stack[2]);
        app.clear_stack();
        let tab = &mut app.tabs[app.cur];
        tab.root = Node::Leaf(a);
        tab.root.split(a, b, Dir::Right);
        tab.root.split(b, c, Dir::Down);
        tab.focus = c;
        let narrow = draw(&mut app, 580.0, 450.0, Scroll::default());
        assert!(narrow.panes.iter().all(|p| p.card.w == 580.0 - GAP && p.card.h >= MIN_CARD.1));
        assert!(narrow.scroll.offset > 0.0 && narrow.shows_content(c));
        let wide = draw(&mut app, 1080.0, 800.0, narrow.scroll);
        assert_eq!(wide.scroll.max, 0.0);
        assert!(wide.pane(a).unwrap().card.right() < wide.pane(b).unwrap().card.x);
        assert_eq!(wide.pane(a).unwrap().cells.height, app.body.height);
    }

    /// Exercise the real desktop input paths against an offscreen frame. No window or GPU.
    #[cfg(windows)]
    #[test]
    fn switching_layouts_and_clicking_a_summary_routes_input_to_that_session() {
        use bro_core::config::SessionsView;
        use crate::app::SideHit;
        use crate::app::gui::{Gui, actions::{Action, PaneAct}, draw_all, focus::{PICTURE, UNATTACH}, mouse, scroll::Wheel};
        use crate::file_view::gui::tests::with_ui;
        use winit::event::MouseButton;

        fn frame(g: &mut Gui) {
            let (_, hits) = with_ui("graphite", 1080.0, 530.0, |ui| {
                ui.pointer = g.pointer;
                ui.top_layer = g.top_layer;
                draw_all(&mut g.app, ui, ui.screen, Some(false), &mut g.layout, &mut g.panes,
                    &mut g.tui, &mut g.sidebar, &g.prefs, true, g.drag.as_ref(), false,
                    &mut g.git, &mut g.media, &mut g.apps, &mut g.icons, 1.0);
            });
            g.hits = hits;
            g.update_hover();
        }
        fn hover(g: &mut Gui, r: Rect) {
            g.pointer = Some(r.center());
            g.update_hover();
            frame(g);
        }
        fn click(g: &mut Gui, action: impl Fn(&Action) -> bool) {
            let p = g.hits.iter().find(|h| action(&h.action)).expect("visible action").rect.center();
            mouse::pressed(g, p, MouseButton::Left);
            mouse::released(g, p, MouseButton::Left);
            frame(g);
        }
        fn layout(view: SessionsView) -> impl Fn(&Action) -> bool {
            move |a| matches!(a, Action::Side(SideHit::SessionsAs(v)) if *v == view)
        }
        fn project_toggle(g: &Gui) -> Rect {
            let mut switches = g.hits.iter().filter(|h| matches!(h.action, Action::SessionLayout { .. }));
            let h = switches.next().expect("layout toggle");
            assert!(switches.next().is_none());
            assert!(matches!(h.action, Action::SessionLayout { full_width } if full_width != g.app.full_width));
            assert_eq!((h.rect.w, h.rect.h), (30.0, 30.0));
            assert!(!g.hits.iter().any(|h| matches!(h.action, Action::Side(SideHit::Within(_)))), "a project shows all of its own");
            h.rect
        }
        /// The switch over the live sessions, whichever of its three is lit.
        fn toggle(g: &Gui) -> Rect {
            let at: Vec<Rect> = SessionsView::EVERY.iter().map(|v| {
                let mut hits = g.hits.iter().filter(|h| layout(*v)(&h.action));
                let r = hits.next().expect("in the switch").rect;
                assert!(hits.next().is_none());
                r
            }).collect();
            assert!(!g.hits.iter().any(|h| matches!(h.action, Action::SessionLayout { .. })), "one switch");
            assert!(g.hits.iter().any(|h| matches!(h.action, Action::Side(SideHit::Within(_)))), "and the time filter beside it");
            Rect { w: at[2].right() - at[0].x, ..at[0] }
        }

        let mut g = Gui::new(workspace(), proxy());
        g.app.focus.on = true;
        frame(&mut g);
        let icon = toggle(&g);
        assert!(icon.bottom() <= CAPTION_ROW && g.layout.body.y == CAPTION_ROW + MARGIN);
        assert!(g.hits.iter().any(|h| matches!(h.action, Action::SessionScroll)));
        let (track, _, _) = g.layout.bar().unwrap();
        let bottom = bro_gfx::Point::new(track.center().x, track.bottom() - 1.0);
        mouse::pressed(&mut g, bottom, MouseButton::Left);
        frame(&mut g);
        assert_eq!(g.layout.scroll.offset, g.layout.scroll.max);
        mouse::moved(&mut g, track.origin());
        mouse::released(&mut g, track.origin(), MouseButton::Left);
        frame(&mut g);
        assert_eq!(g.layout.scroll.offset, 0.0);
        click(&mut g, layout(SessionsView::Full));
        assert_eq!(toggle(&g), icon);
        let target = g.layout.panes.iter().rev().find(|b| b.folded && g.app.focus_view(b.id)).unwrap().id;
        let p = g.layout.body.origin();
        mouse::wheel(&mut g, p, Wheel::Lines(-12.0));
        frame(&mut g);
        assert!(g.layout.scroll.offset > 0.0);
        assert!(g.hits.iter().filter(|h| matches!(h.action, Action::Pane(..) | Action::Focus(..)))
            .all(|h| h.rect.y >= g.layout.body.y && h.rect.bottom() <= g.layout.body.bottom() + 0.01));
        click(&mut g, |a| matches!(a, Action::Pane(id, PaneAct::Header) if *id == target));
        assert_eq!(g.app.focused(), Some(target));
        assert!(g.layout.shows_content(target));
        assert!(g.hits.iter().any(|h| matches!(h.action, Action::Focus(id, _) if id == target) && h.cursor == super::super::kit::Cursor::Text));
        mouse::type_text(&mut g, "inline draft");
        assert_eq!(g.app.focus.draft(target).area.text(), "inline draft");
        // The short pane still offers a direct ×. A taller pane has a floating
        // preview, and moving onto its Remove button must keep it open.
        let draft = g.app.focus.draft(target);
        draft.attach("first.png".into());
        draft.attach("extra.png".into());
        let last_thumb = |g: &Gui| g.hits.iter().rev()
            .find(|h| matches!(h.action, Action::Focus(id, n) if id == target && n >= PICTURE) && h.rect.w == 60.0)
            .expect("draft thumbnail").rect;
        frame(&mut g);
        let thumb = last_thumb(&g);
        hover(&mut g, thumb);
        let close = g.hits.iter().find(|h| matches!(h.action, Action::Focus(id, n) if id == target && n == UNATTACH + 1)
            && thumb.contains(h.rect.center())).expect("remove on thumbnail").rect;
        hover(&mut g, close);
        mouse::pressed(&mut g, close.center(), MouseButton::Left);
        mouse::released(&mut g, close.center(), MouseButton::Left);
        let draft = g.app.focus.draft(target);
        assert_eq!(draft.attachments.len(), 1);
        assert_eq!(draft.attachments[0].path, std::path::Path::new("first.png"));
        assert_eq!(crate::focus::visible(draft.area.text()), "inline draft");
        g.app.stack_zoom = true;
        frame(&mut g);
        let thumb = last_thumb(&g);
        hover(&mut g, thumb);
        let remove = g.hits.iter().find(|h| matches!(h.action, Action::Focus(id, UNATTACH) if id == target)
            && h.rect.bottom() < thumb.y).expect("preview remove button").rect;
        hover(&mut g, remove);
        frame(&mut g);
        assert!(g.hits.iter().any(|h| matches!(h.action, Action::Focus(id, UNATTACH) if id == target) && h.rect == remove));
        mouse::pressed(&mut g, remove.center(), MouseButton::Left);
        mouse::released(&mut g, remove.center(), MouseButton::Left);
        assert!(g.app.focus.draft(target).attachments.is_empty());
        assert_eq!(g.app.focus.draft(target).area.text(), "inline draft");
        g.pointer = None;
        g.app.stack_zoom = false;
        frame(&mut g);
        click(&mut g, layout(SessionsView::Grid));
        assert!(!g.layout.full_width && g.layout.shows_content(target));

        // A project's tab row carries a toggle of its own, without a second toolbar.
        let key = g.app.tile_groups().into_iter().find(|(key, ..)| g.app.tile_ids(Some(key)).len() > 1).unwrap().0;
        assert!(g.app.show_project_tiles(&key, None));
        frame(&mut g);
        let icon = project_toggle(&g);
        assert!(g.layout.strip.contains(icon.center()));
        assert_eq!(g.layout.body.y, g.layout.strip.bottom());
        click(&mut g, |a| matches!(a, Action::SessionLayout { full_width: true }));
        assert!(g.layout.full_width);
        assert_eq!(project_toggle(&g), icon);
    }

    #[test]
    fn tiles_that_touch_share_a_side() {
        let a = Cells { x: 0, y: 0, width: 10, height: 10 };
        let b = Cells { x: 10, y: 0, width: 10, height: 5 };
        let c = Cells { x: 10, y: 5, width: 10, height: 5 };
        let d = Cells { x: 21, y: 0, width: 5, height: 10 };
        let all = [(1, a), (2, b), (3, c), (4, d)];
        let (joined, dividers) = tile_edges(&all, &HashMap::new(), true);
        assert!(dividers.is_empty());
        assert_eq!(joined[0], Joined { right: true, ..Default::default() });
        assert_eq!(joined[1], Joined { left: true, bottom: true, ..Default::default() });
        assert_eq!(joined[2], Joined { left: true, top: true, ..Default::default() });
        assert!(!joined[3].any());
        let (separate, dividers) = tile_edges(&all, &HashMap::from([(1, 0), (2, 1), (3, 1)]), true);
        assert!(!separate[0].any() && !separate[1].left && separate[1].bottom);
        assert_eq!(dividers, [Cells::new(10, 0, 0, 5), Cells::new(10, 5, 0, 5)]);
        // square where it meets a neighbour, rounded elsewhere
        let k = joined[1].corners(8.0);
        assert_eq!((k.tl, k.tr, k.br, k.bl), (0.0, 8.0, 0.0, 0.0));
    }
}
