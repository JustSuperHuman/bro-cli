//! Drawing the launcher. One row holds the New / Continue switch and the project the session starts in; then
//! the agents as chips (and ★ orchestrator, gold; on its tab a second row of chips picks its harness); then the
//! providers list on the left (the main ones, the connected ones, and the rest folded away) and, beside it, the
//! launch panel: what will run,
//! the model list when one is needed, permission choices and the Launch button.
//! Narrow screens stack the switches under the list instead.
//!
//! The Create Slop tab ([`super::studio`]) is a list of characters to cast beside the media toolkit, with the
//! agent it runs on above them and the button that starts it below.

use super::studio::StudioFocus;
use super::{AccountKind, Focus, Hit, Item, Launcher, SessionTab};
use crate::theme::{self, Theme};
use crate::ui::{self, fg, muted};
use bro_core::Harness;
use bro_core::launch::Permission;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

/// Draw the launcher filling `area`: the body, where a view pane would go.
pub fn draw(f: &mut Frame, area: Rect, l: &mut Launcher, t: &Theme, time: f64) {
    let mut hits = vec![];
    draw_inner(f, area, l, t, time, &mut hits);
    l.hits = hits;
    l.area = area;
    if let Some(p) = &mut l.project_picker {
        crate::folder::draw_for_session(f, area, p, &l.dir, t);
    }
}

/// The panel beside the list needs this much room; below it the switches go under the list.
const SIDE_MIN_WIDTH: u16 = 84;
/// Rows the switches (heading, three rows) and the Launch button take, with a blank row between.
const SETTINGS_H: u16 = 4;

fn draw_inner(f: &mut Frame, r: Rect, l: &mut Launcher, t: &Theme, _time: f64, hits: &mut Vec<(Rect, Hit)>) {
    ui::clear(f, r, t);
    let page_title = match l.tab {
        SessionTab::Continue => "Continue a session",
        SessionTab::Slop => "Create Slop",
        SessionTab::New => "New session",
    };
    let title = Line::from(vec![Span::raw(" "), Span::styled(page_title, ui::bold_accent(t)), Span::raw(" ")]);
    let inner = ui::frame_ex(f, r, title, None, None, true, t);
    // the corner: profiles, and a close button (esc does the same)
    let close = Rect { x: r.right().saturating_sub(5), y: r.y, width: 3, height: 1 };
    ui::line(f, close, vec![Span::styled(" × ", fg(t.danger).add_modifier(Modifier::BOLD))]);
    hits.push((close, Hit::Close));
    let manage = [(" profiles ", fg(t.fg)), ("alt+o ", key_style(t))];
    let mw: u16 = manage.iter().map(|(s, _)| ui::width(s) as u16).sum();
    if r.width >= mw + 36 {
        let at = Rect { x: close.x.saturating_sub(mw + 1), y: r.y, width: mw, height: 1 };
        ui::line(f, at, manage.iter().map(|(s, st)| Span::styled(*s, *st)).collect());
        hits.push((at, Hit::Profiles));
    }
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
    let row = |y: u16| Rect { y, height: 1, ..inner };
    let mut y = inner.y;

    // the New / Continue switch, and the project the session starts in
    let switch_end = draw_mode_switch(f, row(y), l, t, hits);
    // In narrow windows the project gets a separate line so its picker stays reachable.
    let stacked = inner.right().saturating_sub(switch_end) < if l.orchestrator { 62 } else { 36 };
    let chip = if stacked { row(y + 1) } else {
        Rect { x: switch_end + 2, width: inner.right().saturating_sub(switch_end + 2), ..row(y) }
    };
    draw_project_chip(f, chip, l, t, hits);
    y += 2;
    if l.tab == SessionTab::Continue {
        let body = Rect { y, height: inner.bottom().saturating_sub(y), ..inner };
        crate::continue_picker::draw_in(f, body, &mut l.continue_picker, t);
        for (rect, all) in &l.continue_picker.scope_hits {
            hits.push((*rect, Hit::ContinueScope(*all)));
        }
        for (rect, index) in &l.continue_picker.hits {
            hits.push((*rect, Hit::ContinueRow(*index)));
        }
        return;
    }
    if l.tab == SessionTab::Slop {
        draw_studio(f, Rect { y, height: inner.bottom().saturating_sub(y), ..inner }, l, t, hits);
        return;
    }

    if inner.height >= 15 {
        if stacked { y += 1; }
        heading(f, row(y - 1), "Harness", t);
    }
    draw_agents(f, row(y), l, t, hits);
    y += 1;
    if l.orchestrator {
        draw_brains(f, row(y), l, t, hits);
        y += 1;
    }
    if !l.installed(l.harness) {
        let text = format!("{} isn't installed yet · enter or click here to install it", l.harness.label());
        hits.push((Rect { width: (ui::width(&text) as u16 + 2).min(inner.width), ..row(y) }, Hit::Install));
        ui::line(f, row(y), vec![Span::styled("↓ ", fg(t.danger)), Span::styled(text, fg(t.danger))]);
    }
    if inner.height >= 15 {
        heading(f, row(y + 1), "Providers", t);
        y += 2;
    } else {
        y += 1;
    }

    // the list, and the launch panel beside it (or the switches under it when there's no room)
    let hints_y = inner.bottom().saturating_sub(1);
    let body = Rect { y, height: hints_y.saturating_sub(y + 1), ..inner };
    if body.width >= SIDE_MIN_WIDTH && body.height >= SETTINGS_H + 5 {
        // a model list wants the room more than the (by then filtered) list does
        let panel_w = if l.needs_model() { (body.width * 11 / 20).clamp(48, 66) } else { (body.width * 2 / 5).clamp(40, 48) };
        let list = Rect { width: body.width - panel_w - 3, ..body };
        let gap_x = list.right() + 1;
        for gy in body.top()..body.bottom() {
            ui::line(f, Rect { x: gap_x, y: gy, width: 1, height: 1 }, vec![Span::styled("│", fg(t.frame))]);
        }
        draw_run_on(f, list, l, t, hits);
        draw_panel(f, Rect { x: gap_x + 2, width: panel_w, ..body }, l, t, hits);
    } else {
        draw_stacked(f, body, l, t, hits);
    }

    if hints_y > y {
        let enter = match l.focus {
            Focus::List if l.needs_model() => "pick a model",
            _ if l.studio.choosing_agent => "use in studio",
            _ => "launch",
        };
        let enter = if l.orchestrator && l.running_orchestrator().is_some() { "go to it" } else { enter };
        let enter = match l.current() {
            Some(Item::Others { open, .. }) if l.focus == Focus::List => if open { "hide" } else { "show" },
            _ => enter,
        };
        let mut hints = vec![("⏎", enter), ("↑↓", "move"), ("←→", "agent"), ("type", if l.focus == Focus::List { "project" } else { "filter" })];
        if l.orchestrator {
            hints.insert(3, ("shift+←→", "runs on"));
        }
        if l.needs_model() {
            hints.push(("tab", "list ⇄ models"));
        }
        hints.push(("alt+p", "project"));
        hints.push(("esc", if l.focus == Focus::List && l.return_list.is_none() { "close" } else { "back" }));
        ui::line(f, row(hints_y), ui::hints(&hints, t));
        hits.push((Rect { x: inner.x, y: hints_y, width: 3 + ui::width(enter) as u16, height: 1 }, Hit::Launch));
    }
}

fn key_style(t: &Theme) -> Style {
    fg(t.shine).add_modifier(Modifier::BOLD)
}

/// A soft ground for a chip or a selected row in `c`.
fn tint(c: Color, t: &Theme) -> Color {
    theme::project_tint(c, t)
}

/// Fill a row's background (a selected row, a button).
fn fill(f: &mut Frame, r: Rect, bg: Color) {
    f.buffer_mut().set_style(r, Style::default().bg(bg));
}

/// `+ New` and `↻ Continue` as one segmented switch; returns where it ends.
fn draw_mode_switch(f: &mut Frame, r: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) -> u16 {
    let mut x = r.x;
    for (tab, label) in [(SessionTab::New, " + New "), (SessionTab::Continue, " ↻ Continue "), (SessionTab::Slop, " ✦ Create Slop ")] {
        let on = l.tab == tab;
        // Create Slop wears its own colour
        let tone = if tab == SessionTab::Slop { slop_color(t) } else { t.accent };
        let style = if on {
            Style::default().fg(Color::Black).bg(tone).add_modifier(Modifier::BOLD)
        } else if tab == SessionTab::Slop {
            Style::default().fg(tone).bg(tint(tone, t))
        } else {
            Style::default().fg(t.muted).bg(tint(t.accent, t))
        };
        let w = ui::width(label) as u16;
        if x + w > r.right() {
            break;
        }
        let at = Rect { x, width: w, ..r };
        ui::line(f, at, vec![Span::styled(label, style)]);
        hits.push((at, Hit::Tab(tab)));
        x += w;
    }
    x
}

/// The project as a chip on the right of the top row: its name, its path, and the key that changes it.
fn draw_project_chip(f: &mut Frame, mut r: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    if r.width < 12 {
        return;
    }
    if l.orchestrator {
        let gold = theme::gold(t);
        let ground = tint(gold, t);
        let label = " Orchestrator alt+g ";
        let w = (ui::width(label) as u16).min(r.width);
        let at = Rect { x: r.right() - w, width: w, ..r };
        let style = if l.no_project { fg(gold).bg(ground).add_modifier(Modifier::BOLD) } else { muted(t) };
        ui::line(f, at, vec![Span::styled(label, style)]);
        hits.push((at, Hit::NoProject));
        r.width = r.width.saturating_sub(w + 1);
    }
    let name = if l.orchestrator && l.no_project { "Choose project".into() } else { l.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| l.dir.to_string_lossy().into_owned()) };
    let ground = tint(t.shine, t);
    let icon = format!(" {} ", ui::icon("folder"));
    let action = if r.width >= 28 { "  change " } else { " " };
    let fixed = ui::width(&icon) + ui::width(action) + 6;
    let name = ui::fit(&name, (r.width as usize).saturating_sub(fixed));
    let fixed = fixed + ui::width(&name);
    let room = (r.width as usize).saturating_sub(fixed + 2);
    let path = if room >= 20 { crate::util::short_path(&l.dir, room.min(48)) } else { String::new() };
    let mut spans = vec![Span::styled(icon, fg(t.shine).bg(ground)), Span::styled(name, fg(t.fg).bg(ground).add_modifier(Modifier::BOLD))];
    if !path.is_empty() {
        spans.push(Span::styled(format!("  {path}"), fg(t.muted).bg(ground)));
    }
    spans.push(Span::styled(action, fg(t.muted).bg(ground)));
    spans.push(Span::styled("alt+p ", key_style(t).bg(ground)));
    let w = spans.iter().map(|s| ui::width(&s.content) as u16).sum::<u16>().min(r.width);
    let at = Rect { x: r.right() - w, width: w, ..r };
    ui::line(f, at, spans);
    hits.push((at, Hit::Project));
}

/// The agents as chips: the chosen one filled in its brand color, the rest tinted, uninstalled ones dim.
fn draw_agents(f: &mut Frame, r: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let mut x = r.x;
    let compact = r.width < 80;
    let tiny = r.width < 54;
    for h in Harness::ALL {
        let on = h == l.harness && !l.orchestrator;
        let brand = ui::harness_color(Some(h), t);
        let text = if tiny {
            format!(" {} ", if r.width < 41 && h.label() == "antigravity" { "agy" } else { h.label() })
        } else if compact {
            format!(" {} ", h.label())
        } else {
            format!("  {} {}  ", ui::harness_glyph(Some(h)), h.label())
        };
        let style = if on {
            Style::default().fg(Color::Black).bg(brand).add_modifier(Modifier::BOLD)
        } else if l.installed(h) {
            Style::default().fg(brand).bg(tint(brand, t))
        } else {
            Style::default().fg(t.muted).bg(tint(t.muted, t))
        };
        let w = ui::width(&text) as u16;
        if x + w > r.right() {
            break;
        }
        let at = Rect { x, width: w, ..r };
        ui::line(f, at, vec![Span::styled(text, style)]);
        hits.push((at, Hit::Harness(h)));
        x += w + u16::from(!compact);
    }
    // ★ orchestrator, set a little apart in gold
    let gold = theme::gold(t);
    let text = if tiny { " ★ " } else if compact { " ★ orchestrator " }
        else if l.running_orchestrator().is_some() { "  ★ orchestrator ● " } else { "  ★ orchestrator  " };
    let style = if l.orchestrator {
        Style::default().fg(Color::Black).bg(gold).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(gold).bg(tint(gold, t)).add_modifier(Modifier::BOLD)
    };
    let w = ui::width(text) as u16;
    let x = x + 1;
    if x + w <= r.right() {
        let at = Rect { x, width: w, ..r };
        ui::line(f, at, vec![Span::styled(text, style)]);
        hits.push((at, Hit::Orchestrator));
    }
}

/// The orchestrator tab's second row: which harness it runs on, as small chips.
fn draw_brains(f: &mut Frame, r: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let gold = theme::gold(t);
    let lead = "  runs on ";
    ui::line(f, Rect { width: (ui::width(lead) as u16).min(r.width), ..r }, vec![Span::styled(lead, fg(gold))]);
    let mut x = r.x + ui::width(lead) as u16;
    for h in Harness::ALL {
        let on = h == l.harness;
        let brand = ui::harness_color(Some(h), t);
        let text = format!(" {} {} ", ui::harness_glyph(Some(h)), h.label());
        let style = if on {
            Style::default().fg(Color::Black).bg(brand).add_modifier(Modifier::BOLD)
        } else if l.installed(h) {
            Style::default().fg(brand)
        } else {
            muted(t)
        };
        let w = ui::width(&text) as u16;
        if x + w > r.right() {
            break;
        }
        let at = Rect { x, width: w, ..r };
        ui::line(f, at, vec![Span::styled(text, style)]);
        hits.push((at, Hit::Brain(h)));
        x += w + 1;
    }
    let note = match l.harness {
        Harness::Claude | Harness::Codex => "  tools built in",
        Harness::Pi | Harness::Omp | Harness::Antigravity => "  tools through bro ctl",
    };
    if x + ui::width(note) as u16 <= r.right() {
        ui::line(f, Rect { x, width: ui::width(note) as u16, ..r }, vec![Span::styled(note, muted(t))]);
    }
}

/// A section heading: a quiet label and a hairline to the edge.
fn heading(f: &mut Frame, r: Rect, label: &str, t: &Theme) {
    let rule = (r.width as usize).saturating_sub(ui::width(label) + 1);
    ui::line(f, r, vec![Span::styled(label.to_string(), muted(t).add_modifier(Modifier::BOLD)), Span::styled(format!(" {}", "─".repeat(rule)), fg(t.frame))]);
}

/// A filter line: "› text▏" or a muted prompt.
fn filter_line(f: &mut Frame, r: Rect, q: &str, prompt: &str, focused: bool, t: &Theme) {
    let mut spans = vec![Span::styled("› ", if focused { ui::bold_accent(t) } else { muted(t) })];
    if q.is_empty() {
        spans.push(Span::styled(prompt.to_string(), muted(t)));
    } else {
        spans.push(Span::styled(q.to_string(), ui::bold()));
    }
    if focused {
        spans.push(Span::styled("▏", ui::accent(t)));
    }
    ui::line(f, r, spans);
}

/// Scroll so `cursor` stays visible in `rows` lines.
fn window(cursor: usize, rows: usize) -> usize {
    cursor.saturating_sub(rows.saturating_sub(1))
}

/// A list row's selection look: a filled bar and accent bar when the list has focus, a quiet marker otherwise.
fn select_row(f: &mut Frame, r: Rect, focused: bool, t: &Theme) -> Span<'static> {
    if focused {
        fill(f, r, tint(t.accent, t));
        Span::styled("▌", ui::accent(t))
    } else {
        Span::styled("›", muted(t))
    }
}

fn draw_run_on(f: &mut Frame, area: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let focused = l.focus == Focus::List;
    filter_line(f, Rect { height: 1, ..area }, &l.list_filter, "provider… ↑↓ to pick · type a project", focused, t);
    let items = l.items();
    let top = area.y + 2;
    let rows = area.bottom().saturating_sub(top) as usize;
    let cursor = l.cursor_row(&items);
    let start = window(cursor.unwrap_or(0), rows);
    // usage meters when the list is wide enough for them
    let meter = if area.width >= 56 { 10 } else if area.width >= 44 { 6 } else { 0 };
    for (k, item) in items.iter().enumerate().skip(start).take(rows) {
        let r = Rect { y: top + (k - start) as u16, height: 1, ..area };
        let on = cursor == Some(k);
        if !matches!(item, Item::Header(_)) {
            let sel_idx = items[..k].iter().filter(|i| !matches!(i, Item::Header(_))).count();
            hits.push((r, Hit::Row(sel_idx)));
        }
        let mark = if on { select_row(f, r, focused, t) } else { Span::raw(" ") };
        let label_style = if on { ui::bold_accent(t) } else { Style::default().fg(t.fg) };
        match item {
            Item::Header(h) => heading(f, Rect { x: r.x + 1, width: r.width.saturating_sub(1), ..r }, h, t),
            // the fold over the providers with no key: ▸ closed, ▾ open, and how many it holds
            Item::Others { count, open } => {
                let style = if on { label_style } else { muted(t) };
                let left = vec![mark, Span::raw(" "), Span::styled(if *open { "▾ " } else { "▸ " }, style), Span::styled("other providers", style)];
                ui::line_lr(f, r, left, vec![Span::styled(format!("{count} "), muted(t))]);
            }
            Item::Account(a) => {
                let (g, c) = account_glyph(&a.kind, l.harness, t);
                let glyph = (format!("{g} "), if a.ready { c } else { t.muted });
                let label_style = if on || a.ready { label_style } else { muted(t) };
                let mut right = vec![];
                if let Some(left) = a.left {
                    if meter > 0 {
                        right.extend(ui::left_meter(left, meter, t));
                    }
                    right.push(Span::styled(format!(" {left:>3.0}% left "), fg(ui::left_color(left, t))));
                } else if let Some(why) = a.blocked {
                    right.push(Span::styled(format!("{why} "), muted(t)));
                }
                let left = vec![mark, Span::raw(" "), Span::styled(glyph.0, fg(glyph.1)), Span::styled(format!("{}  ", a.label), label_style), Span::styled(a.detail.clone(), muted(t))];
                ui::line_lr(f, r, left, right);
            }
        }
    }
    if items.is_empty() {
        ui::line(f, Rect { y: top, height: 1, ..area }, vec![Span::styled("   nothing matches · esc clears the filter", muted(t))]);
    }
}

/// The brand mark for a run-on row: Claude / Codex logins show their logo, providers theirs (see
/// [`ui::provider_glyph`]), the pool the Claude mark (it's Claude accounts), a harness's own login its own mark.
fn account_glyph(kind: &AccountKind, harness: Harness, t: &Theme) -> (&'static str, Color) {
    let brand = |h: Harness| (ui::harness_glyph(Some(h)), ui::harness_color(Some(h), t));
    match kind {
        AccountKind::Profile(p) if bro_core::profiles::is_gemini_id(&p) => ui::provider_glyph("gemini", t.shine, t),
        AccountKind::Profile(p) if p.starts_with("codex:") => brand(Harness::Codex),
        AccountKind::Profile(_) | AccountKind::Pool | AccountKind::Shared(true) => brand(Harness::Claude),
        AccountKind::Shared(false) => brand(Harness::Codex),
        AccountKind::Provider(id) => ui::provider_glyph(id, t.shine, t),
        AccountKind::Native => brand(harness),
    }
}

fn draw_models(f: &mut Frame, area: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let focused = l.focus == Focus::Models;
    let models = l.models();
    let idx = l.models_view();
    let prompt = format!("model… {} to pick from", models.len());
    filter_line(f, Rect { height: 1, ..area }, &l.model_filter, &prompt, focused, t);
    let top = area.y + 1;
    let rows = area.bottom().saturating_sub(top) as usize;
    let start = window(l.model_sel, rows);
    for (k, &i) in idx.iter().enumerate().skip(start).take(rows) {
        let m = &models[i];
        let r = Rect { y: top + (k - start) as u16, height: 1, ..area };
        let on = k == l.model_sel;
        hits.push((r, Hit::Model(k)));
        let mark = if on { select_row(f, r, focused, t) } else { Span::raw(" ") };
        let mut right = vec![];
        if let Some(c) = m.context {
            right.push(Span::styled(format!("{} ", short_ctx(c)), muted(t)));
        }
        if let Some((a, b)) = m.pricing {
            right.push(Span::styled(format!("${}/{} ", short_price(a), short_price(b)), muted(t)));
        }
        let style = if on { ui::bold_accent(t) } else { Style::default().fg(t.fg) };
        ui::line_lr(f, r, vec![mark, Span::raw(" "), Span::styled(m.id.clone(), style)], right);
    }
    if idx.is_empty() {
        let msg = if models.is_empty() { "   no models known for this" } else { "   nothing matches" };
        ui::line(f, Rect { y: top, height: 1, ..area }, vec![Span::styled(msg, muted(t))]);
    }
}

/// The launch panel: what will run and its options, or the model list above the options when one is needed;
/// the Launch button sits on the bottom row, level with the end of the list.
fn draw_panel(f: &mut Frame, area: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let button_y = area.bottom().saturating_sub(1);
    let options_y = if l.needs_model() {
        let y = button_y.saturating_sub(SETTINGS_H - 1);
        draw_models(f, Rect { height: y.saturating_sub(area.y + 1), ..area }, l, t, hits);
        y
    } else {
        draw_summary(f, Rect { height: 5, ..area }, l, t);
        (area.y + 6).min(button_y.saturating_sub(SETTINGS_H - 1))
    };
    draw_options(f, Rect { y: options_y, height: 2, ..area }, l, t, hits);
    draw_button(f, Rect { y: button_y, height: 1, ..area }, l, t, hits);
}

/// What will run: the agent and login in the agent's color, the login's plan, and how much of it is left.
fn draw_summary(f: &mut Frame, area: Rect, l: &Launcher, t: &Theme) {
    if area.height == 0 {
        return;
    }
    let row = |i: u16| Rect { y: area.y + i, height: 1, ..area };
    heading(f, row(0), "launches", t);
    if l.orchestrator {
        return draw_orchestrator_summary(f, area, l, t);
    }
    let brand = ui::harness_color(Some(l.harness), t);
    let Some(spec) = l.spec() else {
        let msg = if !l.installed(l.harness) {
            "install it first"
        } else if l.on_others() {
            "⏎ shows the providers with no key yet"
        } else {
            "pick a provider on the left"
        };
        ui::line(f, row(2), vec![Span::styled(msg, muted(t))]);
        return;
    };
    ui::line(f, row(2), vec![
        Span::styled(format!("{} ", ui::harness_glyph(Some(spec.harness))), fg(brand)),
        Span::styled(ui::fit(&crate::services::launch::label_for(&spec), area.width.saturating_sub(2) as usize), fg(brand).add_modifier(Modifier::BOLD)),
    ]);
    let items = l.items();
    let chosen = l.cursor_row(&items).and_then(|k| items.get(k));
    if let Some(Item::Account(a)) = chosen {
        if !a.detail.is_empty() && area.height > 3 {
            ui::line(f, row(3), vec![Span::raw("  "), Span::styled(ui::fit(&a.detail, area.width.saturating_sub(2) as usize), muted(t))]);
        }
        if let Some(left) = a.left.filter(|_| area.height > 4) {
            let n = (area.width as usize).saturating_sub(14).min(24);
            let mut spans = vec![Span::raw("  ")];
            spans.extend(ui::left_meter(left, n, t));
            spans.push(Span::styled(format!(" {left:.0}% left"), fg(ui::left_color(left, t))));
            ui::line(f, row(4), spans);
        }
    }
}

/// The orchestrator tab's summary: what it is, where it runs, and whether one is already up.
fn draw_orchestrator_summary(f: &mut Frame, area: Rect, l: &Launcher, t: &Theme) {
    let row = |i: u16| Rect { y: area.y + i, height: 1, ..area };
    let gold = theme::gold(t);
    let w = area.width.saturating_sub(2) as usize;
    if let Some(running) = l.running_orchestrator() {
        ui::line(f, row(1), vec![Span::styled("★ ", fg(gold)), Span::styled(ui::fit(running, w), fg(gold).add_modifier(Modifier::BOLD))]);
        ui::line(f, row(2), vec![Span::raw("  "), Span::styled("Already running for this project.", fg(t.fg))]);
        if area.height > 3 {
            ui::line(f, row(3), vec![Span::raw("  "), Span::styled("⏎ takes you to it.", muted(t))]);
        }
        return;
    }
    let what = match l.spec() {
        Some(spec) => crate::services::launch::label_for(&spec),
        None => format!("orchestrator · {}", l.harness.label()),
    };
    ui::line(f, row(1), vec![Span::styled("★ ", fg(gold)), Span::styled(ui::fit(&what, w), fg(gold).add_modifier(Modifier::BOLD))]);
    let description = if l.no_project { "Coordinates project orchestrators." } else { "Coordinates this project's sessions." };
    ui::line(f, row(2), vec![Span::raw("  "), Span::styled(ui::fit(description, w), fg(t.fg))]);
    if area.height > 3 {
        let detail = if l.no_project { "New ones use this model." } else { "Find it in the Orchestrators tab." };
        ui::line(f, row(3), vec![Span::raw("  "), Span::styled(ui::fit(detail, w), fg(t.fg))]);
    }
    let items = l.items();
    let left = match l.cursor_row(&items).and_then(|k| items.get(k)) {
        Some(Item::Account(a)) => a.left,
        _ => None,
    };
    if let Some(left) = left.filter(|_| area.height > 4) {
        let n = (area.width as usize).saturating_sub(14).min(24);
        let mut spans = vec![Span::raw("  ")];
        spans.extend(ui::left_meter(left, n, t));
        spans.push(Span::styled(format!(" {left:.0}% left"), fg(ui::left_color(left, t))));
        ui::line(f, row(4), spans);
    }
}

/// Permission choices with their key, under an "options" heading.
fn draw_options(f: &mut Frame, area: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    heading(f, Rect { height: 1, ..area }, "options", t);
    let row = |i: u16| Rect { y: area.y + 1 + i, height: 1, ..area };
    const LABEL: u16 = 13;
    let label = |s: &str| Span::styled(format!("{s:<w$}", w = LABEL as usize), muted(t));
    let key = |s: &str| vec![Span::styled(format!("{s} "), key_style(t))];

    // permissions: three pills
    let r = row(0);
    let mut spans = vec![label("permissions")];
    let mut x = r.x + LABEL;
    for (p, name) in [(Permission::Default, "ask"), (Permission::Auto, "auto"), (Permission::Skip, "skip all")] {
        let on = l.permission == p;
        let c = if p == Permission::Skip { t.danger } else { t.accent };
        let text = format!(" {name} ");
        let w = ui::width(&text) as u16;
        hits.push((Rect { x, width: w, ..r }, Hit::Perm(p)));
        x += w + 1;
        spans.push(Span::styled(text, if on { Style::default().fg(t.bg).bg(c).add_modifier(Modifier::BOLD) } else { muted(t) }));
        spans.push(Span::raw(" "));
    }
    ui::line_lr(f, r, spans, key("^e"));

}

/// The Launch button, filled in the agent's color once there's something to launch.
fn draw_button(f: &mut Frame, r: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let brand = if l.orchestrator { theme::gold(t) } else { ui::harness_color(Some(l.harness), t) };
    let (text, style) = match l.spec() {
        Some(_) if l.orchestrator && l.running_orchestrator().is_some() => ("⏎  Go to the orchestrator".to_string(), Style::default().fg(Color::Black).bg(brand).add_modifier(Modifier::BOLD)),
        Some(s) if l.orchestrator => (format!("⏎  Start it on {}", crate::services::launch::label_for(&s).trim_start_matches("orchestrator · ")), Style::default().fg(Color::Black).bg(brand).add_modifier(Modifier::BOLD)),
        Some(_) if l.studio.choosing_agent => ("⏎  Back to Create Slop".into(), fg(slop_color(t)).add_modifier(Modifier::BOLD)),
        Some(s) => (format!("⏎  Launch {}", crate::services::launch::label_for(&s)), Style::default().fg(Color::Black).bg(brand).add_modifier(Modifier::BOLD)),
        None if !l.installed(l.harness) => (format!("⏎  Install {}", l.harness.label()), Style::default().fg(Color::White).bg(t.danger).add_modifier(Modifier::BOLD)),
        None if l.needs_model() => ("pick a model to launch".to_string(), Style::default().fg(t.muted).bg(tint(t.muted, t))),
        None => ("pick a provider".to_string(), Style::default().fg(t.muted).bg(tint(t.muted, t))),
    };
    fill(f, r, style.bg.unwrap_or(t.bg));
    let text = ui::fit(&text, r.width.saturating_sub(2) as usize);
    let tw = ui::width(&text) as u16;
    ui::line(f, Rect { x: r.x + (r.width.saturating_sub(tw)) / 2, width: tw.min(r.width), ..r }, vec![Span::styled(text, style)]);
    hits.push((r, if l.installed(l.harness) || (l.orchestrator && l.running_orchestrator().is_some()) { Hit::Launch } else { Hit::Install }));
}

/// Narrow screens: the list (and models beside it), then what will run and the switches in two rows.
fn draw_stacked(f: &mut Frame, body: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let list_h = body.height.saturating_sub(3);
    let list = Rect { height: list_h, ..body };
    let needs = l.needs_model();
    let left_w = if needs { list.width * 45 / 100 } else { list.width };
    if list_h > 0 {
        draw_run_on(f, Rect { width: left_w, ..list }, l, t, hits);
        if needs {
            draw_models(f, Rect { x: list.x + left_w + 1, width: list.width.saturating_sub(left_w + 1), ..list }, l, t, hits);
        }
    }
    let mut y = body.y + list_h;
    let row = |y: u16| Rect { y, height: 1, ..body };
    if y >= body.bottom() {
        return;
    }
    ui::rule(f, row(y), "", t);
    y += 1;
    if y < body.bottom() {
        draw_button(f, row(y), l, t, hits);
        y += 1;
    }
    if y >= body.bottom() {
        return;
    }
    let r = row(y);
    let mut toggles = vec![];
    let mut x = r.x;
    for (p, name) in [(Permission::Default, "ask"), (Permission::Auto, "auto"), (Permission::Skip, "skip all")] {
        let on = l.permission == p;
        let c = if p == Permission::Skip { t.danger } else { t.accent };
        let text = format!(" {name} ");
        let w = ui::width(&text) as u16;
        hits.push((Rect { x, width: w, ..r }, Hit::Perm(p)));
        x += w;
        toggles.push(Span::styled(text, if on { Style::default().fg(t.bg).bg(c).add_modifier(Modifier::BOLD) } else { muted(t) }));
    }
    ui::line(f, r, toggles);
}

// ------------------------------------------------------------------ Create Slop

/// Create Slop's colour: a hot pink, deeper on light themes so it reads on white.
pub fn slop_color(t: &Theme) -> Color {
    if t.is_light() { Color::Rgb(0xD6, 0x24, 0x7A) } else { Color::Rgb(0xFF, 0x5F, 0xA8) }
}

/// The toolkit beside the cast needs this much room; below it the tools go under the cast as one line.
const STUDIO_SIDE_MIN: u16 = 96;
const TOOLKIT_W: u16 = 44;

/// The Create Slop tab: the agent it runs on, the cast and the toolkit, the button and the keys.
fn draw_studio(f: &mut Frame, area: Rect, l: &mut Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    // a list here: ↑/↓ move a row
    l.studio.cols = 1;
    let row = |y: u16| Rect { y, height: 1, ..area };
    let mut y = area.y;
    draw_studio_runs_on(f, row(y), l, t, hits);
    y += 2;
    let hints_y = area.bottom().saturating_sub(1);
    let button_y = hints_y.saturating_sub(2);
    let body = Rect { y, height: button_y.saturating_sub(y + 1), ..area };
    if body.width >= STUDIO_SIDE_MIN && body.height >= 6 {
        let cast = Rect { width: body.width - TOOLKIT_W - 3, ..body };
        let gap_x = cast.right() + 1;
        for gy in body.top()..body.bottom() {
            ui::line(f, Rect { x: gap_x, y: gy, width: 1, height: 1 }, vec![Span::styled("│", fg(t.frame))]);
        }
        draw_studio_cast(f, cast, l, t, hits);
        draw_studio_tools(f, Rect { x: gap_x + 2, width: TOOLKIT_W, ..body }, l, t, hits);
    } else {
        let pane = Rect { height: body.height.saturating_sub(2), ..body };
        let tools = l.studio.focus == StudioFocus::Tools;
        let (next, text) = if tools {
            draw_studio_tools(f, pane, l, t, hits);
            (StudioFocus::Cast, format!("tab for cast   {}", l.studio_cast_names().unwrap_or_else(|| "No characters selected".into())))
        } else {
            draw_studio_cast(f, pane, l, t, hits);
            let on: Vec<&str> = bro_core::studio::TOOLS.iter().filter(|tool| l.studio_tool_on(tool.id)).map(|tool| tool.name).collect();
            let names = if !l.studio_ready() { "Checking…".to_string() } else if on.is_empty() { "None on".to_string() } else { on.join(" · ") };
            (StudioFocus::Tools, format!("tab for tools   {names}"))
        };
        if body.height >= 3 {
            let r = row(body.bottom() - 1);
            ui::line(f, r, vec![Span::styled(ui::fit(&text, area.width as usize), fg(t.fg))]);
            hits.push((r, Hit::StudioFocus(next)));
        }
    }
    if button_y > y {
        draw_studio_button(f, row(button_y), l, t, hits);
    }
    if hints_y > button_y {
        if l.studio.key.is_some() {
            ui::line(f, row(hints_y), ui::hints(&[("⏎", "save key"), ("esc", "cancel")], t));
            return;
        }
        let tools = l.studio.focus == StudioFocus::Tools;
        let fix = l.studio_fix(bro_core::studio::TOOLS[l.studio.tool_sel].id).filter(|_| tools);
        let hints = [
            ("⏎", if fix.is_some() { "set up tool" } else { "open studio" }),
            ("space", if tools { "on / off" } else { "cast" }),
            ("type", "find"),
            ("tab", if tools { "cast" } else { "toolkit" }),
            ("shift+←→", "agent"),
            ("alt+n", "runs on"),
            ("^r", "refresh"),
            ("esc", if !l.studio.filter.is_empty() || tools { "back" } else { "close" }),
        ];
        ui::line(f, row(hints_y), ui::hints(&hints, t));
    }
}

/// The agent the session runs on as chips, then the login it would run as.
fn draw_studio_runs_on(f: &mut Frame, r: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let tone = slop_color(t);
    let lead = "runs on ";
    ui::line(f, Rect { width: (ui::width(lead) as u16).min(r.width), ..r }, vec![Span::styled(lead, fg(tone).add_modifier(Modifier::BOLD))]);
    let mut x = r.x + ui::width(lead) as u16;
    for h in Harness::ALL {
        let on = h == l.harness;
        let brand = ui::harness_color(Some(h), t);
        let text = format!(" {} {} ", ui::harness_glyph(Some(h)), h.label());
        let style = if on {
            Style::default().fg(Color::Black).bg(brand).add_modifier(Modifier::BOLD)
        } else if l.installed(h) {
            Style::default().fg(brand)
        } else {
            muted(t)
        };
        let w = ui::width(&text) as u16;
        if x + w > r.right() {
            return;
        }
        let at = Rect { x, width: w, ..r };
        ui::line(f, at, vec![Span::styled(text, style)]);
        hits.push((at, Hit::Harness(h)));
        x += w + 1;
    }
    // who it runs as: what the New tab has selected
    let (text, style) = match l.spec() {
        Some(s) => (crate::services::launch::label_for(&s).trim_start_matches("slop · ").to_string(), fg(t.fg).add_modifier(Modifier::BOLD)),
        None if !l.installed(l.harness) => (format!("{} isn't installed yet", l.harness.label()), fg(t.danger)),
        None => ("pick where it runs".to_string(), fg(t.shine)),
    };
    let change = "  change alt+n";
    let room = r.right().saturating_sub(x + 2) as usize;
    if room < 12 {
        return;
    }
    let text = ui::fit(&text, room.saturating_sub(ui::width(change)));
    let w = (ui::width(&text) + ui::width(change)) as u16;
    let at = Rect { x: x + 2, width: w.min(room as u16), ..r };
    ui::line(f, at, vec![Span::styled(text, style), Span::styled("  change ", muted(t)), Span::styled("alt+n", key_style(t))]);
    hits.push((at, Hit::RunsOn));
}

/// The cast: a line to find one by, then each character with a box that says whether it is cast.
fn draw_studio_cast(f: &mut Frame, area: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let focused = l.studio.focus == StudioFocus::Cast;
    let tone = slop_color(t);
    let st = &l.data.studio;
    // the roster's state on the right of the filter line; a click fetches it again
    let state = if st.loading && st.cast.len() <= 1 {
        "fetching the roster…".to_string()
    } else if let Some(_why) = &st.error {
        "character.slop.cc didn't answer · ^r tries again".to_string()
    } else {
        format!("{} characters · character.slop.cc", st.cast.len())
    };
    let sw = (ui::width(&state) as u16 + 1).min(area.width / 2);
    filter_line(f, Rect { height: 1, width: area.width.saturating_sub(sw + 1), ..area }, &l.studio.filter, "find a character… space casts", focused, t);
    let at = Rect { x: area.right().saturating_sub(sw), width: sw, height: 1, ..area };
    ui::line(f, at, vec![Span::styled(ui::fit(&state, sw as usize), if st.error.is_some() { fg(t.danger) } else { muted(t) })]);
    hits.push((at, Hit::StudioRefresh));

    let cast = l.studio_cast();
    let top = area.y + 2;
    let rows = area.bottom().saturating_sub(top) as usize;
    if cast.is_empty() {
        let msg = if st.cast.is_empty() { "   the roster is on its way" } else { "   nobody by that name · esc clears" };
        ui::line(f, Rect { y: top, height: 1, ..area }, vec![Span::styled(msg, muted(t))]);
        return;
    }
    let start = window(l.studio.sel, rows);
    let name_w = (area.width as usize / 4).clamp(12, 22);
    for (k, &i) in cast.iter().enumerate().skip(start).take(rows) {
        let c = &st.cast[i];
        let r = Rect { y: top + (k - start) as u16, height: 1, ..area };
        let on = k == l.studio.sel;
        let picked = l.studio_is_picked(c);
        hits.push((r, Hit::Cast(k)));
        let mark = if on { select_row(f, r, focused, t) } else { Span::raw(" ") };
        let check = if picked { Span::styled(" ✔ ", fg(tone).add_modifier(Modifier::BOLD)) } else { Span::styled(" · ", muted(t)) };
        let name_style = if picked { fg(tone).add_modifier(Modifier::BOLD) } else if on { ui::bold_accent(t) } else { Style::default().fg(t.fg) };
        let by = if c.creator.is_empty() { c.home().to_string() } else { format!("{} · {}", c.creator, c.home()) };
        let left = vec![mark, check, Span::styled(ui::pad(&ui::fit(&c.name, name_w), name_w + 1), name_style), Span::styled(c.tagline.clone(), muted(t))];
        ui::line_lr(f, r, left, vec![Span::styled(format!(" {by} "), muted(t))]);
    }
}

/// The toolkit: each tool with what the machine has for it, what gets it going when it can't be used, and the
/// selected one's way of working (or its key field, while a key is being typed).
fn draw_studio_tools(f: &mut Frame, area: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    use bro_core::studio::{Fix, Ready, TOOLS};
    let focused = l.studio.focus == StudioFocus::Tools;
    let row = |i: u16| Rect { y: area.y + i, height: 1, ..area };
    if area.height == 0 { return; }
    heading(f, row(0), "toolkit", t);
    if !l.studio_ready() {
        ui::line(f, row(2), vec![Span::styled("looking at what this computer has…", muted(t))]);
        return;
    }
    let mut y = if area.height < 7 { 1u16 } else { 2 };
    let reserved = if l.studio.key.is_some() { 2 } else { 0 };
    let rows = area.height.saturating_sub(y + reserved) as usize;
    let start = window(l.studio.tool_sel, rows);
    for (i, tool) in TOOLS.iter().enumerate().skip(start).take(rows) {
        let r = row(y);
        let status = l.studio_tool(tool.id);
        let ready = status.map(|s| s.ready).unwrap_or(Ready::No);
        let on = l.studio_tool_on(tool.id);
        let sel = focused && i == l.studio.tool_sel;
        hits.push((r, Hit::Tool(i)));
        let mark = if sel { select_row(f, r, true, t) } else { Span::raw(" ") };
        // a mark for where it stands: ready, signs you in, or what it is waiting for
        let (dot, color) = match (ready, on, l.studio_fix(tool.id)) {
            (Ready::No, _, Some(Fix::Key)) => ("⚿", t.inline),
            (Ready::No, _, Some(Fix::Start(_))) => ("▶", t.inline),
            (Ready::No, _, _) => ("↓", t.inline),
            (_, false, _) => ("○", t.muted),
            (Ready::SignIn, true, _) => ("◐", theme::gold(t)),
            (Ready::Yes, true, _) => ("✓", t.good),
        };
        let name = if on { fg(t.fg).add_modifier(Modifier::BOLD) } else { muted(t) };
        let note = if l.studio.saved == Some(tool.id) && status.is_some_and(|s| s.keyless) { "key saved".to_string() } else { status.map(|s| s.note.clone()).unwrap_or_default() };
        // on the right: on / off for a tool that can be used, else what enter does for it
        let (state, style) = match l.studio_fix(tool.id) {
            Some(Fix::Install(_)) => ("install ".to_string(), fg(t.inline)),
            Some(Fix::Start(_)) => ("start ".to_string(), fg(t.inline)),
            Some(Fix::Key) => ("add key ".to_string(), fg(t.inline)),
            None if on => ("on ".to_string(), fg(t.good)),
            None => ("off ".to_string(), muted(t)),
        };
        let left = vec![mark, Span::styled(format!(" {dot} "), fg(color)), Span::styled(ui::pad(tool.name, 12), name), Span::styled(ui::fit(&note, (area.width as usize).saturating_sub(17 + state.chars().count())), muted(t))];
        ui::line_lr(f, r, left, vec![Span::styled(state, style)]);
        y += 1;
    }
    let tool = &TOOLS[l.studio.tool_sel.min(TOOLS.len() - 1)];
    if y + reserved < area.height {
        y += 1;
    }
    // the key field, while a key is being typed
    if let Some(entry) = &l.studio.key {
        if y + 1 < area.height
            && let Some(spec) = bro_core::studio::key_spec(entry.tool)
        {
            let n = entry.text.chars().count();
            let shown = if n == 0 { spec.looks_like.to_string() } else { format!("{}{}", "•".repeat(n.saturating_sub(4).min(24)), entry.text.chars().skip(n.saturating_sub(4)).collect::<String>()) };
            let name = bro_core::studio::tool(entry.tool).map_or(entry.tool, |t| t.name);
            ui::line(f, row(y), vec![Span::styled(format!(" {name} {}: ", spec.label.to_lowercase()), fg(t.fg).add_modifier(Modifier::BOLD)), Span::styled(ui::fit(&shown, (area.width as usize).saturating_sub(24)), if n == 0 { muted(t) } else { fg(t.accent) }), Span::styled("▏", fg(t.accent))]);
            ui::line(f, row(y + 1), vec![Span::styled(ui::fit(&format!(" from {} · enter saves it with your keys · esc cancels", spec.page), area.width as usize), muted(t))]);
        }
        return;
    }
    // how work with the selected tool goes
    if y + 1 < area.height {
        ui::line(f, row(y), vec![Span::styled(ui::fit(&format!("{}: {}", tool.name, tool.does), area.width as usize), fg(t.fg))]);
        y += 1;
        for (n, step) in tool.steps.iter().enumerate() {
            if y >= area.height {
                break;
            }
            ui::line(f, row(y), vec![Span::styled(format!(" {} ", n + 1), fg(slop_color(t))), Span::styled(ui::fit(step, (area.width as usize).saturating_sub(4)), muted(t))]);
            y += 1;
        }
        // what a key would add, for a tool that works without one
        if y < area.height && focused && l.studio_keyless(tool.id) && l.studio_fix(tool.id).is_none() {
            ui::line(f, row(y), vec![Span::styled(" ctrl+k ", fg(t.accent)), Span::styled("add its key: it connects without the sign-in", muted(t))]);
        }
    }
}

/// The button that starts it, in Create Slop's colour once there is something to start.
fn draw_studio_button(f: &mut Frame, r: Rect, l: &Launcher, t: &Theme, hits: &mut Vec<(Rect, Hit)>) {
    let go = Style::default().fg(Color::White).bg(slop_color(t)).add_modifier(Modifier::BOLD);
    let wait = Style::default().fg(t.muted).bg(tint(t.muted, t));
    let (text, style, hit) = if l.studio.key.is_some() {
        ("⏎  Save key".to_string(), go, Hit::Launch)
    } else if !l.installed(l.harness) {
        (format!("⏎  Install {}", l.harness.label()), Style::default().fg(Color::White).bg(t.danger).add_modifier(Modifier::BOLD), Hit::Install)
    } else if l.sign_in_needed() {
        ("⏎  Sign in with Google".to_string(), go, Hit::Launch)
    } else if !l.studio_ready() {
        ("Checking tools…".to_string(), wait, Hit::Launch)
    } else if l.spec().is_none() {
        ("⏎  Pick where it runs".to_string(), go, Hit::Launch)
    } else {
        let text = match l.studio_cast_names() {
            Some(names) => format!("⏎  Open studio with {names}"),
            None => "⏎  Open studio".to_string(),
        };
        (text, go, Hit::Launch)
    };
    fill(f, r, style.bg.unwrap_or(t.bg));
    let text = ui::fit(&text, r.width.saturating_sub(2) as usize);
    let tw = ui::width(&text) as u16;
    ui::line(f, Rect { x: r.x + (r.width.saturating_sub(tw)) / 2, width: tw.min(r.width), ..r }, vec![Span::styled(text, style)]);
    hits.push((r, hit));
}

/// 262144 → "262k", 1048576 → "1M".
fn short_ctx(c: u64) -> String {
    if c >= 1_000_000 { format!("{}M", c / 1_000_000) } else { format!("{}k", c / 1000) }
}

/// 0.6 → "0.6", 2.5 → "2.5", 10.0 → "10".
fn short_price(p: f64) -> String {
    let s = format!("{p:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}
