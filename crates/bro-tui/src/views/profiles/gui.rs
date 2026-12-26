//! The profiles view in the desktop app: a tile for each kind of account to add, then every account bro has with
//! whose it is and what can be done with it, and the open card (name it, finish in the browser, whose account came
//! back, remove) over them. It draws [`ProfilesView`]'s own state; clicks do what its keys do.
//!
//! Also home to the few pieces the setup and quick install pages share with it: key buttons and keycaps, the
//! page column and title, page cards, the focus outline, the hint row.

use super::{Do, Form, GOOGLE_RISK, Mode, OTHER_ACCOUNT, Pending, ProfilesView, service, status_line, twins, waiting, who_service};
use crate::app::gui::actions::Action;
use crate::app::gui::kit::brand::{self, Mark};
use crate::app::gui::kit::widgets::Kind;
use crate::app::gui::kit::{Cursor, Style, Tokens, Ui, radius, size, weight, widgets};
use crate::pane::{Cx, Pane};
use crate::services::sign_in::{Phase, Who};
use bro_core::Harness;
use bro_core::profiles::{Profile, ProfileKind, suggest_name};
use bro_gfx::text::Align;
use bro_gfx::{Color, Corners, Fill, Point, Quad, Rect};
use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
use std::path::PathBuf;

/// The page behind everything: takes clicks, does nothing.
const BG: usize = 0;
/// What each target does, by its number.
const DOES: [(usize, Do); 17] = [
    (1, Do::Add(ProfileKind::ClaudeAccount)),
    (2, Do::Add(ProfileKind::CodexProfile)),
    (3, Do::Google),
    (4, Do::Add(ProfileKind::GeminiApi)),
    (5, Do::Start),
    (6, Do::SignIn),
    (7, Do::EditKey),
    (8, Do::Remove),
    (9, Do::Reload),
    (10, Do::Go),
    (11, Do::Back),
    (12, Do::Copy),
    (13, Do::Open),
    (14, Do::Terminal),
    (15, Do::KeyPage),
    (16, Do::Field(true)),
    (17, Do::Field(false)),
];
/// A row, and the sign-in button on one.
const ROW: usize = 1000;
const ROW_SIGN_IN: usize = 100_000;

fn target(d: Do) -> usize {
    DOES.iter().find(|(_, x)| *x == d).map_or(BG, |(n, _)| *n)
}

/// A login row (two lines), and the list's inner padding.
const ROW_H: f32 = 52.0;
const PAD: f32 = 4.0;
/// An account tile.
const TILE_H: f32 = 60.0;
/// A small button's height (in a row, in a card's body).
const SMALL_H: f32 = 28.0;

const LOGIN_ICON: &str = "\u{F0342}";
const TRASH: &str = "\u{F09E7}";
const REFRESH: &str = "\u{F0450}";
const FOLDER: &str = "\u{F0256}";
const ALERT: &str = "\u{F002A}";
const CHECK: &str = "\u{F012C}";
const CHECK_CIRCLE: &str = "\u{F05E0}";
const PLAY: &str = "\u{F040A}";
const KEY: &str = "\u{F0306}";
const COPY: &str = "\u{F018F}";
const OPEN: &str = "\u{F03CC}";
const CONSOLE: &str = "\u{F018D}";
/// not logged in: a quiet account outline
const LOGGED_OUT: &str = "\u{F0BE7}";

/// A standard control's height (WinUI's 32).
pub(crate) const BUTTON_H: f32 = 32.0;
/// A page title's size (WinUI's subtitle).
pub(crate) const TITLE: f32 = 20.0;

/// The accounts to add: what it is, what comes with it, its key.
const ADD: [(ProfileKind, &str, &str, &str); 4] = [
    (ProfileKind::ClaudeAccount, "Claude", "Pro, Max or Team", "a"),
    (ProfileKind::CodexProfile, "ChatGPT", "Runs Codex", "c"),
    (ProfileKind::GeminiSubscription, "Google AI", "Pro or Ultra", "s"),
    (ProfileKind::GeminiApi, "Gemini", "API key", "g"),
];

fn mark_of(kind: ProfileKind) -> Mark {
    match kind {
        ProfileKind::GeminiApi | ProfileKind::GeminiSubscription => brand::provider("gemini").unwrap(),
        ProfileKind::CodexLocal | ProfileKind::CodexProfile => brand::harness(Harness::Codex),
        ProfileKind::ClaudeLocal | ProfileKind::ClaudeAccount => brand::harness(Harness::Claude),
    }
}

fn who_mark(who: &Who) -> Mark {
    match who {
        Who::New(kind, _) => mark_of(*kind),
        Who::Again(p) => mark_of(p.kind),
        Who::Google => mark_of(ProfileKind::GeminiSubscription),
    }
}

/// Draw the view inside its card (`area`: the card's content).
pub(crate) fn draw(v: &mut ProfilesView, ui: &mut Ui, area: Rect, cx: &mut Cx) -> bool {
    let t = ui.t;
    let id = cx.id;
    // the window only ticks panes while nothing animates, and a card that waits shows a spinner: look for what it
    // waits for here too (the tick's own `poll`, which only takes a finished result)
    v.poll(cx);
    ui.hit_with(area, Action::View(id, BG), Cursor::Default);
    if area.w < 240.0 || area.h < 220.0 {
        ui.label_in(area.inset(12.0), "Enlarge this pane to manage profiles", Style::new(size::BODY, weight::MEDIUM, t.muted), Align::Center);
        return true;
    }
    let col = page(area, 880.0);
    let (profiles, why) = {
        let st = cx.svc.state();
        (st.profiles.ready().cloned(), st.profiles.why())
    };
    // a card open over the page has the clicks
    let modal = !matches!(v.mode, Mode::List) || v.pending.is_some();
    let live = move |d: Do| (!modal).then_some(Action::View(id, target(d)));

    // ---- title, reload (just its mark and key when the pane is narrow)
    let reload = if col.w >= 360.0 { "Reload" } else { "" };
    let rw = key_button_width(ui, Some(REFRESH), reload, Some("r"));
    let rr = Rect::new(col.right() - rw, col.y - 2.0, rw, BUTTON_H);
    // just the mark: its name on hover
    if key_button(ui, rr, Some(REFRESH), reload, Some("r"), Kind::Ghost, live(Do::Reload)) > 0.5 && reload.is_empty() {
        widgets::tooltip(ui, rr, "Reload");
    }
    let head_h = page_title(ui, Point::new(col.x, col.y), "Profiles", None, col.w - rw - 12.0);

    // ---- what can be added: a tile each, four across or two by two
    let mut y = col.y + head_h + 20.0;
    widgets::section(ui, Rect::new(col.x, y, col.w, 18.0), "Add an account");
    y += 18.0 + 8.0;
    let across = if col.w >= 640.0 { 4 } else { 2 };
    let gap = 10.0;
    let tw = (col.w - gap * (across - 1) as f32) / across as f32;
    for (i, (kind, name, sub, key)) in ADD.iter().enumerate() {
        let r = Rect::new(col.x + (i % across) as f32 * (tw + gap), y + (i / across) as f32 * (TILE_H + gap), tw, TILE_H);
        let act = if *kind == ProfileKind::GeminiSubscription { Do::Google } else { Do::Add(*kind) };
        tile(ui, r, mark_of(*kind), name, sub, key, live(act));
    }
    y += ADD.len().div_ceil(across) as f32 * (TILE_H + gap) - gap + 24.0;

    // ---- the accounts: a card of rows
    widgets::section(ui, Rect::new(col.x, y, col.w, 18.0), "Your accounts");
    let list_y = y + 18.0 + 8.0;
    let hints_y = col.bottom() - 18.0;
    let room = (hints_y - 18.0 - 18.0 - 16.0 - list_y).max(ROW_H + 2.0 * PAD);
    if let Some(ps) = &profiles {
        v.rows = (((room - 2.0 * PAD) / ROW_H).floor() as usize).max(1);
        v.sync_selection(ps);
    }
    let mut below = list_y;
    match &profiles {
        None => {
            let st = Style::new(size::BODY, weight::MEDIUM, t.muted);
            ui.label(Point::new(col.x + 2.0, list_y + 6.0), &why, st);
            below = list_y + 30.0;
        }
        Some(ps) if !ps.is_empty() => {
            let shown = ps.len().saturating_sub(v.scroll).min(v.rows);
            let list = Rect::new(col.x, list_y, col.w, shown as f32 * ROW_H + 2.0 * PAD);
            page_card(ui, list);
            ui.clip(list, radius::OVERLAY);
            for (row, (i, p)) in ps.iter().enumerate().skip(v.scroll).take(v.rows).enumerate() {
                let r = Rect::new(list.x + PAD, list.y + PAD + row as f32 * ROW_H, list.w - 2.0 * PAD, ROW_H);
                // the fill stops a pixel short of its neighbours, as WinUI's list items
                let fill = Rect::new(r.x, r.y + 1.0, r.w, r.h - 2.0);
                let on = i == v.sel;
                if modal {
                    if on {
                        ui.round(fill, radius::CONTROL, t.selected);
                    }
                } else {
                    ui.hit(r, Action::View(id, ROW + i));
                    widgets::row(ui, fill, ("profile", id, &p.id), on, Action::View(id, ROW + i));
                }
                let left = row_actions(ui, r, p, on, (!modal).then_some((id, i)));
                profile_row(ui, Rect::new(r.x, r.y, left - r.x, r.h), p, on);
            }
            ui.unclip();
            if ps.len() > v.rows {
                let content = ps.len() as f32 * ROW_H;
                widgets::scrollbar(ui, list.inset(2.0), content, v.rows as f32 * ROW_H, v.scroll as f32 * ROW_H, 1.0);
            }
            below = list.bottom();
        }
        Some(_) => {}
    }

    // ---- the selected account's folder
    let selected = profiles.as_ref().and_then(|ps| ps.get(v.sel));
    if let Some(p) = selected {
        let fy = below + 14.0;
        ui.icon(Rect::new(col.x + 2.0, fy, 16.0, 18.0), FOLDER, size::BODY, t.faint);
        let chars = ((col.w - 26.0) / 7.0).max(12.0) as usize;
        let pb = ui.line(&crate::util::short_path(&p.dir, chars), Style::mono(size::SMALL, t.faint), Some(col.w - 26.0));
        ui.draw(&pb, Point::new(col.x + 26.0, fy + (18.0 - pb.h) / 2.0));
    }

    // ---- the keys, quietly
    let enter = if selected.is_some_and(|p| p.authenticated) { "start session" } else { "sign in" };
    hints(ui, Point::new(col.x, hints_y), col.w, &[("↑↓", "select"), ("enter", enter), ("del", "remove"), ("r", "reload")]);

    // ---- the open card
    let open = modal && !matches!((&v.pending, &v.mode), (Some(Pending::Terminal(..)), _));
    let k = ui.ease(("profiles-card", id), if open { 1.0 } else { 0.0 }, 140.0);
    if open {
        let prev = ui.layer();
        let veil = area.outset(6.0);
        ui.fill(veil, t.scrim.fade(0.66 * k));
        ui.hit_with(veil, Action::View(id, BG), Cursor::Default);
        // centred over the list (over the whole pane when it's narrow), a third of the way down
        let over = if col.w >= 520.0 { Rect::new(col.x, area.y, col.w, area.h) } else { area };
        match (&v.pending, &v.mode) {
            (Some(Pending::Remove(pid, _)), _) => {
                let dir = profiles.as_ref().and_then(|ps| ps.iter().find(|p| &p.id == pid)).map(|p| p.dir.clone());
                remove_card(ui, over, id, pid, dir.as_ref(), true, k);
            }
            (None, Mode::Confirm(p)) => remove_card(ui, over, id, &p.id, Some(&p.dir), false, k),
            _ => {
                let sheet = sheet_for(v, cx, profiles.as_deref().unwrap_or_default(), t);
                draw_sheet(ui, over, id, &sheet, k);
            }
        }
        ui.set_layer(prev);
    }
    true
}

/// One kind of account to add: its logo, what it's called, what it takes.
fn tile(ui: &mut Ui, r: Rect, mark: Mark, name: &str, sub: &str, key: &str, act: Option<Action>) {
    let t = ui.t;
    let hot = if act.is_some() { ui.hover_amount(("account-tile", name), r) } else { 0.0 };
    let down = ui.pressing && hot > 0.5;
    page_card(ui, r);
    if hot > 0.0 {
        ui.round(r, radius::OVERLAY, t.text.with_alpha(if down { 0.03 } else { 0.05 * hot }));
        ui.outline(r, radius::OVERLAY, 1.0, t.stroke.mix(t.accent.with_alpha(0.7), hot));
    }
    // a narrow tile keeps its words whole with a smaller logo, set closer
    let (pad, logo) = if r.w < 170.0 { (10.0, 20.0) } else { (14.0, 24.0) };
    ui.mark(mark, Rect::new(r.x + pad, r.y + (r.h - logo) / 2.0, logo, logo), logo, None);
    let x = r.x + 2.0 * pad + logo - 2.0;
    // the key goes before the words do
    let words = Style::new(size::BODY, weight::SEMIBOLD, t.text);
    let small = Style::new(size::SMALL, weight::REGULAR, t.muted);
    let need = ui.measure(name, words).max(ui.measure(sub, small));
    let kw = keys_width(ui, key);
    let keyed = x + need + 10.0 + kw + 12.0 <= r.right();
    let room = (if keyed { r.right() - 12.0 - kw - 8.0 } else { r.right() - 8.0 } - x).max(10.0);
    let a = ui.line(name, words, Some(room));
    let b = ui.line(sub, small, Some(room));
    let top = r.y + (r.h - a.h - b.h - 1.0) / 2.0;
    ui.draw(&a, Point::new(x, top));
    ui.draw(&b, Point::new(x, top + a.h + 1.0));
    if keyed {
        keys(ui, Point::new(r.right() - 12.0 - kw, r.y + (r.h - 18.0) / 2.0), key, None, 1.0);
    }
    if let Some(act) = act {
        ui.hit(r, act);
    }
}

/// What a row offers, at its right end: signing in when it's signed out, and for the selected one starting a
/// session, signing in again (or a new key) and removing it. Returns where the row's own words have to stop.
fn row_actions(ui: &mut Ui, r: Rect, p: &Profile, on: bool, live: Option<(u64, usize)>) -> f32 {
    let t = ui.t;
    let act = |d: Do| live.map(|(id, _)| Action::View(id, target(d)));
    let mut items: Vec<(&str, &str, Option<&str>, Kind, Option<Action>)> = vec![];
    let key_kept_here = p.is_gemini_api() && p.is_local();
    if on && p.authenticated {
        items.push((PLAY, "Start session", None, Kind::Secondary, act(Do::Start)));
    }
    if !p.authenticated {
        let go = live.map(|(id, i)| Action::View(id, ROW_SIGN_IN + i));
        let label = if p.is_gemini_api() { "Add key" } else { "Sign in" };
        items.push((if p.is_gemini_api() { KEY } else { LOGIN_ICON }, label, None, if on { Kind::Primary } else { Kind::Secondary }, go));
    } else if on && p.is_gemini_api() && !key_kept_here {
        items.push((KEY, "New key", Some("e"), Kind::Ghost, act(Do::EditKey)));
    } else if on && !key_kept_here {
        items.push((LOGIN_ICON, "Sign in again", Some("l"), Kind::Ghost, act(Do::SignIn)));
    }
    if on && !p.is_local() {
        items.push((TRASH, "", Some("d"), Kind::Ghost, act(Do::Remove)));
    }
    let need = |ui: &mut Ui, words: bool| items.iter().map(|(icon, label, _, _, _)| key_button_width(ui, Some(*icon), if words { *label } else { "" }, None) + 4.0).sum::<f32>();
    // the words go before the account's own name does
    let words = need(ui, true) + 260.0 <= r.w;
    let mut x = r.right() - 8.0;
    for (icon, label, key, kind, act) in items.into_iter().rev() {
        let shown = if words { label } else { "" };
        let w = key_button_width(ui, Some(icon), shown, None);
        let b = Rect::new(x - w, r.y + (r.h - SMALL_H) / 2.0, w, SMALL_H);
        let ink = (icon == TRASH).then(|| t.muted);
        let hot = key_button_ink(ui, b, Some(icon), shown, None, kind, ink, act);
        if hot > 0.5 && (shown.is_empty() || key.is_some()) {
            let name = if label.is_empty() { "Remove" } else { label };
            widgets::tooltip(ui, b, &key.map_or(name.to_string(), |k| format!("{name} · {k}")));
        }
        x -= w + 4.0;
    }
    x
}

/// One login: its agent's logo, its id (and "this computer"), then whether it's signed in (a check, or a quiet
/// outline) and whose it is.
fn profile_row(ui: &mut Ui, r: Rect, p: &Profile, on: bool) {
    let t = ui.t;
    let logo = Rect::new(r.x + 12.0, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0);
    ui.mark(mark_of(p.kind), logo, 20.0, None);
    let x = logo.right() + 14.0;
    let id_st = Style::new(size::BODY, weight::SEMIBOLD, if on { t.text } else { t.text.mix(t.muted, 0.12) });
    let room = r.right() - 12.0 - x;
    let id_w = ui.measure(&p.id, id_st);
    // "this computer" sits beside the id, or joins the line under it when the row is narrow
    let pill_w = if p.is_local() { widgets::pill_width(ui, "this computer") + 8.0 } else { 0.0 };
    let tag_beside = p.is_local() && id_w + pill_w <= room;
    let idb = ui.line(&p.id, id_st, Some(room.max(30.0)));
    let top = r.y + (r.h - idb.h - 2.0 - 16.0) / 2.0;
    ui.draw(&idb, Point::new(x, top));
    if tag_beside {
        widgets::pill(ui, Point::new(x + idb.w + 8.0, top + (idb.h - 16.0) / 2.0), 16.0, "this computer", t.muted, tag_fill(t));
    }
    let y2 = top + idb.h + 2.0;
    let status = status_line(p);
    let status = if p.is_local() && !tag_beside { format!("{status} · this computer") } else { status };
    let (glyph, gc) = if p.authenticated { (CHECK, t.good) } else { (LOGGED_OUT, t.muted) };
    ui.icon(Rect::new(x - 1.0, y2, 14.0, 16.0), glyph, size::SMALL, gc);
    let st = Style::new(size::SMALL, weight::REGULAR, t.muted);
    ui.label_in(Rect::new(x + 17.0, y2, (r.right() - x - 28.0).max(10.0), 16.0), &status, st, Align::Left);
}

/// A neutral tag's fill ("this computer").
fn tag_fill(t: &Tokens) -> Color {
    t.text.with_alpha(if t.light { 0.07 } else { 0.08 })
}

// ------------------------------------------------------------------ the card

/// A piece of a card's body.
enum Part {
    Text(String, Color),
    /// a labelled field; `does`: clicking it
    Field { label: &'static str, value: String, hint: String, focused: bool, does: Do },
    /// a spinner and what's being waited for
    Wait(String),
    /// an account: its logo, its id, whose it is
    Account { mark: Mark, id: String, line: String },
    /// quiet buttons: icon, label, key
    Links(Vec<(&'static str, &'static str, Option<&'static str>, Do)>),
}

/// A card: its title (with a logo or a sign before it), body and buttons.
struct Sheet {
    mark: Option<Mark>,
    sign: Option<(&'static str, Color)>,
    title: String,
    parts: Vec<Part>,
    buttons: Vec<Btn<'static>>,
}

fn go(label: &'static str) -> Btn<'static> {
    Btn { icon: None, label, key: "enter", kind: Kind::Primary, n: target(Do::Go) }
}

fn back(label: &'static str) -> Btn<'static> {
    Btn { icon: None, label, key: "esc", kind: Kind::Secondary, n: target(Do::Back) }
}

/// The card for what the page is doing.
fn sheet_for(v: &ProfilesView, cx: &Cx, profiles: &[Profile], t: &Tokens) -> Sheet {
    if let Some(Pending::Key(form, _)) = &v.pending {
        let mut sheet = form_sheet(v, form, cx, profiles, t, false);
        sheet.parts.retain(|p| matches!(p, Part::Field { .. }));
        sheet.parts.push(Part::Wait("Checking the key…".into()));
        sheet.buttons.clear();
        return sheet;
    }
    match &v.mode {
        Mode::Add(form) => form_sheet(v, form, cx, profiles, t, cx.focused),
        Mode::Google => Sheet {
            mark: Some(mark_of(ProfileKind::GeminiSubscription)),
            sign: None,
            title: "Connect Google AI".into(),
            parts: vec![Part::Text(GOOGLE_RISK.into(), t.text.mix(t.muted, 0.35))],
            buttons: vec![go("Open Google sign-in"), back("Cancel")],
        },
        Mode::SignIn { who, flow, code } => {
            let phase = flow.phase();
            let mut parts = vec![Part::Wait(waiting(&phase))];
            let mut buttons = vec![];
            if let Phase::Browser(link) = &phase {
                if link.gives_code {
                    parts.push(Part::Field { label: "Code from the page", value: code.clone(), hint: "Paste it here".into(), focused: cx.focused, does: Do::Field(false) });
                    buttons.push(go("Continue"));
                }
                // there's no letting the letters act while they're typed into the code
                let key = |k| (!link.gives_code).then_some(k);
                parts.push(Part::Text(OTHER_ACCOUNT.into(), t.muted));
                parts.push(Part::Links(vec![(COPY, "Copy link", key("c"), Do::Copy), (OPEN, "Open again", key("o"), Do::Open)]));
            }
            buttons.push(back("Cancel"));
            Sheet { mark: Some(who_mark(who)), sign: None, title: format!("Sign in to {}", who_service(who)), parts, buttons }
        }
        Mode::Failed { who, why } => Sheet {
            mark: None,
            sign: Some((ALERT, t.danger)),
            title: format!("Couldn't sign in to {}", who_service(who)),
            parts: vec![Part::Text(why.clone(), t.text.mix(t.muted, 0.35)), Part::Links(vec![(CONSOLE, "Use a terminal", Some("t"), Do::Terminal)])],
            buttons: vec![go("Try again"), back("Close")],
        },
        Mode::Done { profile, same_as } => {
            let account = Part::Account { mark: mark_of(profile.kind), id: profile.id.clone(), line: status_line(profile) };
            match same_as {
                Some(other) => Sheet {
                    mark: None,
                    sign: Some((ALERT, t.warn)),
                    title: "That account is already here".into(),
                    parts: vec![Part::Text(twins(profile, other), t.text.mix(t.muted, 0.35)), account],
                    buttons: vec![go("Use a different account"), back("Keep both")],
                },
                None => Sheet {
                    mark: None,
                    sign: Some((CHECK_CIRCLE, t.good)),
                    title: if profile.is_gemini_api() { "Key saved" } else { "You're signed in" }.into(),
                    parts: vec![account],
                    buttons: vec![go("Start a session"), back("Done")],
                },
            }
        }
        Mode::List | Mode::Confirm(_) => Sheet { mark: None, sign: None, title: String::new(), parts: vec![], buttons: vec![] },
    }
}

/// The card for a new account, or a new key.
fn form_sheet(v: &ProfilesView, form: &Form, cx: &Cx, profiles: &[Profile], t: &Tokens, focused: bool) -> Sheet {
    let gemini = form.kind == ProfileKind::GeminiApi;
    let mut parts = vec![];
    if gemini {
        let masked = "•".repeat(form.key.chars().count().min(48));
        let hint = if v.key_here { "Empty uses the key on this computer" } else { "Paste your key" };
        parts.push(Part::Field { label: "API key", value: masked, hint: hint.into(), focused: focused && !form.on_name, does: Do::Field(false) });
    }
    if !form.existing {
        parts.push(Part::Field { label: "Name", value: form.name.clone(), hint: suggest_name(form.kind, profiles), focused: focused && form.on_name, does: Do::Field(true) });
    }
    if let Some(e) = v.error.clone().or_else(|| v.problem(form, cx)) {
        parts.push(Part::Text(e, t.danger));
    } else if let Some(h) = v.missing {
        parts.push(Part::Text(format!("{} isn't installed yet. Bro installs it, then signs you in.", bro_core::agent_install::display_name(h)), t.muted));
    }
    if gemini {
        parts.push(Part::Links(vec![(OPEN, "Get a key", None, Do::KeyPage)]));
    }
    let title = match form.kind {
        ProfileKind::GeminiApi if form.existing => format!("New key for {}", form.name),
        ProfileKind::GeminiApi => "Add a Gemini API key".into(),
        kind => format!("Add a {} account", service(kind)),
    };
    let main = if gemini { "Save key" } else if v.missing.is_some() { "Install and sign in" } else { "Sign in" };
    Sheet { mark: Some(mark_of(form.kind)), sign: None, title, parts, buttons: vec![go(main), back("Cancel")] }
}

const LABEL_H: f32 = 20.0;
const ACCOUNT_H: f32 = 56.0;

/// Draw `sheet` over `area`: the body top to bottom, the buttons on their band.
fn draw_sheet(ui: &mut Ui, area: Rect, id: u64, sheet: &Sheet, k: f32) {
    let t = ui.t;
    let w = 460.0f32.min(area.w - 24.0);
    let inner = w - 48.0;
    let small = |c: Color| Style::new(size::SMALL, weight::REGULAR, c);
    let heights: Vec<f32> = sheet
        .parts
        .iter()
        .map(|p| match p {
            Part::Text(text, c) => ui.para(text, small(*c), inner, Some(6)).h,
            Part::Field { .. } => LABEL_H + BUTTON_H,
            Part::Wait(_) => 24.0,
            Part::Account { .. } => ACCOUNT_H,
            Part::Links(_) => SMALL_H,
        })
        .collect();
    let gap = 14.0;
    let body: f32 = heights.iter().map(|h| h + gap).sum();
    let fit = fit_buttons(ui, inner, &sheet.buttons);
    let foot_h = if sheet.buttons.is_empty() { 0.0 } else { 20.0 + fit.height(sheet.buttons.len()) + 20.0 };
    let lead = if sheet.mark.is_some() || sheet.sign.is_some() { 32.0 } else { 0.0 };
    let title = ui.para(&sheet.title, Style::new(TITLE, weight::SEMIBOLD, t.text), inner - lead, Some(2));
    let h = 24.0 + title.h + 16.0 + body - gap + 24.0 + foot_h;
    // a card that grows or shrinks from one step to the next glides there
    let h = ui.ease(("profiles-card-h", id), h, 160.0);
    let r = Rect::new(area.x + (area.w - w) / 2.0, area.y + (area.h * 0.38 - h / 2.0).max(16.0) + (1.0 - k) * 8.0, w, h);
    if foot_h > 0.0 {
        dialog(ui, r, foot_h);
    } else {
        widgets::card(ui, r, radius::OVERLAY);
    }
    ui.hit_with(r, Action::View(id, BG), Cursor::Default);
    ui.clip(r, radius::OVERLAY);
    let x = r.x + 24.0;
    let mut y = r.y + 24.0;
    let first = Rect::new(x, y + ((TITLE * 1.42).round() - 22.0) / 2.0, 22.0, 22.0);
    if let Some(mark) = sheet.mark {
        ui.mark(mark, first, 22.0, None);
    } else if let Some((glyph, c)) = sheet.sign {
        ui.icon(first, glyph, TITLE + 2.0, c);
    }
    ui.draw(&title, Point::new(x + lead, y));
    y += title.h + 16.0;
    for (part, h) in sheet.parts.iter().zip(&heights) {
        match part {
            Part::Text(text, c) => {
                let b = ui.para(text, small(*c), inner, Some(6));
                ui.draw(&b, Point::new(x, y));
            }
            Part::Field { label, value, hint, focused, does } => {
                ui.label_in(Rect::new(x, y, inner, LABEL_H - 4.0), label, Style::new(size::SMALL, weight::MEDIUM, t.muted), Align::Left);
                widgets::field(ui, Rect::new(x, y + LABEL_H, inner, BUTTON_H), value, focused.then_some(value.len()), hint, *focused, Action::View(id, target(*does)));
            }
            Part::Wait(what) => {
                ui.spinner(Point::new(x + 10.0, y + h / 2.0), 6.0, 1.8, t.accent);
                ui.label_in(Rect::new(x + lead.max(28.0), y, inner - lead.max(28.0), *h), what, Style::new(size::BODY, weight::MEDIUM, t.text), Align::Left);
            }
            Part::Account { mark, id: pid, line } => {
                let well = Rect::new(x, y, inner, *h);
                ui.panel(well, radius::CONTROL, t.sunken, t.hairline);
                ui.mark(*mark, Rect::new(well.x + 14.0, well.y + (h - 22.0) / 2.0, 22.0, 22.0), 22.0, None);
                let tx = well.x + 14.0 + 22.0 + 12.0;
                let room = well.right() - 12.0 - tx;
                let a = ui.line(pid, Style::new(size::BODY, weight::SEMIBOLD, t.text), Some(room));
                let b = ui.line(line, small(t.muted), Some(room));
                let top = well.y + (h - a.h - b.h - 1.0) / 2.0;
                ui.draw(&a, Point::new(tx, top));
                ui.draw(&b, Point::new(tx, top + a.h + 1.0));
            }
            Part::Links(links) => {
                let mut lx = x;
                for (icon, label, key, does) in links {
                    let bw = key_button_width(ui, Some(*icon), label, *key);
                    key_button(ui, Rect::new(lx, y, bw, *h), Some(*icon), label, *key, Kind::Secondary, Some(Action::View(id, target(*does))));
                    lx += bw + 8.0;
                }
            }
        }
        y += h + gap;
    }
    if foot_h > 0.0 {
        let bh = fit.height(sheet.buttons.len());
        draw_buttons(ui, Rect::new(x, r.bottom() - 20.0 - bh, inner, bh), &sheet.buttons, fit, id);
    }
    ui.unclip();
}

/// The dialog that names exactly what removing a profile deletes.
fn remove_card(ui: &mut Ui, area: Rect, id: u64, pid: &str, dir: Option<&PathBuf>, saving: bool, k: f32) {
    let t = ui.t;
    let w = 480.0f32.min(area.w - 24.0);
    let inner = w - 48.0;
    // the alert, then the words beside it
    let text_x = 30.0;
    let title = ui.para(&format!("Remove {pid}?"), Style::new(TITLE, weight::SEMIBOLD, t.text), inner - text_x, Some(2));
    let detail = ui.para(if pid.starts_with("gemini:") { "Deletes this profile and its saved key. Usage history stays on this computer." } else { "Deletes login, settings and saved sessions." }, Style::new(size::BODY, weight::REGULAR, t.muted), inner - text_x, Some(2));
    let path = dir.map(|d| ui.para(&d.display().to_string(), Style::mono(size::SMALL, t.muted), inner - 44.0, Some(3)));
    let well_h = path.as_ref().map_or(0.0, |p| p.h + 16.0);
    let buttons = [Btn { icon: Some(TRASH), label: "Remove", key: "y", kind: Kind::Danger, n: target(Do::Go) }, Btn { icon: None, label: "Cancel", key: "esc", kind: Kind::Secondary, n: target(Do::Back) }];
    let fit = fit_buttons(ui, inner, &buttons);
    let foot_h = 24.0 + fit.height(2) + 24.0;
    let h = 24.0 + title.h + 4.0 + detail.h + if path.is_some() { 16.0 + well_h } else { 0.0 } + 24.0 + foot_h;
    let r = Rect::new(area.x + (area.w - w) / 2.0, area.y + (area.h * 0.34 - h / 2.0).max(16.0) + (1.0 - k) * 8.0, w, h);
    dialog(ui, r, foot_h);
    ui.hit_with(r, Action::View(id, BG), Cursor::Default);
    let x = r.x + 24.0;
    let mut y = r.y + 24.0;
    // centred on the title's first line
    let first = (TITLE * 1.42).round();
    ui.icon(Rect::new(x, y + (first - 20.0) / 2.0, 20.0, 20.0), ALERT, size::HEADING + 2.0, t.danger);
    ui.draw(&title, Point::new(x + text_x, y));
    ui.draw(&detail, Point::new(x + text_x, y + title.h + 4.0));
    y += title.h + 4.0 + detail.h + 16.0;
    if let Some(p) = &path {
        let well = Rect::new(x, y, inner, p.h + 16.0);
        ui.panel(well, radius::CONTROL, t.sunken, t.hairline);
        ui.icon(Rect::new(well.x + 10.0, well.y + 8.0, 16.0, 17.0), FOLDER, size::BODY, t.muted);
        ui.draw(p, Point::new(well.x + 34.0, well.y + 8.0));
    }
    let actions = Rect::new(x, r.bottom() - 24.0 - fit.height(2), inner, fit.height(2));
    if saving {
        removing_note(ui, actions.right(), actions.bottom() - BUTTON_H / 2.0);
        return;
    }
    draw_buttons(ui, actions, &buttons, fit, id);
}

/// A card's button.
struct Btn<'a> {
    icon: Option<&'a str>,
    label: &'a str,
    key: &'a str,
    kind: Kind,
    n: usize,
}

/// How a card's buttons fit its width: side by side with their keys, side by side without, or stacked.
#[derive(Clone, Copy, PartialEq)]
enum Fit {
    Keys,
    Plain,
    Stacked,
}

impl Fit {
    fn height(self, buttons: usize) -> f32 {
        if self == Fit::Stacked { BUTTON_H * buttons as f32 + 8.0 * buttons.saturating_sub(1) as f32 } else { BUTTON_H }
    }
}

/// Side by side, a card's buttons share its width equally (as WinUI's ContentDialog); one alone takes a half.
fn fit_buttons(ui: &mut Ui, inner: f32, buttons: &[Btn]) -> Fit {
    let half = (inner - 8.0) / 2.0;
    let mut widest = |keys: bool| buttons.iter().map(|b| key_button_width(ui, b.icon, b.label, keys.then_some(b.key))).fold(0.0, f32::max);
    if widest(true) <= half {
        Fit::Keys
    } else if widest(false) <= half {
        Fit::Plain
    } else {
        Fit::Stacked
    }
}

/// A card's buttons in `r`: the first (the primary) on the left, or on top when stacked; one alone on the right.
fn draw_buttons(ui: &mut Ui, r: Rect, buttons: &[Btn], fit: Fit, id: u64) {
    for (k, b) in buttons.iter().enumerate() {
        let key = (fit == Fit::Keys).then_some(b.key);
        let br = if fit == Fit::Stacked {
            Rect::new(r.x, r.y + k as f32 * (BUTTON_H + 8.0), r.w, BUTTON_H)
        } else {
            let w = (r.w - 8.0) / 2.0;
            let at = if buttons.len() == 1 { 1 } else { k };
            Rect::new(r.x + at as f32 * (w + 8.0), r.y, w, BUTTON_H)
        };
        key_button(ui, br, b.icon, b.label, key, b.kind, Some(Action::View(id, b.n)));
    }
}

/// A dialog's card, as WinUI's ContentDialog: the floating card, its buttons on a quieter band (`foot_h` high)
/// under a hairline.
fn dialog(ui: &mut Ui, r: Rect, foot_h: f32) {
    let t = ui.t;
    widgets::card(ui, r, radius::OVERLAY);
    // inside the card's edge, which is a whole number of device pixels
    let edge = ui.scale.round().max(1.0) / ui.scale;
    let foot = Rect::new(r.x + edge, r.bottom() - foot_h, r.w - 2.0 * edge, foot_h - edge);
    ui.round_corners(foot, Corners::bottom(radius::OVERLAY - edge), t.raised.mix(t.bg, if t.light { 0.55 } else { 0.45 }));
    ui.hline(foot.x, foot.y, foot.w, t.hairline);
}

/// "Removing…" with a spinner, right-aligned at (`right`, `mid`).
fn removing_note(ui: &mut Ui, right: f32, mid: f32) {
    let t = ui.t;
    let st = Style::new(size::BODY, weight::MEDIUM, t.muted);
    let b = ui.line("Removing…", st, None);
    ui.draw(&b, Point::new(right - b.w, mid - b.h / 2.0));
    ui.spinner(Point::new(right - b.w - 14.0, mid), 5.0, 1.7, t.accent);
}

/// Target `n` was clicked: what its key does.
pub(crate) fn click(v: &mut ProfilesView, n: usize, _p: Point, _mods: KeyModifiers, _count: u32, cx: &mut Cx) {
    if n >= ROW_SIGN_IN {
        if matches!(v.mode, Mode::List) && v.pending.is_none() {
            v.select(n - ROW_SIGN_IN, cx);
            v.run(Do::SignIn, cx);
        }
    } else if n >= ROW {
        v.select(n - ROW, cx);
    } else if let Some((_, act)) = DOES.iter().find(|(x, _)| *x == n) {
        v.run(*act, cx);
    }
}

/// The wheel moves the selection, as in the terminal UI (only while the list is in charge).
pub(crate) fn wheel(v: &mut ProfilesView, _n: Option<usize>, down: bool, cx: &mut Cx) {
    let kind = if down { MouseEventKind::ScrollDown } else { MouseEventKind::ScrollUp };
    v.mouse(MouseEvent { kind, column: 0, row: 0, modifiers: KeyModifiers::NONE }, ratatui::layout::Rect::default(), cx);
}

// ------------------------------------------------------------------ pieces the view pages share

/// The page column inside a view's area: generous margins, at most `max` wide, left-aligned.
pub(crate) fn page(area: Rect, max: f32) -> Rect {
    let mx = if area.w >= 760.0 {
        32.0
    } else if area.w >= 480.0 {
        24.0
    } else {
        16.0
    };
    let top = if area.h >= 560.0 { 24.0 } else { 16.0 };
    Rect::new(area.x + mx, area.y + top, (area.w - 2.0 * mx).min(max).max(0.0), (area.h - top - 16.0).max(0.0))
}

/// A page's title and the line under it. Returns their height.
pub(crate) fn page_title(ui: &mut Ui, at: Point, title: &str, sub: Option<&str>, max_w: f32) -> f32 {
    let t = ui.t;
    let tb = ui.line(title, Style::new(TITLE, weight::SEMIBOLD, t.text), Some(max_w.max(40.0)));
    ui.draw(&tb, at);
    let mut h = tb.h;
    if let Some(s) = sub {
        let sb = ui.line(s, Style::new(size::BODY, weight::REGULAR, t.muted), Some(max_w.max(40.0)));
        ui.draw(&sb, Point::new(at.x, at.y + h + 2.0));
        h += 2.0 + sb.h;
    }
    h
}

/// A card in a page (a list, a step, the install bar): a step up from the pane it's on, 8px corners and a
/// hairline; no shadow (only floating things cast one).
pub(crate) fn page_card(ui: &mut Ui, r: Rect) {
    let t = ui.t;
    let fill = if t.light { Color::WHITE.mix(t.surface, 0.25) } else { t.surface.mix(t.text, 0.03) };
    ui.glass_panel(r, radius::OVERLAY, fill, t.hairline);
}

/// The terminal UI's key hints for a view, quietly: each key as keycaps and what it does, as many as fit in
/// `max_w`.
pub(crate) fn hints(ui: &mut Ui, at: Point, max_w: f32, items: &[(&str, &str)]) {
    let st = Style::new(size::SMALL, weight::REGULAR, ui.t.faint);
    let mut x = at.x;
    for (key, what) in items {
        let w = keys_width(ui, key);
        let b = ui.line(what, st, None);
        if x + w + 6.0 + b.w > at.x + max_w {
            break;
        }
        keys(ui, Point::new(x, at.y), key, None, 1.0);
        x += w + 6.0;
        ui.draw(&b, Point::new(x, at.y + (18.0 - b.h) / 2.0));
        x += b.w + 16.0;
    }
}

/// Soften where a scrolled list is cut: `r` fades into `bg` toward its top (`top`) or bottom edge, over the
/// text of this layer.
pub(crate) fn edge_fade(ui: &mut Ui, r: Rect, bg: Color, top: bool) {
    let (a, b) = if top { (bg, bg.with_alpha(0.0)) } else { (bg.with_alpha(0.0), bg) };
    let p = ui.px(r);
    ui.scene.top_quad(Quad::new(p, Fill::Vertical(a, b)));
}

/// Keyboard focus on `r` (the selected row when it's a button): a full 1px outline in the accent, just outside
/// it.
pub(crate) fn focus_ring(ui: &mut Ui, r: Rect) {
    ui.outline(r.outset(3.0), radius::CONTROL + 3.0, 1.0, ui.t.accent);
}

/// A key's text: a single character in the terminal font, so `l` reads as a letter.
fn key_style(key: &str, c: Color) -> Style {
    if key.chars().count() == 1 { Style::mono(size::CAPTION, c) } else { Style::new(size::CAPTION, weight::MEDIUM, c) }
}

fn cap_width(ui: &mut Ui, key: &str) -> f32 {
    let st = key_style(key, ui.t.muted);
    (ui.measure(key, st) + 10.0).max(18.0)
}

/// Width [`keys`] takes for `chord`.
pub(crate) fn keys_width(ui: &mut Ui, chord: &str) -> f32 {
    let caps = widgets::chord_keys(chord);
    caps.iter().map(|k| cap_width(ui, k)).sum::<f32>() + 3.0 * caps.len().saturating_sub(1) as f32
}

/// `chord` as keycaps 18 high at `at` (top-left), one per key, as the kit's `kbd` draws them; on a filled
/// button (`on`: its ink) quiet translucent caps instead. `alpha` fades them (a disabled button). Returns the
/// width.
pub(crate) fn keys(ui: &mut Ui, at: Point, chord: &str, on: Option<Color>, alpha: f32) -> f32 {
    let t = ui.t;
    let mut x = at.x;
    for (i, k) in widgets::chord_keys(chord).iter().enumerate() {
        if i > 0 {
            x += 3.0;
        }
        let w = cap_width(ui, k);
        let r = Rect::new(x, at.y, w, 18.0);
        let ink = match on {
            Some(ink) => {
                ui.round(r, radius::CONTROL, ink.with_alpha(0.18 * alpha));
                ink.fade(0.85 * alpha)
            }
            None => {
                ui.panel(r, radius::CONTROL, t.control.fade(alpha), t.stroke.fade(alpha));
                // the heavier bottom edge of a key
                let edge = if t.light { Color::rgba(0.0, 0.0, 0.0, 0.18) } else { Color::rgba(0.0, 0.0, 0.0, 0.45) };
                ui.hline(r.x + 2.0, r.bottom() - ui.hair(), r.w - 4.0, edge.fade(alpha));
                t.muted.fade(alpha)
            }
        };
        let b = ui.line(k, key_style(k, ink), None);
        ui.draw(&b, Point::new(r.x + (w - b.w) / 2.0, r.y + (18.0 - b.h) / 2.0 - 0.5));
        x += w;
    }
    x - at.x
}

/// A key button's padding: left and right, with and without keys (the keycaps sit as far from the edge as from
/// the top).
const PAD_KEYS: (f32, f32) = (12.0, 7.0);
const PAD_PLAIN: (f32, f32) = (14.0, 14.0);
/// An icon's box, and the gaps after it and before the keys.
const ICON_W: f32 = 16.0;
const ICON_GAP: f32 = 8.0;
const KEYS_GAP: f32 = 10.0;

/// Width a [`key_button`] wants.
pub(crate) fn key_button_width(ui: &mut Ui, icon: Option<&str>, label: &str, key: Option<&str>) -> f32 {
    let (l, r) = if key.is_some() { PAD_KEYS } else { PAD_PLAIN };
    let mut w = l + r;
    if icon.is_some() {
        w += ICON_W + if label.is_empty() { 0.0 } else { ICON_GAP };
    }
    if !label.is_empty() {
        w += ui.measure(label, Style::new(size::BODY, weight::MEDIUM, ui.t.text));
    }
    if let Some(k) = key {
        w += KEYS_GAP + keys_width(ui, k);
    }
    w
}

/// A button (WinUI's: 4px corners; accent, standard with its edge, or subtle) with an optional icon before its
/// label and its key as keycaps after it. No action: drawn faded and takes no clicks. Returns the hover amount.
#[allow(clippy::too_many_arguments)]
pub(crate) fn key_button(ui: &mut Ui, r: Rect, icon: Option<&str>, label: &str, key: Option<&str>, kind: Kind, action: Option<Action>) -> f32 {
    key_button_ink(ui, r, icon, label, key, kind, None, action)
}

/// [`key_button`] with its icon and label in `ink` (a quiet destructive action).
#[allow(clippy::too_many_arguments)]
pub(crate) fn key_button_ink(ui: &mut Ui, r: Rect, icon: Option<&str>, label: &str, key: Option<&str>, kind: Kind, ink: Option<Color>, action: Option<Action>) -> f32 {
    let t = ui.t;
    let enabled = action.is_some();
    let hot = if enabled { ui.hover_amount(("key-button", label, key, r.x as i32, r.y as i32), r) } else { 0.0 };
    let down = enabled && ui.pressing && hot > 0.5;
    let alpha = if enabled { 1.0 } else { 0.4 };
    let base_ink = match kind {
        Kind::Primary => {
            let fill = if down { t.accent.fade(0.8) } else { t.accent.fade(1.0 - 0.1 * hot) };
            ui.round(r, radius::CONTROL, fill.fade(alpha));
            // the accent button's darker lower edge
            let inner = Rect::new(r.x + radius::CONTROL, r.y, (r.w - 2.0 * radius::CONTROL).max(0.0), r.h);
            ui.hline(inner.x, r.bottom() - ui.hair(), inner.w, Color::rgba(0.0, 0.0, 0.0, 0.18 * alpha));
            if down { t.on_accent.fade(0.8) } else { t.on_accent }
        }
        Kind::Danger => {
            let fill = if down { t.bold_fill(t.danger).fade(0.8) } else { t.bold_fill(t.danger).fade(1.0 - 0.1 * hot) };
            ui.round(r, radius::CONTROL, fill.fade(alpha));
            t.on_bold()
        }
        Kind::Secondary => {
            let fill = if down { t.control_pressed } else { t.control.mix(t.control_hover, hot) };
            widgets::control(ui, r, fill.fade(alpha));
            if down { t.muted } else { t.text }
        }
        Kind::Ghost => {
            if hot > 0.0 {
                ui.round(r, radius::CONTROL, t.text.with_alpha(if down { 0.04 } else { 0.06 * hot }));
            }
            t.text.mix(t.muted, 0.3 * (1.0 - hot))
        }
    };
    let ink = ink.unwrap_or(base_ink).fade(alpha);
    let (pad_l, pad_r) = if key.is_some() { PAD_KEYS } else { PAD_PLAIN };
    let keys_w = key.map(|k| keys_width(ui, k));
    let icon_w = icon.map_or(0.0, |_| ICON_W + if label.is_empty() { 0.0 } else { ICON_GAP });
    let keys_room = keys_w.map_or(0.0, |w| KEYS_GAP + w);
    // a button narrower than it wants cuts its label short
    let room = r.w - pad_l - pad_r - icon_w - keys_room;
    let lb = (!label.is_empty()).then(|| ui.line(label, Style::new(size::BODY, weight::MEDIUM, ink), Some(room.max(8.0))));
    let content = icon_w + lb.as_ref().map_or(0.0, |b| b.w) + keys_room;
    let mid = r.y + r.h / 2.0;
    // centred (a dialog's wide buttons), never nearer the edge than the padding
    let mut x = r.x + ((r.w - content) / 2.0).max(pad_l);
    if let Some(g) = icon {
        ui.icon(Rect::new(x, mid - 9.0, ICON_W, 18.0), g, size::TITLE, ink);
        x += icon_w;
    }
    if let Some(b) = &lb {
        ui.draw(b, Point::new(x, mid - b.h / 2.0));
        x += b.w;
    }
    if let Some(k) = key {
        x += KEYS_GAP;
        let on = matches!(kind, Kind::Primary | Kind::Danger).then_some(base_ink);
        keys(ui, Point::new(x, mid - 9.0), k, on, alpha);
    }
    if let Some(a) = action {
        ui.hit(r, a);
    }
    hot
}
